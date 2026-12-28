//! The core API behind the Tauri commands: meeting lifecycle, capture, notes and evidence.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{self, Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::capture::{self, CaptureConfig, MicWatch, RecordAudio, Recording, SessionContext};
use crate::chat;
use crate::domain::*;
use crate::echo;
use crate::embed::{Embedder, Indexer};
use crate::enhance::{self, Enhancer};
use crate::error::{Error, Result};
use crate::events::{CoreEvent, EventSink, ImportPayload, ImportState, MicPayload, StatePayload};
use crate::evidence::{self, SelectEvidence};
use crate::identity::Identity;
use crate::jobs::{Handlers, JobHandler, Jobs, Steps};
use crate::keys::{database_key, DataKey, KeyStore};
use crate::llm::{Completion, Llm};
use crate::models::ModelStore;
use crate::protocol::SidecarCommand;
use crate::scheduler::Scheduler;
use crate::search;
use crate::segmenter;
use crate::speakers;
use crate::store::{DatabaseFile, SearchText, Store, Within};
use crate::store::{GeneratedTarget, StoredSource};
use crate::templates::TemplateId;
use crate::warm::WarmServer;
use crate::{lock, now_ms};

const MAX_SPEAKER_NAME_CHARS: usize = 80;

/// The name of a folder as the store keeps it: without the spaces around it, 1 to 60 characters.
fn folder_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("a folder needs a name".into()));
    }
    if name.chars().count() > MAX_FOLDER_NAME_CHARS {
        return Err(Error::Invalid(format!(
            "a folder name has at most {MAX_FOLDER_NAME_CHARS} characters"
        )));
    }
    Ok(name)
}

struct Enhancing {
    jobs: Jobs,
    llm: Llm,
    models: Arc<ModelStore>,
    /// One user of the models at a time: the job for an enhanced note, a question of the chat, or an `embed`
    /// job.
    notes_turn: Arc<ModelTurn>,
    /// The server of the notes model for the chat. It stays in memory for the next question.
    chat_server: Arc<WarmServer>,
    /// The search model, when the app has one.
    embedder: Option<Arc<Embedder>>,
}

/// The notes model of an app, for `start_workers`.
pub struct NotesModel {
    pub models: Arc<ModelStore>,
    /// After a question of the chat, the model server stays in memory for this time: the next question
    /// then does not wait for the model to load. Zero: the server ends after each question.
    pub chat_idle: Duration,
}

/// The search model of an app, for `start_workers`.
pub struct SearchModel {
    pub models: Arc<ModelStore>,
    /// The model server ends, and frees its memory, when it had no call for this time.
    pub idle: Duration,
}

pub struct Meetings {
    store: Arc<Mutex<Store>>,
    data_dir: PathBuf,
    capture: CaptureConfig,
    sink: Arc<dyn EventSink>,
    recordings: Arc<Mutex<HashMap<MeetingId, Recording>>>,
    select: SelectEvidence,
    /// A recording comes before the work of the language model.
    scheduler: Arc<Scheduler>,
    /// The worker for the enhanced notes, after `start_enhancer`.
    enhancing: Arc<OnceLock<Enhancing>>,
    /// The watch for apps that use a microphone. It runs only while `Settings::call_prompt` is on.
    calls: Mutex<Option<MicWatch>>,
    /// The last list of that watch. Empty with no watch.
    mic_apps: Arc<Mutex<Vec<AppRef>>>,
    /// When this run of the app opened the data folder.
    opened_at_ms: i64,
    /// One import of audio files at a time: each file loads the speech models.
    importing: Mutex<()>,
    /// Declared last, so the lock is released after this struct drops its store handle.
    _data_dir_lock: File,
}

impl Meetings {
    /// Locks the data folder for this process, opens `<data_dir>/bircher.db` with the database key from `keys`,
    /// moves meetings left in `recording` by a previous run to `interrupted` and runs the audio sweep.
    pub fn open(
        data_dir: PathBuf,
        keys: &dyn KeyStore,
        capture: CaptureConfig,
        sink: Arc<dyn EventSink>,
    ) -> Result<Meetings> {
        fs::create_dir_all(data_dir.join("meetings"))?;
        let data_dir_lock = lock_data_dir(&data_dir)?;
        let path = data_dir.join("bircher.db");
        let key = database_key(keys, DatabaseFile::at(&path)?)?;
        let mut store = Store::open(&path, &key)?;
        let recovered = store.recover_interrupted(now_ms())?;
        if !recovered.is_empty() {
            log::warn!("marked meetings interrupted after an unclean exit: {recovered:?}");
        }
        let store = Arc::new(Mutex::new(store));
        if let Err(e) = sweep(&store, now_ms()) {
            log::error!("the audio sweep at launch failed: {e}");
        }
        let meetings = Meetings {
            store,
            data_dir,
            capture,
            sink,
            recordings: Arc::default(),
            select: evidence::select_evidence,
            scheduler: Arc::default(),
            enhancing: Arc::default(),
            calls: Mutex::default(),
            mic_apps: Arc::default(),
            opened_at_ms: now_ms(),
            importing: Mutex::new(()),
            _data_dir_lock: data_dir_lock,
        };
        // The app opens without the watch when it cannot start: the user loses the prompt, not the meetings.
        match meetings.settings() {
            Ok(settings) if settings.call_prompt => {
                if let Err(e) = meetings.watch_calls(true) {
                    log::error!("the watch for calls did not start: {e}");
                }
            }
            Ok(_) => {}
            Err(e) => log::error!("cannot read the settings for the watch for calls: {e}"),
        }
        Ok(meetings)
    }

    /// Starts or ends the watch for apps that use a microphone (docs/architecture.md, "Call prompt"). Each
    /// list of the watch goes to the window as `mic:apps`. The end of the watch reports an empty list.
    fn watch_calls(&self, on: bool) -> Result<()> {
        let mut watch = lock(&self.calls);
        if on == watch.is_some() {
            return Ok(());
        }
        if on {
            let (apps, sink) = (self.mic_apps.clone(), self.sink.clone());
            *watch = Some(MicWatch::start(&self.capture.command, move |list| {
                lock(&apps).clone_from(&list);
                sink.emit(CoreEvent::Mic(MicPayload { apps: list }));
            })?);
        } else {
            *watch = None;
        }
        Ok(())
    }

    /// The apps that use a microphone now. Empty while the call prompt is off.
    pub fn mic_apps(&self) -> Vec<AppRef> {
        lock(&self.mic_apps).clone()
    }

    /// Starts the worker for the jobs of this data folder. Call it once.
    pub fn start_jobs(&self, handlers: Handlers) -> Result<Jobs> {
        Jobs::start(
            self.store.clone(),
            handlers,
            self.sink.clone(),
            self.scheduler.clone(),
        )
    }

    /// Starts the worker that writes enhanced notes with `llm` and the model of `models`. Jobs that the last
    /// run of the app did not finish continue now.
    pub fn start_enhancer(&self, llm: Llm, models: Arc<ModelStore>) -> Result<()> {
        let notes = NotesModel {
            models,
            chat_idle: Duration::ZERO,
        };
        self.start_workers(llm, notes, None)
    }

    /// As `start_enhancer`, and with `search` also the search model: the worker gives each text of the
    /// search index its vector, and `search_with_meaning` uses the vectors.
    pub fn start_workers(
        &self,
        llm: Llm,
        notes: NotesModel,
        search: Option<SearchModel>,
    ) -> Result<()> {
        let NotesModel { models, chat_idle } = notes;
        if self.enhancing.get().is_some() {
            return Err(Error::Invalid("the worker for enhanced notes runs".into()));
        }
        let embedder = search.map(|search| {
            Arc::new(Embedder::new(
                llm.clone(),
                search.models,
                self.scheduler.clone(),
                search.idle,
            ))
        });
        let chat_llm = llm.clone();
        let enhancer: Arc<dyn JobHandler> = Arc::new(Enhancer {
            store: self.store.clone(),
            llm,
            models: models.clone(),
        });
        let notes_turn = Arc::new(ModelTurn::default());
        let chat_server = Arc::new(WarmServer::new(self.scheduler.clone(), chat_idle));
        let enhancer: Arc<dyn JobHandler> = Arc::new(NotesModelTurn {
            turn: notes_turn.clone(),
            chat_server: chat_server.clone(),
            embedder: embedder.clone(),
            work: enhancer,
        });
        let mut handlers = HashMap::from([(JobKind::Enhance, enhancer)]);
        if let Some(embedder) = &embedder {
            let indexer: Arc<dyn JobHandler> = Arc::new(Indexer {
                store: self.store.clone(),
                embedder: embedder.clone(),
            });
            let indexer: Arc<dyn JobHandler> = Arc::new(SearchModelTurn {
                turn: notes_turn.clone(),
                work: indexer,
            });
            handlers.insert(JobKind::Embed, indexer);
        }
        let jobs = self.start_jobs(handlers)?;
        let _ = self.enhancing.set(Enhancing {
            jobs,
            llm: chat_llm,
            models,
            notes_turn,
            chat_server,
            embedder,
        });
        // The meetings from before the search model, and the texts that changed while the app did not run.
        read_for_search(&self.store, self.enhancing.get(), self.opened_at_ms);
        Ok(())
    }

    /// Puts the job that writes the enhanced note of a meeting in the queue. A meeting has one such job in
    /// the queue or in work at most: a second request gives that job.
    pub fn enhance(&self, id: &MeetingId) -> Result<Job> {
        let enhancing = self
            .enhancing
            .get()
            .ok_or_else(|| Error::Invalid("this build has no worker for enhanced notes".into()))?;
        // The reason comes now, not after a wait in the queue.
        enhance::reading(&lock(&self.store), id)?;
        enhancing.jobs.enqueue(id, JobKind::Enhance)
    }

    /// Stores the edit of the user to the enhanced note. A block keeps only the sources that the request
    /// names. A source must be a segment of the meeting, or a typed note that the enhanced note cites now.
    pub fn save_enhanced_notes(
        &self,
        id: &MeetingId,
        revision: NoteRevisionId,
        doc_json: serde_json::Value,
        blocks: Vec<CitedBlockInput>,
    ) -> Result<Vec<Citation>> {
        let mut seen = HashSet::new();
        if let Some(dup) = blocks.iter().find(|b| !seen.insert(&b.block_id)) {
            return Err(Error::Invalid(format!(
                "block id {} appears twice",
                dup.block_id
            )));
        }
        let mut store = lock(&self.store);
        let current = store
            .generated_note(id, Some(revision))?
            .ok_or_else(|| Error::NotFound(format!("enhanced note {revision} of meeting {id}")))?;
        let mut sources = vec![];
        for block in &blocks {
            for source in &block.sources {
                let stored = match source {
                    Source::Segment(segment) => StoredSource::Segment(segment.clone()),
                    Source::Note(from) => current
                        .citations
                        .iter()
                        .find_map(|c| match &c.passage {
                            Passage::Note {
                                note_revision_id,
                                note_block_id,
                                ..
                            } if note_block_id == from => Some(StoredSource::Note {
                                revision: *note_revision_id,
                                block: from.clone(),
                            }),
                            _ => None,
                        })
                        .ok_or_else(|| {
                            Error::Invalid(format!(
                                "the enhanced note does not cite the typed note {from}"
                            ))
                        })?,
                };
                if !sources.contains(&(block.block_id.clone(), stored.clone())) {
                    sources.push((block.block_id.clone(), stored));
                }
            }
        }
        let note_blocks: Vec<NoteBlock> = blocks
            .into_iter()
            .map(|b| NoteBlock {
                block_id: b.block_id,
                typed_at_s: None,
                text: b.text,
            })
            .collect();
        store.save_generated_note(
            id,
            GeneratedTarget::Revision(current.revision.id),
            &doc_json,
            &note_blocks,
            &sources,
            now_ms(),
        )?;
        Ok(store
            .generated_note(id, Some(revision))?
            .map(|note| note.citations)
            .unwrap_or_default())
    }

    /// The model calls of a job, in the order of their calls.
    pub fn inference_runs(&self, job: JobId) -> Result<Vec<InferenceRun>> {
        lock(&self.store).inference_runs(job)
    }

    pub fn with_evidence_policy(mut self, select: SelectEvidence) -> Meetings {
        self.select = select;
        self
    }

    /// The texts of all meetings that hold the words of `query`, best first.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let hits = search::search(&mut lock(&self.store), query, limit)?;
        read_for_search(&self.store, self.enhancing.get(), self.opened_at_ms);
        Ok(hits)
    }

    /// Asks the notes model a question about one meeting or about all meetings. The model reads lines that
    /// the search finds, and each statement of the answer cites lines that hold its quote. The user waits
    /// for it (docs/architecture.md, "Meeting chat", has the measured times). Nothing of the question or the
    /// answer is stored.
    pub fn ask(&self, scope: &ChatScope, question: &str) -> Result<ChatAnswer> {
        if search::expression(question, search::Words::Any).is_none() {
            return Err(Error::Invalid("the question has no word".into()));
        }
        let Some(workers) = self.enhancing.get() else {
            return Ok(ChatAnswer::NoModel);
        };
        let Some(model) = workers.models.usable() else {
            return Ok(ChatAnswer::NoModel);
        };
        if self.scheduler.speech_runs() {
            return Ok(ChatAnswer::Recording);
        }
        let Some(_turn) = workers.notes_turn.for_question() else {
            return Ok(ChatAnswer::Busy);
        };

        // With the search model, the lines also come by their meaning. Without it, by their words.
        let embedder = workers.embedder.as_ref().filter(|e| e.model().is_some());
        let vector = match embedder.map(|e| e.query_vector(question)) {
            None => None,
            Some(Ok(vector)) => Some(vector),
            Some(Err(Error::Interrupted)) => return Ok(ChatAnswer::Recording),
            Some(Err(e)) => {
                log::warn!("the chat reads lines by their words only: {e}");
                None
            }
        };
        // Before the vectors are read: this removes the vectors of another model.
        read_for_search(&self.store, self.enhancing.get(), self.opened_at_ms);
        let picked = chat::lines(&mut lock(&self.store), scope, question, vector.as_ref())?;
        if picked.is_empty() {
            return Ok(ChatAnswer::NoAnswer { read: 0 });
        }
        if let Some(embedder) = &workers.embedder {
            embedder.release();
        }

        let user = chat::request(question, &picked, chat::day_in_words);
        let (system, schema) = (chat::system(&picked), chat::schema(&picked));
        // A recording that starts ends the server, also in the middle of the answer.
        let asked = Instant::now();
        let answer = workers.chat_server.call(
            || workers.llm.session(&model.files[0]),
            |session| {
                session.complete(Completion {
                    system: &system,
                    user: &user,
                    schema: &schema,
                    max_tokens: chat::MAX_ANSWER_TOKENS,
                })
            },
        );
        let answer = match answer {
            Ok(answer) => answer,
            Err(Error::Interrupted) => return Ok(ChatAnswer::Recording),
            Err(e) => return Err(e),
        };
        // Numbers only: the text of a meeting does not go to the log.
        log::info!(
            "the chat model read {} lines ({} tokens, {} of them new) and wrote {} tokens in {:.1?}",
            picked.len(),
            answer.prompt_tokens,
            answer.read_tokens,
            answer.completion_tokens,
            asked.elapsed()
        );
        let reading = chat::read(&answer.text, &picked)?;
        if !reading.without_evidence.is_empty() {
            // The count only: the text of a meeting does not go to the log.
            log::info!(
                "the chat removed {} statements with no quote in a line",
                reading.without_evidence.len()
            );
        }
        Ok(if reading.statements.is_empty() {
            ChatAnswer::NoAnswer {
                read: picked.len() as u32,
            }
        } else {
            ChatAnswer::Answered {
                statements: reading.statements,
                later: reading.later,
            }
        })
    }

    /// The search with the search model: the texts that hold all the words of `query`, then the texts with
    /// the nearest meaning. It takes longer than `search` when the model is not in memory.
    pub fn search_with_meaning(&self, query: &str, limit: usize) -> Result<MeaningSearch> {
        let embedder = self.enhancing.get().and_then(|e| e.embedder.as_ref());
        let Some(embedder) = embedder.filter(|e| e.model().is_some()) else {
            return Ok(MeaningSearch::NoModel);
        };
        if search::expression(query, search::Words::All).is_none() {
            return Ok(MeaningSearch::Ready {
                hits: vec![],
                unread: 0,
            });
        }
        let vector = match embedder.query_vector(query) {
            Ok(vector) => vector,
            Err(Error::Interrupted) => return Ok(MeaningSearch::Recording),
            Err(e) => return Err(e),
        };
        // Before the vectors are read: this removes the vectors of another model.
        read_for_search(&self.store, self.enhancing.get(), self.opened_at_ms);
        let mut store = lock(&self.store);
        Ok(MeaningSearch::Ready {
            hits: search::with_meaning(&mut store, query, &vector, limit)?,
            unread: store.texts_without_vector_count()?,
        })
    }

    pub fn list(&self) -> Result<Vec<MeetingSummary>> {
        let mut meetings = lock(&self.store).list_meetings()?;
        for meeting in &mut meetings {
            meeting.pause = self.pause(&meeting.id);
        }
        Ok(meetings)
    }

    /// Read after the store, so a capture that ends in between shows no span rather than a stopped meeting with one.
    fn pause(&self, id: &MeetingId) -> Option<Pause> {
        lock(&self.recordings).get(id).and_then(Recording::pause)
    }

    /// A meeting with no title gets the title and the people of its calendar event, when the user turned the
    /// calendar on (docs/architecture.md, "Calendar").
    pub fn create(&self, title: &str) -> Result<Meeting> {
        let id = MeetingId::generate();
        let title = title.trim();
        let event = if title.is_empty() {
            self.calendar_event()
        } else {
            None
        };
        let meeting = Meeting {
            title: match &event {
                Some(event) => event.title.clone(),
                None if title.is_empty() => "Untitled meeting".into(),
                None => title.into(),
            },
            created_at_ms: now_ms(),
            started_at_ms: None,
            ended_at_ms: None,
            timezone: iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".into()),
            state: MeetingState::Draft,
            audio_dir: self
                .data_dir
                .join("meetings")
                .join(&id.0)
                .to_string_lossy()
                .into_owned(),
            recording_mode: None,
            audio: MeetingAudio::None,
            capture_scope: None,
            program_access: false,
            id,
        };
        let store = lock(&self.store);
        store.insert_meeting(&meeting)?;
        if let Some(event) = &event {
            store.set_invitees(&meeting.id, &event.people)?;
        }
        Ok(meeting)
    }

    /// The calendar event of a meeting that starts now. `None` with the calendar off, with no access, with no
    /// event, and when the sidecar fails: a meeting starts without the calendar. With the calendar off, the
    /// sidecar does not run.
    fn calendar_event(&self) -> Option<CalendarEvent> {
        let settings = lock(&self.store).settings();
        match settings {
            Ok(settings) if settings.calendar => {}
            Ok(_) => return None,
            Err(e) => {
                log::warn!("calendar: cannot read the settings: {e}");
                return None;
            }
        }
        match self.calendar(false) {
            Ok(now) => now
                .event
                .map(CalendarEvent::cleaned)
                .filter(|event| !event.title.is_empty()),
            Err(e) => {
                log::warn!("calendar: {e}. The new meeting has no calendar event.");
                None
            }
        }
    }

    /// The access to the calendar, and the event of a meeting that starts now. With `ask`, macOS asks the user
    /// for the access when it did not ask before.
    pub fn calendar(&self, ask: bool) -> Result<CalendarNow> {
        let timeout = if ask {
            self.capture.calendar_ask_timeout
        } else {
            self.capture.calendar_timeout
        };
        capture::calendar_now(&self.capture.command, ask, timeout)
    }

    pub fn rename(&self, id: &MeetingId, title: &str) -> Result<()> {
        lock(&self.store).rename_meeting(id, title.trim())
    }

    /// The folders, sorted by name.
    pub fn folders(&self) -> Result<Vec<Folder>> {
        lock(&self.store).folders()
    }

    pub fn create_folder(&self, name: &str) -> Result<Folder> {
        lock(&self.store).create_folder(folder_name(name)?, now_ms())
    }

    pub fn rename_folder(&self, id: &FolderId, name: &str) -> Result<()> {
        lock(&self.store).rename_folder(id, folder_name(name)?)
    }

    /// Deletes the folder. Its meetings stay, in no folder.
    pub fn delete_folder(&self, id: &FolderId) -> Result<()> {
        lock(&self.store).delete_folder(id)
    }

    /// Puts the meeting in a folder, or with `None` in no folder.
    pub fn set_folder(&self, id: &MeetingId, folder: Option<&FolderId>) -> Result<()> {
        lock(&self.store).set_meeting_folder(id, folder)
    }

    pub fn detail(&self, id: &MeetingId) -> Result<MeetingDetail> {
        let mut detail = self.stored_detail(id)?;
        let recording = lock(&self.recordings).get(id).cloned();
        detail.pause = recording.as_ref().and_then(Recording::pause);
        detail.capturing = recording.as_ref().and_then(Recording::scope);
        Ok(detail)
    }

    fn stored_detail(&self, id: &MeetingId) -> Result<MeetingDetail> {
        let store = lock(&self.store);
        let meeting = store.meeting(id)?;
        let revision = store.latest_revision(id)?;
        let (segments, participants) = match &revision {
            Some(r) => (store.segments(r.id)?, store.participants(r.id)?),
            None => (vec![], vec![]),
        };
        let (notes, evidence) = match store.latest_notes(id)? {
            Some((notes, links)) => (Some(notes), links),
            None => (None, vec![]),
        };
        Ok(MeetingDetail {
            meeting,
            revision,
            echoes: echo::find_echoes(&segments),
            segments,
            participants,
            gaps: store.gaps(id)?,
            sleeps: store.sleeps(id)?,
            notes,
            evidence,
            enhanced: store.latest_generated_note(id)?,
            enhance_job: store.latest_job(id, JobKind::Enhance)?,
            pause: None,
            capturing: None,
            invitees: store.invitees(id)?,
            template: store.template(id)?,
        })
    }

    /// Without a `mode`, the `recording_mode` setting applies.
    pub fn start_capture(&self, id: &MeetingId, mode: Option<RecordingMode>) -> Result<()> {
        let mut recordings = lock(&self.recordings);
        if let Some(other) = recordings.keys().next() {
            return Err(Error::Capture(format!(
                "meeting {other} is already recording"
            )));
        }
        let (meeting, settings) = {
            let store = lock(&self.store);
            (store.meeting(id)?, store.settings()?)
        };
        meeting.state.apply(Lifecycle::StartCapture)?;
        let audio = match mode.unwrap_or(settings.recording_mode) {
            RecordingMode::Recoverable => RecordAudio::Sealed {
                dir: PathBuf::from(&meeting.audio_dir),
                key: DataKey::generate()?,
            },
            RecordingMode::MemoryOnly => RecordAudio::MemoryOnly,
        };
        // From here to the end of the capture, no language model server runs.
        let speech = self.scheduler.speech();
        lock(&self.store).set_recording(id, audio.mode(), audio.key())?;
        let mut child =
            capture::spawn_record(&self.capture.command, &audio, &settings.capture_scope)?;
        let started = {
            let store = lock(&self.store);
            store
                .set_capture_scope(id, &settings.capture_scope)
                .and_then(|()| store.insert_revision(id, RevisionSource::Live, None, now_ms()))
                .and_then(|revision| {
                    store
                        .transition(id, Lifecycle::StartCapture, now_ms())
                        .map(|_| revision)
                })
        };
        let revision = match started {
            Ok(revision) => revision,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        self.sink.emit(CoreEvent::State(StatePayload {
            meeting_id: id.clone(),
            state: MeetingState::Recording,
            pause: None,
            model: None,
        }));
        let on_end = {
            let (store, recordings, select, id, enhancing) = (
                self.store.clone(),
                self.recordings.clone(),
                self.select,
                id.clone(),
                self.enhancing.clone(),
            );
            let opened_at_ms = self.opened_at_ms;
            Box::new(move |state: MeetingState| {
                lock(&recordings).remove(&id);
                let relinked = relink_latest_notes(&mut lock(&store), &id, select);
                if let Err(e) = relinked {
                    log::error!("cannot relink the notes of meeting {id}: {e}");
                }
                if let Err(e) = sweep(&store, now_ms()) {
                    log::error!("the audio sweep after a capture failed: {e}");
                }
                // The sidecar is gone, and its speech models with it. Now the language model has its turn.
                drop(speech);
                // The search model first: it takes seconds, and the note takes minutes.
                read_for_search(&store, enhancing.get(), opened_at_ms);
                if state == MeetingState::Stopped {
                    enhance_after_capture(&store, enhancing.get(), &id);
                }
            })
        };
        let recording = capture::supervise(
            child,
            SessionContext {
                meeting: id.clone(),
                revision,
                store: self.store.clone(),
                sink: self.sink.clone(),
                stop_timeout: self.capture.stop_timeout,
                on_end,
            },
        )?;
        recordings.insert(id.clone(), recording);
        Ok(())
    }

    /// Stops the capture and returns once the final state is stored. Stopping a meeting that is not recording
    /// does nothing.
    pub fn stop_capture(&self, id: &MeetingId) -> Result<()> {
        let recording = lock(&self.recordings).get(id).cloned();
        match recording {
            Some(recording) => recording.stop(),
            None => {
                lock(&self.store).meeting(id)?;
            }
        }
        Ok(())
    }

    /// Asks the sidecar to start a span. The span shows once the sidecar reports it.
    pub fn pause_capture(&self, id: &MeetingId, reason: PauseReason) -> Result<()> {
        self.recording(id)?.send(SidecarCommand::Pause { reason })
    }

    /// Asks the sidecar to end the span. The span ends once the sidecar reports it.
    pub fn resume_capture(&self, id: &MeetingId) -> Result<()> {
        self.recording(id)?.send(SidecarCommand::Resume)
    }

    fn recording(&self, id: &MeetingId) -> Result<Recording> {
        let recording = lock(&self.recordings).get(id).cloned();
        match recording {
            Some(recording) => Ok(recording),
            None => {
                let state = lock(&self.store).meeting(id)?.state;
                Err(Error::Invalid(format!(
                    "the meeting is {}, not recording",
                    state.as_str()
                )))
            }
        }
    }

    pub fn save_notes(
        &self,
        id: &MeetingId,
        doc_json: serde_json::Value,
        blocks: Vec<BlockInput>,
    ) -> Result<Vec<EvidenceLink>> {
        let mut seen = HashSet::new();
        if let Some(dup) = blocks.iter().find(|b| !seen.insert(&b.block_id)) {
            return Err(Error::Invalid(format!(
                "block id {} appears twice",
                dup.block_id
            )));
        }
        let mut store = lock(&self.store);
        let meeting = store.meeting(id)?;
        let blocks = evidence::to_note_blocks(blocks, meeting.started_at_ms, &store.sleeps(id)?);
        let links = evidence::link_blocks(&blocks, &citable_segments(&store, id)?, self.select);
        store.save_notes(id, &doc_json, &blocks, &links, now_ms())?;
        Ok(links)
    }

    /// Makes one meeting from each audio file, one file at a time, and reports each file with `import:state`
    /// events. A file that fails does not stop the files after it.
    pub fn import_audio_files(&self, files: &[PathBuf]) {
        let _one_at_a_time = lock(&self.importing);
        for (index, file) in files.iter().enumerate() {
            let report = |state| {
                self.sink.emit(CoreEvent::Import(ImportPayload {
                    file: file
                        .file_name()
                        .unwrap_or(file.as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                    position: index + 1,
                    of: files.len(),
                    state,
                }))
            };
            report(ImportState::Running);
            report(match self.import_audio(file) {
                Ok(meeting_id) => ImportState::Done { meeting_id },
                Err(ImportFailure { reason, meeting_id }) => {
                    // The name of a file can say what the meeting is about, so it stays out of the log.
                    log::error!(
                        "the import of file {} of {} failed: {reason}",
                        index + 1,
                        files.len()
                    );
                    ImportState::Failed {
                        reason: reason.to_string(),
                        meeting_id,
                    }
                }
            });
        }
    }

    /// Makes a stopped meeting from an audio file: the audio of the file is the system track, which holds all
    /// the speakers, and the transcript comes from the same work as "Rebuild transcript". The title is the
    /// name of the file. The meeting ends at the time the file was last changed, because that is the end of a
    /// recording that nobody changed after it.
    pub fn import_audio(&self, file: &Path) -> std::result::Result<MeetingId, ImportFailure> {
        let no_meeting = |reason| ImportFailure {
            reason,
            meeting_id: None,
        };
        let changed_at_ms = fs::metadata(file)
            .and_then(|file| file.modified())
            .map_err(|e| no_meeting(Error::Io(e)))?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let title = file
            .file_stem()
            .map(|name| name.to_string_lossy().trim().to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Imported audio".into());
        let meeting = self.create(&title).map_err(no_meeting)?;
        let stored = DataKey::generate().and_then(|key| {
            let duration_s = capture::import_audio(
                &self.capture.command,
                file,
                Path::new(&meeting.audio_dir),
                &key,
            )?;
            let ended_at_ms = changed_at_ms.min(now_ms());
            let started_at_ms = ended_at_ms - (duration_s * 1000.0).round() as i64;
            lock(&self.store).set_imported(&meeting.id, &key, started_at_ms, ended_at_ms)
        });
        if let Err(reason) = stored {
            // The draft has no use without the audio of the file.
            if let Err(e) = fs::remove_dir_all(&meeting.audio_dir) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    log::error!("cannot remove {}: {e}", meeting.audio_dir);
                }
            }
            let deleted = lock(&self.store).delete_meeting(&meeting.id);
            if let Err(e) = deleted {
                log::error!("cannot delete the draft of a failed import: {e}");
            }
            return Err(no_meeting(reason));
        }
        self.sink.emit(CoreEvent::State(StatePayload {
            meeting_id: meeting.id.clone(),
            state: MeetingState::Stopped,
            pause: None,
            model: None,
        }));
        // From here the meeting has its audio. "Rebuild transcript" can do this step again.
        self.rebuild_transcript(&meeting.id)
            .map_err(|reason| ImportFailure {
                reason,
                meeting_id: Some(meeting.id.clone()),
            })?;
        read_for_search(&self.store, self.enhancing.get(), self.opened_at_ms);
        enhance_after_capture(&self.store, self.enhancing.get(), &meeting.id);
        Ok(meeting.id)
    }

    /// Transcribes the track files again and stores the result as a new `batch` revision.
    pub fn rebuild_transcript(&self, id: &MeetingId) -> Result<()> {
        let (meeting, key) = {
            let store = lock(&self.store);
            (store.meeting(id)?, store.audio_key(id)?)
        };
        let refusal = match meeting.audio {
            _ if meeting.state == MeetingState::Recording => Some("the meeting is still recording"),
            MeetingAudio::Kept { .. } => None,
            MeetingAudio::None => Some("the meeting has no audio yet"),
            MeetingAudio::NotKept => {
                Some("the meeting was recorded in memory only, so it kept no audio")
            }
            MeetingAudio::Deleted { .. } => Some("the audio of the meeting was deleted"),
        };
        if let Some(reason) = refusal {
            return Err(Error::Invalid(format!(
                "cannot rebuild the transcript: {reason}"
            )));
        }
        // The sidecar loads the speech models for this work.
        let _speech = self.scheduler.speech();
        let mut segments = Vec::new();
        let mut model = None;
        let mut found = 0;
        // A meeting without an audio key was recorded before encryption, into plain files.
        let extension = if key.is_some() { "pcm.enc" } else { "pcm" };
        let file = |track: Track| {
            Path::new(&meeting.audio_dir).join(format!("{}.{extension}", track.as_str()))
        };
        let system = file(Track::System);
        for track in Track::ALL {
            let pcm = file(track);
            if !pcm.exists() {
                continue;
            }
            found += 1;
            let reference = (track == Track::Mic && system.exists()).then_some(system.as_path());
            // Only the system track holds more than one speaker.
            let transcription = capture::transcribe(
                &self.capture.command,
                &pcm,
                track,
                reference,
                track == Track::System,
                key.as_ref(),
            )?;
            model = model.or(transcription.model);
            segments.extend(
                segmenter::segment_all(track, transcription.words)
                    .into_iter()
                    .map(|d| d.into_segment(SegmentId::generate())),
            );
        }
        if found == 0 {
            return Err(Error::NotFound(format!(
                "audio files in {}",
                meeting.audio_dir
            )));
        }
        segments.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
        let mut store = lock(&self.store);
        // The speaker model can give a voice another slot than in the revision before, so a name follows the
        // voice by the time it speaks.
        let names = match store.latest_revision(id)? {
            Some(before) => speakers::carry_names(
                &store.segments(before.id)?,
                &store.participants(before.id)?,
                &segments,
            ),
            None => vec![],
        };
        store.insert_batch_revision(id, model.as_deref(), &segments, &names, now_ms())?;
        relink_latest_notes(&mut store, id, self.select)
    }

    /// Gives the speaker slot `speaker` of the latest transcript revision a name. An empty name removes it.
    /// During a recording the name goes into the revision that the capture writes. After it, the change is a
    /// new revision that corrects the latest one, and the notes link to its segments.
    pub fn rename_speaker(
        &self,
        id: &MeetingId,
        track: Track,
        speaker: u8,
        name: &str,
    ) -> Result<()> {
        let name = name.trim();
        if name.chars().count() > MAX_SPEAKER_NAME_CHARS {
            return Err(Error::Invalid(format!(
                "a speaker name has at most {MAX_SPEAKER_NAME_CHARS} characters"
            )));
        }
        let mut store = lock(&self.store);
        let meeting = store.meeting(id)?;
        let revision = store
            .latest_revision(id)?
            .ok_or_else(|| Error::Invalid("the meeting has no transcript yet".into()))?;
        let segments = store.segments(revision.id)?;
        if !segments
            .iter()
            .any(|s| s.track == track && s.speaker == Some(speaker))
        {
            return Err(Error::Invalid(format!(
                "the transcript has no speaker {speaker} on the {} track",
                track.as_str()
            )));
        }
        let before = store.participants(revision.id)?;
        let mut participants: Vec<Participant> = before
            .iter()
            .filter(|p| (p.track, p.speaker) != (track, speaker))
            .cloned()
            .collect();
        if !name.is_empty() {
            participants.push(Participant {
                track,
                speaker,
                name: name.into(),
            });
        }
        participants.sort_by_key(|p| (p.track, p.speaker));
        if participants == before {
            return Ok(());
        }
        if meeting.state == MeetingState::Recording {
            return store.set_participants(revision.id, &participants);
        }
        let copies: Vec<Segment> = segments
            .into_iter()
            .map(|s| Segment {
                id: SegmentId::generate(),
                ..s
            })
            .collect();
        store.insert_correction(id, &revision, &copies, &participants, now_ms())?;
        relink_latest_notes(&mut store, id, self.select)
    }

    /// Each name a speaker has in any meeting, as suggestions for a rename.
    pub fn speaker_names(&self) -> Result<Vec<String>> {
        lock(&self.store).participant_names()
    }

    /// Deletes the kept audio of a meeting that is not recording. A meeting with no kept audio is left as it is.
    pub fn delete_audio(&self, id: &MeetingId) -> Result<()> {
        let meeting = lock(&self.store).meeting(id)?;
        delete_kept_audio(&self.store, &meeting, now_ms())
    }

    /// Deletes a meeting that is not recording: its audio, then its notes, transcript and row. The audio goes
    /// first, so a failure between the two steps leaves a meeting without audio, not audio without a meeting.
    pub fn delete(&self, id: &MeetingId) -> Result<()> {
        let meeting = lock(&self.store).meeting(id)?;
        if meeting.state == MeetingState::Recording {
            return Err(Error::Invalid(
                "cannot delete a meeting that is recording. Stop the recording first".into(),
            ));
        }
        delete_kept_audio(&self.store, &meeting, now_ms())?;
        let mut store = lock(&self.store);
        store.delete_meeting(id)?;
        store.checkpoint()
    }

    /// Deletes the audio of every meeting whose `deleteAfterMs` is at or before `now_ms`. Returns their ids.
    pub fn sweep_audio(&self, now_ms: i64) -> Result<Vec<MeetingId>> {
        sweep(&self.store, now_ms)
    }

    /// The running apps a capture scope can name, from `bircher-capture apps`.
    pub fn list_apps(&self) -> Result<Vec<RunningApp>> {
        capture::list_apps(&self.capture.command, self.capture.apps_timeout)
    }

    pub fn settings(&self) -> Result<Settings> {
        lock(&self.store).settings()
    }

    /// Sets the template of the next enhanced note of a meeting.
    pub fn set_template(&self, id: &MeetingId, template: TemplateId) -> Result<()> {
        lock(&self.store).set_template(id, template)
    }

    /// Opens a meeting to other programs, or closes it. Other programs read an open meeting only while
    /// `Settings::program_access` is on.
    pub fn set_program_access(&self, id: &MeetingId, open: bool) -> Result<()> {
        lock(&self.store).set_program_access(id, open)
    }

    /// The store for a read of another program. An error while the access is off.
    fn program_store(&self) -> Result<MutexGuard<'_, Store>> {
        let store = lock(&self.store);
        if !store.settings()?.program_access {
            return Err(Error::NoAccess(
                "The access for other programs is off. The user turns it on in the settings of Bircher."
                    .into(),
            ));
        }
        Ok(store)
    }

    /// The meetings that other programs can read, newest first.
    pub fn program_meetings(&self) -> Result<Vec<Meeting>> {
        self.program_store()?.program_meetings()
    }

    /// One meeting that other programs can read, with its texts: the title, the transcript lines and the
    /// blocks of the notes. A meeting that is not open gives the same error as a meeting that is not there.
    pub fn program_meeting(&self, id: &MeetingId) -> Result<(Meeting, Vec<SearchText>)> {
        let store = self.program_store()?;
        match store.meeting(id) {
            Ok(meeting) if meeting.program_access => {
                let texts = search::texts(&store, id)?;
                Ok((meeting, texts))
            }
            Ok(_) | Err(Error::NotFound(_)) => Err(Error::NoAccess(
                "No meeting with this id is open to other programs.".into(),
            )),
            Err(e) => Err(e),
        }
    }

    /// The texts with the words of `query` in the meetings that other programs can read, best first.
    pub fn program_search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let mut store = self.program_store()?;
        search::search_within(&mut store, query, Within::OpenToPrograms, limit)
    }

    /// Stores the settings and runs the sweep, so a shorter retention applies to old meetings at once.
    pub fn set_settings(&self, mut settings: Settings) -> Result<()> {
        if let Retention::Days { days } = settings.audio_retention {
            if !(1..=3650).contains(&days) {
                return Err(Error::Invalid(format!(
                    "the audio retention must be 1 to 3650 days, not {days}"
                )));
            }
        }
        settings.capture_scope = checked_scope(settings.capture_scope)?;
        // The watch starts before the setting is stored, so the setting is not "on" with no watch.
        if settings.call_prompt {
            self.watch_calls(true)?;
        }
        lock(&self.store).set_settings(&settings)?;
        if !settings.call_prompt {
            self.watch_calls(false)?;
        }
        sweep(&self.store, now_ms()).map(drop)
    }
}

/// Work with the notes model. It waits for its turn: a question of the chat can use the model now. The
/// servers that stay in memory end before the work starts: the work starts its own server of the notes
/// model, which holds about 8 GB, and two of them are too much for a Mac with 16 GB.
struct NotesModelTurn {
    turn: Arc<ModelTurn>,
    chat_server: Arc<WarmServer>,
    embedder: Option<Arc<Embedder>>,
    work: Arc<dyn JobHandler>,
}

impl JobHandler for NotesModelTurn {
    fn run(&self, job: &Job, steps: &Steps<'_>) -> Result<()> {
        let _turn = self.turn.for_note();
        self.chat_server.release();
        if let Some(embedder) = &self.embedder {
            embedder.release();
        }
        self.work.run(job, steps)
    }
}

/// An `embed` job. It waits while a question of the chat has the turn: the chat ends the server of the search
/// model before the notes model starts, and this job must not start it again beside the notes model.
struct SearchModelTurn {
    turn: Arc<ModelTurn>,
    work: Arc<dyn JobHandler>,
}

impl JobHandler for SearchModelTurn {
    fn run(&self, job: &Job, steps: &Steps<'_>) -> Result<()> {
        let _turn = lock(&self.turn.taken);
        self.work.run(job, steps)
    }
}

/// The turn for work with a model: the job for an enhanced note, a question of the chat, or an `embed` job.
/// One of them runs at a time.
#[derive(Default)]
struct ModelTurn {
    taken: Mutex<()>,
    /// The job for an enhanced note has the turn or waits for it. That job can take minutes.
    note_in_work: AtomicBool,
}

impl ModelTurn {
    /// The turn for the job of an enhanced note. It waits for a question or an `embed` job that runs.
    fn for_note(&self) -> impl Drop + '_ {
        struct Note<'a>(&'a ModelTurn, #[allow(dead_code)] MutexGuard<'a, ()>);
        impl Drop for Note<'_> {
            fn drop(&mut self) {
                self.0.note_in_work.store(false, Ordering::SeqCst);
            }
        }
        self.note_in_work.store(true, Ordering::SeqCst);
        Note(self, lock(&self.taken))
    }

    /// The turn for a question of the chat, or `None` while an enhanced note is in work. It waits for an
    /// `embed` job that runs: that takes seconds.
    fn for_question(&self) -> Option<MutexGuard<'_, ()>> {
        loop {
            if self.note_in_work.load(Ordering::SeqCst) {
                return None;
            }
            match self.taken.try_lock() {
                Ok(turn) => return Some(turn),
                Err(sync::TryLockError::Poisoned(turn)) => return Some(turn.into_inner()),
                Err(sync::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

/// Makes the search index current, and puts an `embed` job in the queue for each meeting that has a text
/// with no vector. It does nothing when the search model is not on this Mac.
fn read_for_search(store: &Mutex<Store>, enhancing: Option<&Enhancing>, opened_at_ms: i64) {
    let Some(enhancing) = enhancing else { return };
    let Some(model) = enhancing.embedder.as_ref().and_then(|e| e.model()) else {
        return;
    };
    let waiting = || -> Result<Vec<MeetingId>> {
        let mut store = lock(store);
        store.use_vector_model(&model)?;
        search::refresh(&mut store)?;
        let mut waiting = vec![];
        for id in store.meetings_without_vectors()? {
            // The texts of a recording change each second. Its job starts at the end of the recording.
            if store.meeting(&id)?.state == MeetingState::Recording {
                continue;
            }
            let needs_job = match store.latest_job(&id, JobKind::Embed)? {
                None => true,
                Some(job) => match job.state {
                    // The job reads the texts that are in the index when it runs.
                    JobState::Queued | JobState::Running => false,
                    // A job that failed in this run of the app would fail again at each search.
                    JobState::Failed => job.finished_at_ms.is_none_or(|at| at < opened_at_ms),
                    _ => true,
                },
            };
            if needs_job {
                waiting.push(id);
            }
        }
        Ok(waiting)
    };
    match waiting() {
        Ok(meetings) => {
            for id in meetings {
                if let Err(e) = enhancing.jobs.enqueue(&id, JobKind::Embed) {
                    log::error!("cannot start the search model for meeting {id}: {e}");
                }
            }
        }
        Err(e) => log::error!("cannot read the search index: {e}"),
    }
}

/// Puts the job for the enhanced note in the queue when the setting asks for it and the job can do its work.
fn enhance_after_capture(store: &Mutex<Store>, enhancing: Option<&Enhancing>, id: &MeetingId) {
    let Some(enhancing) = enhancing else { return };
    let wanted = {
        let store = lock(store);
        store.settings().map(|s| s.auto_enhance).unwrap_or(false)
            && enhance::reading(&store, id).is_ok()
    };
    if !wanted || enhancing.models.usable().is_none() {
        return;
    }
    if let Err(e) = enhancing.jobs.enqueue(id, JobKind::Enhance) {
        log::error!("cannot start the enhanced note of meeting {id}: {e}");
    }
}

/// The sidecar never taps Bircher, and `--system-apps` takes 1 to 32 apps (docs/capture-protocol.md).
fn checked_scope(scope: CaptureScope) -> Result<CaptureScope> {
    let CaptureScope::Apps { mut apps } = scope else {
        return Ok(scope);
    };
    apps.retain(|app| !Identity::BUNDLE_IDS.contains(&app.bundle_id.as_str()));
    match apps.len() {
        0 => Err(Error::Invalid(
            "the capture scope must name at least one app other than Bircher".into(),
        )),
        n if n > MAX_SCOPE_APPS => Err(Error::Invalid(format!(
            "the capture scope can name at most {MAX_SCOPE_APPS} apps, not {n}"
        ))),
        _ => Ok(CaptureScope::Apps { apps }),
    }
}

const MAX_SCOPE_APPS: usize = 32;

/// Why an audio file is not a meeting with a transcript. With a `meeting_id`, the audio is in that meeting
/// and only the transcript failed.
#[derive(Debug)]
pub struct ImportFailure {
    pub reason: Error,
    pub meeting_id: Option<MeetingId>,
}

/// Deletes the audio of every meeting whose retention ended at `now_ms`. One failure does not stop the others:
/// the first error comes back after all of them were tried.
fn sweep(store: &Mutex<Store>, now_ms: i64) -> Result<Vec<MeetingId>> {
    let expired: Vec<Meeting> = lock(store)
        .meetings()?
        .into_iter()
        .filter(|m| m.audio.expired(now_ms))
        .collect();
    let mut deleted = Vec::new();
    let mut first_error = None;
    for meeting in expired {
        match delete_kept_audio(store, &meeting, now_ms) {
            Ok(()) => deleted.push(meeting.id),
            Err(e) => {
                log::error!("cannot delete the audio of meeting {}: {e}", meeting.id);
                first_error.get_or_insert(e);
            }
        }
    }
    if !deleted.is_empty() {
        log::info!("deleted the audio of meetings {deleted:?} after their retention");
    }
    first_error.map_or(Ok(deleted), Err)
}

/// Removes the audio files first, then clears the key and marks the audio deleted in one statement. A crash
/// between the two leaves no files and audio that still reads `kept`, so running it again finishes the job.
fn delete_kept_audio(store: &Mutex<Store>, meeting: &Meeting, now_ms: i64) -> Result<()> {
    if meeting.state == MeetingState::Recording {
        return Err(Error::Invalid(
            "cannot delete the audio of a meeting that is recording".into(),
        ));
    }
    if !matches!(meeting.audio, MeetingAudio::Kept { .. }) {
        return Ok(());
    }
    let dir = Path::new(&meeting.audio_dir);
    let track_files = Track::ALL
        .into_iter()
        .flat_map(|t| ["pcm.enc", "pcm"].map(|extension| format!("{}.{extension}", t.as_str())));
    for name in track_files.chain(["capture.json".into()]) {
        ignore(fs::remove_file(dir.join(name)), &[io::ErrorKind::NotFound])?;
    }
    ignore(
        fs::remove_dir(dir),
        &[io::ErrorKind::NotFound, io::ErrorKind::DirectoryNotEmpty],
    )?;
    let store = lock(store);
    store.mark_audio_deleted(&meeting.id, now_ms)?;
    // Until a checkpoint, older WAL frames or the page in the database file still hold the key.
    store.checkpoint()
}

fn ignore(result: io::Result<()>, kinds: &[io::ErrorKind]) -> io::Result<()> {
    match result {
        Err(e) if kinds.contains(&e.kind()) => Ok(()),
        result => result,
    }
}

/// A child process that another thread starts while the lock file is open shares the lock until the child's
/// program starts. So a lock that was just released can stay taken for some milliseconds.
const DATA_DIR_LOCK_WAIT: Duration = Duration::from_secs(1);

/// The open file holds the lock. The system releases it when the file closes, also when the process dies.
fn lock_data_dir(data_dir: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir.join("bircher.lock"))?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if start.elapsed() < DATA_DIR_LOCK_WAIT => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(TryLockError::WouldBlock) => {
                return Err(Error::DataDir(format!(
                    "{} is already open in another Bircher process",
                    data_dir.display()
                )))
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

/// The latest revision's segments a note can cite.
fn citable_segments(store: &Store, id: &MeetingId) -> Result<Vec<Segment>> {
    match store.latest_revision(id)? {
        Some(revision) => Ok(echo::without_echoes(store.segments(revision.id)?)),
        None => Ok(vec![]),
    }
}

/// Points the latest note revision at the latest transcript revision. Saves the notes only when the links change.
fn relink_latest_notes(store: &mut Store, id: &MeetingId, select: SelectEvidence) -> Result<()> {
    let Some((notes, old_links)) = store.latest_notes(id)? else {
        return Ok(());
    };
    let links = evidence::link_blocks(&notes.blocks, &citable_segments(store, id)?, select);
    if links != old_links {
        store.save_notes(id, &notes.doc_json, &notes.blocks, &links, now_ms())?;
    }
    Ok(())
}
