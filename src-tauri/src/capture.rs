//! Supervises the capture sidecar: resolves and spawns it, routes its events to the segmenter, the store and
//! the UI, and stops it.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::domain::*;
use crate::error::{Error, Result};
use crate::events::*;
use crate::keys::DataKey;
use crate::protocol::{self, SidecarCommand, SidecarEvent};
use crate::segmenter::{SegmentDraft, Segmenter};
use crate::speakers::{SpeakerGate, SpeakerTimeline, SpokenWord};
use crate::store::Store;
use crate::trust::SidecarRequirement;
use crate::{lock, now_ms};

/// How long a sidecar may keep running after it emitted `stopped`.
const EXIT_GRACE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub struct CaptureCommand {
    program: PathBuf,
    leading_args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    /// Pass `--disclaim` to `record` so macOS asks for audio permissions for the sidecar itself.
    disclaim: bool,
    /// The signature the program file must have before each run.
    signature: Option<SidecarRequirement>,
}

impl CaptureCommand {
    /// `BIRCHER_CAPTURE_BIN` first, then the Tauri sidecar, which Tauri places next to the app executable.
    /// Outside an `.app` bundle (`tauri dev`) the app has no usage descriptions, so a native sidecar disclaims.
    pub fn resolve(env_override: Option<OsString>, exe_dir: &Path) -> CaptureCommand {
        let mut command = match env_override.filter(|v| !v.is_empty()) {
            Some(path) => CaptureCommand::at(PathBuf::from(path)),
            None => CaptureCommand::at(exe_dir.join("bircher-capture")),
        };
        let bundled = exe_dir
            .ancestors()
            .any(|dir| dir.extension() == Some(OsStr::new("app")));
        command.disclaim = !bundled && command.leading_args.is_empty();
        command
    }

    /// A `.mjs` script runs with `node`.
    pub fn at(path: PathBuf) -> CaptureCommand {
        if path.extension() == Some(OsStr::new("mjs")) {
            CaptureCommand {
                program: "node".into(),
                leading_args: vec![path.into_os_string()],
                env: vec![],
                disclaim: false,
                signature: None,
            }
        } else {
            CaptureCommand {
                program: path,
                leading_args: vec![],
                env: vec![],
                disclaim: false,
                signature: None,
            }
        }
    }

    pub fn with_env(
        mut self,
        key: impl Into<OsString>,
        value: impl Into<OsString>,
    ) -> CaptureCommand {
        self.env.push((key.into(), value.into()));
        self
    }

    /// A sidecar chosen by `BIRCHER_CAPTURE_BIN` in a debug build is not checked.
    pub fn signed_as(mut self, signature: Option<SidecarRequirement>) -> CaptureCommand {
        self.signature = signature;
        self
    }

    fn command(&self, args: &[&OsStr]) -> Result<Command> {
        if let Some(signature) = &self.signature {
            signature.check(&self.program)?;
        }
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.leading_args)
            .args(args)
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        Ok(cmd)
    }

    fn record(&self, audio: &RecordAudio, scope: &CaptureScope) -> Result<Command> {
        let audio_args = match audio {
            RecordAudio::Sealed { dir, .. } => vec![
                OsStr::new("--out"),
                dir.as_os_str(),
                OsStr::new("--key"),
                OsStr::new("stdin"),
            ],
            RecordAudio::MemoryOnly => vec![OsStr::new("--audio"), OsStr::new("none")],
        };
        let system_apps = match scope {
            CaptureScope::All => None,
            CaptureScope::Apps { apps } => Some(OsString::from(
                apps.iter()
                    .map(|app| app.bundle_id.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            )),
        };
        let args: Vec<&OsStr> = self
            .disclaim
            .then_some(OsStr::new("--disclaim"))
            .into_iter()
            .chain([OsStr::new("record")])
            .chain(audio_args)
            .chain(
                system_apps
                    .iter()
                    .flat_map(|apps| [OsStr::new("--system-apps"), apps.as_os_str()]),
            )
            .collect();
        self.command(&args)
    }
}

impl fmt::Display for CaptureCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.program.display())?;
        for arg in &self.leading_args {
            write!(f, " {}", arg.to_string_lossy())?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct CaptureConfig {
    pub command: CaptureCommand,
    /// How long `stop` waits for `stopped` before it kills the sidecar. The sidecar finishes transcribing first.
    pub stop_timeout: Duration,
    /// How long `bircher-capture apps` may run before it is killed.
    pub apps_timeout: Duration,
    /// How long `bircher-capture calendar` may run before it is killed, when it shows no prompt. The start of
    /// a new meeting waits for it.
    pub calendar_timeout: Duration,
    /// The same with the prompt of macOS: the user needs the time to answer.
    pub calendar_ask_timeout: Duration,
}

impl CaptureConfig {
    pub fn new(command: CaptureCommand) -> CaptureConfig {
        CaptureConfig {
            command,
            stop_timeout: Duration::from_secs(30),
            apps_timeout: Duration::from_secs(5),
            calendar_timeout: Duration::from_secs(3),
            calendar_ask_timeout: Duration::from_secs(120),
        }
    }
}

/// What `record` does with the audio (docs/architecture.md, "Recording modes and audio retention").
pub enum RecordAudio {
    /// Track files in `dir`, sealed with `key`.
    Sealed { dir: PathBuf, key: DataKey },
    /// No audio on disk.
    MemoryOnly,
}

impl RecordAudio {
    pub fn mode(&self) -> RecordingMode {
        match self {
            RecordAudio::Sealed { .. } => RecordingMode::Recoverable,
            RecordAudio::MemoryOnly => RecordingMode::MemoryOnly,
        }
    }

    pub fn key(&self) -> Option<&DataKey> {
        match self {
            RecordAudio::Sealed { key, .. } => Some(key),
            RecordAudio::MemoryOnly => None,
        }
    }
}

/// Starts `record`. A sealed capture gets the meeting's audio key on stdin, before any other command.
pub fn spawn_record(
    command: &CaptureCommand,
    audio: &RecordAudio,
    scope: &CaptureScope,
) -> Result<Child> {
    if let RecordAudio::Sealed { dir, .. } = audio {
        fs::create_dir_all(dir)?;
    }
    let mut child = command
        .record(audio, scope)?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Error::Capture(format!("cannot start the capture sidecar `{command}`: {e}"))
        })?;
    let Some(key) = audio.key() else {
        return Ok(child);
    };
    let sent = match child.stdin.as_mut() {
        Some(stdin) => send_key(stdin, key),
        None => Err(io::Error::other("stdin is not piped")),
    };
    if let Err(e) = sent {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Error::Capture(format!(
            "cannot send the audio key to the capture sidecar: {e}"
        )));
    }
    Ok(child)
}

/// The key command (docs/capture-protocol.md, "The audio key on stdin"). Arguments and the environment are
/// readable by other processes, so the key goes only here.
fn send_key(stdin: &mut impl Write, key: &DataKey) -> io::Result<()> {
    stdin.write_all(format!("{{\"cmd\":\"key\",\"key\":\"{}\"}}\n", key.to_hex()).as_bytes())
}

enum Msg {
    Line(Vec<u8>),
    Eof,
    /// Answered once the command is written, and for `stop` once the session has ended.
    Command(SidecarCommand, Sender<Result<()>>),
}

/// What the sidecar reported last. It lives with the capture and ends with it.
#[derive(Default)]
struct Live {
    pause: Option<Pause>,
    scope: Option<LiveScope>,
}

/// A handle to a running capture session.
#[derive(Clone)]
pub struct Recording {
    tx: Sender<Msg>,
    live: Arc<Mutex<Live>>,
}

impl Recording {
    /// Writes `command` to the sidecar's stdin and returns once it is written. `stop` returns once the session has
    /// ended and its final state is stored. A command after `stop` is an error.
    pub fn send(&self, command: SidecarCommand) -> Result<()> {
        let ended = || Error::Invalid("the capture has ended".into());
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(Msg::Command(command, reply_tx))
            .map_err(|_| ended())?;
        reply_rx.recv().unwrap_or_else(|_| Err(ended()))
    }

    /// Asks the sidecar to stop and blocks until the session has ended and its final state is stored.
    pub fn stop(&self) {
        // An error means the session had ended already.
        let _ = self.send(SidecarCommand::Stop);
    }

    /// The span the sidecar reported last. It ends with the capture.
    pub fn pause(&self) -> Option<Pause> {
        lock(&self.live).pause
    }

    /// The scope the sidecar reported last. It ends with the capture.
    pub fn scope(&self) -> Option<LiveScope> {
        lock(&self.live).scope.clone()
    }
}

pub struct SessionContext {
    pub meeting: MeetingId,
    pub revision: RevisionId,
    pub store: Arc<Mutex<Store>>,
    pub sink: Arc<dyn EventSink>,
    pub stop_timeout: Duration,
    /// Runs after the final state is stored and before `capture:state` announces it.
    pub on_end: Box<dyn FnOnce(MeetingState) + Send>,
}

pub fn supervise(mut child: Child, ctx: SessionContext) -> Result<Recording> {
    let stdin = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Capture("sidecar stdout is not piped".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::Capture("sidecar stderr is not piped".into()))?;
    let (tx, rx) = mpsc::channel();
    let lines = tx.clone();
    let live = Arc::new(Mutex::new(Live::default()));
    let session = Session::new(ctx.meeting.clone(), ctx.revision, live.clone());
    thread::Builder::new()
        .name("capture-stdout".into())
        .spawn(move || read_lines(stdout, lines))?;
    thread::Builder::new()
        .name("capture-stderr".into())
        .spawn(move || log_stderr(stderr))?;
    thread::Builder::new()
        .name("capture-session".into())
        .spawn(move || run_session(child, stdin, rx, session, ctx))?;
    Ok(Recording { tx, live })
}

fn read_lines(stdout: impl Read, tx: Sender<Msg>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut line = Vec::new();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if tx.send(Msg::Line(line)).is_err() {
                    return;
                }
            }
        }
    }
    let _ = tx.send(Msg::Eof);
}

fn log_stderr(stderr: impl Read) {
    for line in BufReader::new(stderr).lines().map_while(|l| l.ok()) {
        log::info!(target: "bircher_capture", "{line}");
    }
}

fn run_session(
    mut child: Child,
    mut stdin: Option<ChildStdin>,
    rx: Receiver<Msg>,
    mut session: Session,
    ctx: SessionContext,
) {
    let mut deadline: Option<Instant> = None;
    let mut waiters: Vec<Sender<Result<()>>> = Vec::new();
    loop {
        let msg = match deadline {
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match msg {
            Ok(Msg::Line(line)) => {
                if session.handle_line(&line, &ctx.store, &*ctx.sink) == Handled::Stopped {
                    deadline.get_or_insert(Instant::now() + EXIT_GRACE);
                }
            }
            Ok(Msg::Command(SidecarCommand::Stop, waiter)) => {
                waiters.push(waiter);
                if let Some(mut pipe) = stdin.take() {
                    if let Err(e) = SidecarCommand::Stop.write_to(&mut pipe) {
                        log::warn!("cannot send stop to the capture sidecar: {e}");
                    }
                }
                deadline.get_or_insert(Instant::now() + ctx.stop_timeout);
            }
            Ok(Msg::Command(command, reply)) => {
                let _ = reply.send(write_command(stdin.as_mut(), command));
            }
            Ok(Msg::Eof) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                log::warn!(
                    "capture sidecar for meeting {} did not exit in time; killing it",
                    ctx.meeting
                );
                if let Err(e) = child.kill() {
                    log::warn!("cannot kill the capture sidecar: {e}");
                }
                break;
            }
        }
    }
    drop(stdin);
    match child.wait() {
        Ok(status) => log::info!(
            "capture sidecar for meeting {} exited: {status}",
            ctx.meeting
        ),
        Err(e) => log::warn!("cannot reap the capture sidecar: {e}"),
    }
    let (state, model) = session.finish(&ctx.store, &*ctx.sink);
    (ctx.on_end)(state);
    ctx.sink.emit(CoreEvent::State(StatePayload {
        meeting_id: ctx.meeting,
        state,
        pause: None,
        model,
    }));
    for waiter in waiters {
        let _ = waiter.send(Ok(()));
    }
}

/// `stdin` is `None` once `stop` was sent.
fn write_command(stdin: Option<&mut ChildStdin>, command: SidecarCommand) -> Result<()> {
    let pipe = stdin.ok_or_else(|| Error::Invalid("the capture is stopping".into()))?;
    command.write_to(pipe).map_err(|e| {
        Error::Capture(format!(
            "cannot send {command:?} to the capture sidecar: {e}"
        ))
    })
}

/// A sidecar line can hold transcript words, so a skipped line is logged by its type and size only. The error
/// text of serde can quote a value from the line too, so only its class is logged.
fn log_unknown(line: &str) {
    log::warn!(
        "skipping a sidecar event of unknown type {:?} ({} bytes)",
        event_type(line),
        line.len()
    );
}

fn log_malformed(line: &str, e: &serde_json::Error) {
    log::warn!(
        "skipping a malformed sidecar line of type {:?} ({:?} error, {} bytes)",
        event_type(line),
        e.classify(),
        line.len()
    );
}

fn event_type(line: &str) -> String {
    #[derive(Deserialize)]
    struct Tagged {
        #[serde(rename = "type")]
        kind: String,
    }
    serde_json::from_str::<Tagged>(line).map_or_else(|_| String::new(), |t| t.kind)
}

#[derive(Debug, PartialEq, Eq)]
enum Handled {
    Continue,
    Stopped,
}

/// Routes one capture session's events. Owned by the session thread.
struct Session {
    meeting: MeetingId,
    revision: RevisionId,
    segmenter: Segmenter,
    segment_ids: HashMap<(Track, u32), SegmentId>,
    /// Holds the committed words of a track until their speaker is known.
    gates: BTreeMap<Track, SpeakerGate>,
    /// The provisional words the sidecar sent last for each track.
    provisional: BTreeMap<Track, Vec<Word>>,
    model: Option<ModelStatus>,
    /// Shared with the `Recording`, so every view reads what the sidecar reported last.
    live: Arc<Mutex<Live>>,
    /// How the capture ended, once the sidecar said so. No verdict at exit means the sidecar died.
    ending: Option<Lifecycle>,
    /// The span whose gaps the sidecar has not sent yet. A sidecar that dies during a span never sends them.
    unclosed_span: Option<Pause>,
    /// The latest session time the sidecar reported.
    last_t: f64,
}

impl Session {
    fn new(meeting: MeetingId, revision: RevisionId, live: Arc<Mutex<Live>>) -> Session {
        Session {
            meeting,
            revision,
            segmenter: Segmenter::default(),
            segment_ids: HashMap::new(),
            gates: BTreeMap::new(),
            provisional: BTreeMap::new(),
            model: None,
            live,
            ending: None,
            unclosed_span: None,
            last_t: 0.0,
        }
    }

    fn recording_state(&self) -> StatePayload {
        StatePayload {
            meeting_id: self.meeting.clone(),
            state: MeetingState::Recording,
            pause: lock(&self.live).pause,
            model: self.model.clone(),
        }
    }

    fn set_pause(&self, pause: Option<Pause>, sink: &dyn EventSink) {
        lock(&self.live).pause = pause;
        sink.emit(CoreEvent::State(self.recording_state()));
    }

    fn handle_line(&mut self, line: &[u8], store: &Mutex<Store>, sink: &dyn EventSink) -> Handled {
        let text = String::from_utf8_lossy(line);
        let text = text.trim();
        if text.is_empty() {
            return Handled::Continue;
        }
        let event = match protocol::parse_line(text) {
            Ok(SidecarEvent::Unknown) => {
                log_unknown(text);
                return Handled::Continue;
            }
            Ok(event) => event,
            Err(e) => {
                log_malformed(text, &e);
                return Handled::Continue;
            }
        };
        let handled = if matches!(event, SidecarEvent::Stopped { .. }) {
            Handled::Stopped
        } else {
            Handled::Continue
        };
        if let Err(e) = self.apply(event, store, sink) {
            log::error!(
                "cannot record a capture event for meeting {}: {e}",
                self.meeting
            );
        }
        handled
    }

    fn apply(
        &mut self,
        event: SidecarEvent,
        store: &Mutex<Store>,
        sink: &dyn EventSink,
    ) -> Result<()> {
        let meeting_id = self.meeting.clone();
        match event {
            SidecarEvent::Started {
                started_at_unix_ms,
                model,
                speakers,
                ..
            } => {
                for track in speakers {
                    self.gates.entry(track).or_default().expect_windows();
                }
                lock(store).set_capture_started(
                    &self.meeting,
                    self.revision,
                    started_at_unix_ms,
                    &model,
                )?;
            }
            SidecarEvent::Model {
                state, progress, ..
            } => {
                self.model = Some(ModelStatus { state, progress });
                sink.emit(CoreEvent::State(self.recording_state()));
            }
            SidecarEvent::Level { t, levels } => {
                self.last_t = self.last_t.max(t);
                sink.emit(CoreEvent::Level(LevelPayload {
                    meeting_id,
                    t,
                    levels,
                }));
                for track in Track::ALL {
                    let late = match self.gates.get_mut(&track) {
                        Some(gate) => gate.clock(t),
                        None => continue,
                    };
                    if !late.is_empty() {
                        self.segment(track, late, store, sink)?;
                        self.emit_provisional(track, sink);
                    }
                }
            }
            SidecarEvent::Words {
                track,
                committed,
                provisional,
            } => {
                let now = self.last_t;
                let spoken = self.gates.entry(track).or_default().words(committed, now);
                self.segment(track, spoken, store, sink)?;
                self.provisional.insert(track, provisional);
                self.emit_provisional(track, sink);
            }
            SidecarEvent::Speakers {
                track, end, spans, ..
            } => {
                let now = self.last_t;
                let spoken = self
                    .gates
                    .entry(track)
                    .or_default()
                    .window(end, &spans, now);
                if !spoken.is_empty() {
                    self.segment(track, spoken, store, sink)?;
                    self.emit_provisional(track, sink);
                }
            }
            SidecarEvent::Gap {
                track,
                start,
                end,
                reason,
            } => {
                let gap = Gap {
                    track,
                    start_s: start,
                    end_s: end,
                    reason,
                };
                if self
                    .unclosed_span
                    .is_some_and(|span| span.reason.gap() == reason && span.since_s == start)
                {
                    self.unclosed_span = None;
                }
                lock(store).insert_gap(&self.meeting, &gap)?;
                sink.emit(CoreEvent::Gap(GapPayload { meeting_id, gap }));
            }
            SidecarEvent::Sleep { t, slept_s, ended } => {
                self.last_t = self.last_t.max(t);
                let sleep = Sleep {
                    at_s: t,
                    slept_s,
                    ended,
                };
                lock(store).insert_sleep(&self.meeting, &sleep)?;
                sink.emit(CoreEvent::Sleep(SleepPayload { meeting_id, sleep }));
            }
            SidecarEvent::Warning { code, message } => {
                log::warn!("capture warning {code}: {message}");
                if code == "speakers_unavailable" {
                    self.release_waiting_words(store, sink)?;
                }
                sink.emit(CoreEvent::Warning(WarningPayload {
                    meeting_id,
                    code,
                    message,
                }));
            }
            SidecarEvent::Error {
                code,
                message,
                fatal,
            } => {
                log::error!("capture error {code} (fatal: {fatal}): {message}");
                if fatal {
                    self.ending = Some(Lifecycle::CaptureLost);
                }
                sink.emit(CoreEvent::Warning(WarningPayload {
                    meeting_id,
                    code,
                    message,
                }));
            }
            SidecarEvent::Stopped { .. } => {
                self.ending.get_or_insert(Lifecycle::CaptureEnded);
            }
            SidecarEvent::Pause { t, reason } => {
                let span = Pause { reason, since_s: t };
                self.unclosed_span = Some(span);
                self.last_t = self.last_t.max(t);
                self.set_pause(Some(span), sink)
            }
            SidecarEvent::Resume { .. } => self.set_pause(None, sink),
            SidecarEvent::Scope { all, apps } => {
                let scope = LiveScope { all, apps };
                lock(&self.live).scope = Some(scope.clone());
                sink.emit(CoreEvent::Scope(ScopePayload { meeting_id, scope }));
            }
            SidecarEvent::Check { .. }
            | SidecarEvent::Apps { .. }
            | SidecarEvent::Mic { .. }
            | SidecarEvent::Calendar { .. }
            | SidecarEvent::Unknown => {}
        }
        Ok(())
    }

    /// Puts words that left their gate into segments and stores what changed.
    fn segment(
        &mut self,
        track: Track,
        spoken: Vec<SpokenWord>,
        store: &Mutex<Store>,
        sink: &dyn EventSink,
    ) -> Result<()> {
        let drafts = self.segmenter.push(track, spoken);
        self.store_drafts(drafts, store, sink)
    }

    /// The words of `track` that are in no segment yet: the committed words that wait for their speaker, then
    /// the sidecar's provisional words.
    fn emit_provisional(&self, track: Track, sink: &dyn EventSink) {
        let waiting = self.gates.get(&track).into_iter().flat_map(|g| g.waiting());
        let provisional = self.provisional.get(&track).into_iter().flatten();
        sink.emit(CoreEvent::Provisional(ProvisionalPayload {
            meeting_id: self.meeting.clone(),
            track,
            words: waiting.chain(provisional).cloned().collect(),
        }));
    }

    /// No more speaker windows come, so no word waits for one.
    fn release_waiting_words(&mut self, store: &Mutex<Store>, sink: &dyn EventSink) -> Result<()> {
        for track in Track::ALL {
            let now = self.last_t;
            let spoken = match self.gates.get_mut(&track) {
                Some(gate) => gate.give_up(now),
                None => continue,
            };
            if !spoken.is_empty() {
                self.segment(track, spoken, store, sink)?;
                self.emit_provisional(track, sink);
            }
        }
        Ok(())
    }

    fn store_drafts(
        &mut self,
        drafts: Vec<SegmentDraft>,
        store: &Mutex<Store>,
        sink: &dyn EventSink,
    ) -> Result<()> {
        if drafts.is_empty() {
            return Ok(());
        }
        let segments: Vec<Segment> = drafts
            .into_iter()
            .map(|d| {
                let id = self
                    .segment_ids
                    .entry((d.track, d.index))
                    .or_insert_with(SegmentId::generate)
                    .clone();
                d.into_segment(id)
            })
            .collect();
        let echoes = {
            let store = lock(store);
            store.upsert_segments(self.revision, &segments)?;
            crate::echo::find_echoes(&store.segments(self.revision)?)
        };
        sink.emit(CoreEvent::Segments(SegmentsPayload {
            meeting_id: self.meeting.clone(),
            revision_id: self.revision,
            upserted: segments,
            echoes,
        }));
        Ok(())
    }

    /// Stores the gaps of a span the sidecar never closed. It ends at the latest time the sidecar reported.
    fn close_span(&self, span: Pause, store: &Mutex<Store>, sink: &dyn EventSink) {
        for track in Track::ALL {
            let gap = Gap {
                track,
                start_s: span.since_s,
                end_s: self.last_t.max(span.since_s),
                reason: span.reason.gap(),
            };
            let stored = lock(store).insert_gap(&self.meeting, &gap);
            if let Err(e) = stored {
                log::error!("cannot store a gap of meeting {}: {e}", self.meeting);
                continue;
            }
            sink.emit(CoreEvent::Gap(GapPayload {
                meeting_id: self.meeting.clone(),
                gap,
            }));
        }
    }

    /// Closes every open segment and stores the meeting's final state.
    fn finish(
        mut self,
        store: &Mutex<Store>,
        sink: &dyn EventSink,
    ) -> (MeetingState, Option<ModelStatus>) {
        *lock(&self.live) = Live::default();
        if let Some(span) = self.unclosed_span.take() {
            self.close_span(span, store, sink);
        }
        if let Err(e) = self.release_waiting_words(store, sink) {
            log::error!(
                "cannot store the last words of meeting {}: {e}",
                self.meeting
            );
        }
        let drafts = self.segmenter.finish();
        if let Err(e) = self.store_drafts(drafts, store, sink) {
            log::error!(
                "cannot close the open segments of meeting {}: {e}",
                self.meeting
            );
        }
        for track in Track::ALL {
            sink.emit(CoreEvent::Provisional(ProvisionalPayload {
                meeting_id: self.meeting.clone(),
                track,
                words: vec![],
            }));
        }
        let event = self.ending.unwrap_or(Lifecycle::CaptureLost);
        let state = lock(store)
            .transition(&self.meeting, event, now_ms())
            .unwrap_or_else(|e| {
                log::error!(
                    "cannot store the end of capture for meeting {}: {e}",
                    self.meeting
                );
                MeetingState::Interrupted
            });
        (state, self.model)
    }
}

/// Runs `bircher-capture apps` and returns the apps of its `apps` event. Kills the sidecar after `timeout`.
pub fn list_apps(command: &CaptureCommand, timeout: Duration) -> Result<Vec<RunningApp>> {
    one_shot(command, &["apps"], timeout)?
        .into_iter()
        .find_map(|event| match event {
            SidecarEvent::Apps { apps } => Some(apps),
            _ => None,
        })
        .ok_or_else(|| Error::Capture("bircher-capture apps printed no apps event".into()))
}

/// Runs `bircher-capture calendar` and returns its answer: the access to the calendar, and the event of a
/// meeting that starts now. With `ask`, macOS asks the user for the access when it did not ask before, so
/// `timeout` must give the user the time to answer. Without `ask`, the sidecar shows no prompt.
pub fn calendar_now(command: &CaptureCommand, ask: bool, timeout: Duration) -> Result<CalendarNow> {
    let args: &[&str] = if ask {
        &["calendar", "--ask", "on"]
    } else {
        &["calendar"]
    };
    one_shot(command, args, timeout)?
        .into_iter()
        .find_map(|event| match event {
            SidecarEvent::Calendar { access, event } => Some(CalendarNow { access, event }),
            _ => None,
        })
        .ok_or_else(|| Error::Capture("bircher-capture calendar printed no calendar event".into()))
}

/// A running `bircher-capture mic`: it reports the apps that use a microphone (docs/architecture.md, "Call
/// prompt"). The sidecar ends when this value drops.
pub struct MicWatch {
    child: Child,
    /// The sidecar ends when its stdin closes, so it also ends when the app ends in any way.
    stdin: Option<ChildStdin>,
    reader: Option<thread::JoinHandle<()>>,
}

impl MicWatch {
    /// Starts the sidecar. `report` gets each list of the sidecar, and an empty list when the sidecar ends:
    /// with no watch, no app is known to use a microphone.
    pub fn start(
        command: &CaptureCommand,
        report: impl Fn(Vec<AppRef>) + Send + 'static,
    ) -> Result<MicWatch> {
        let mut child = command
            .command(&[OsStr::new("mic")])?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                Error::Capture(format!("cannot start the capture sidecar `{command}`: {e}"))
            })?;
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(Error::Capture("sidecar output is not piped".into()));
        };
        thread::Builder::new()
            .name("capture-mic-stderr".into())
            .spawn(move || log_stderr(stderr))?;
        let reader = thread::Builder::new()
            .name("capture-mic-stdout".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
                    if line.trim().is_empty() {
                        continue;
                    }
                    match protocol::parse_line(&line) {
                        Ok(SidecarEvent::Mic { apps }) => report(apps),
                        Ok(SidecarEvent::Unknown) => log_unknown(&line),
                        Ok(_) => {}
                        Err(e) => log_malformed(&line, &e),
                    }
                }
                report(vec![]);
            })?;
        Ok(MicWatch {
            stdin: child.stdin.take(),
            child,
            reader: Some(reader),
        })
    }
}

impl Drop for MicWatch {
    /// Returns after the last report of the sidecar, so a new watch never gets the empty list of this one.
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// Runs a sidecar command that prints its events and ends, and returns the events. Kills the sidecar after
/// `timeout`. A fatal `error` event and an exit code that is not 0 are errors.
fn one_shot(
    command: &CaptureCommand,
    args: &[&str],
    timeout: Duration,
) -> Result<Vec<SidecarEvent>> {
    let name = args.first().copied().unwrap_or_default();
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let mut child = command
        .command(&args)?
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Error::Capture(format!("cannot start the capture sidecar `{command}`: {e}"))
        })?;
    let (Some(mut stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Error::Capture("sidecar output is not piped".into()));
    };
    thread::Builder::new()
        .name(format!("capture-{name}-stderr"))
        .spawn(move || log_stderr(stderr))?;
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name(format!("capture-{name}-stdout"))
        .spawn(move || {
            let mut out = Vec::new();
            let _ = tx.send(stdout.read_to_end(&mut out).map(|_| out));
        })?;
    let output = match rx.recv_timeout(timeout) {
        Ok(output) => output,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Capture(format!(
                "bircher-capture {name} did not answer in {timeout:?}"
            )));
        }
    };
    let status = child.wait()?;
    let mut events = vec![];
    for line in String::from_utf8_lossy(&output?)
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        match protocol::parse_line(line) {
            Ok(SidecarEvent::Error {
                code,
                message,
                fatal: true,
            }) => {
                return Err(Error::Capture(format!(
                    "bircher-capture {name} failed: {code}: {message}"
                )));
            }
            Ok(SidecarEvent::Unknown) => log_unknown(line),
            Ok(event) => events.push(event),
            Err(e) => log_malformed(line, &e),
        }
    }
    if !status.success() {
        return Err(Error::Capture(format!(
            "bircher-capture {name} exited with {status}"
        )));
    }
    Ok(events)
}

/// The words of one track file, from `bircher-capture transcribe`.
#[derive(Debug, Clone, PartialEq)]
pub struct Transcription {
    pub words: Vec<SpokenWord>,
    pub model: Option<String>,
}

/// `reference` is the system track file. The sidecar removes its echo from `pcm` before ASR. With `speakers`,
/// the sidecar also runs the speaker model on `pcm`, and each word has its speaker. With a `key`, both files
/// are sealed with it.
pub fn transcribe(
    command: &CaptureCommand,
    pcm: &Path,
    track: Track,
    reference: Option<&Path>,
    speakers: bool,
    key: Option<&DataKey>,
) -> Result<Transcription> {
    let mut args = vec![
        OsStr::new("transcribe"),
        OsStr::new("--pcm"),
        pcm.as_os_str(),
        OsStr::new("--track"),
        OsStr::new(track.as_str()),
    ];
    if let Some(reference) = reference {
        args.extend([OsStr::new("--reference"), reference.as_os_str()]);
    }
    if speakers {
        args.extend([OsStr::new("--speakers"), OsStr::new("on")]);
    }
    if key.is_some() {
        args.extend([OsStr::new("--key"), OsStr::new("stdin")]);
    }
    let mut child = command
        .command(&args)?
        .stdin(if key.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Error::Capture(format!("cannot start the capture sidecar `{command}`: {e}"))
        })?;
    // Dropping stdin after the key closes it, so the sidecar never waits for more commands.
    let sent = match (key, child.stdin.take()) {
        (Some(key), Some(mut stdin)) => send_key(&mut stdin, key),
        _ => Ok(()),
    };
    let output = child
        .wait_with_output()
        .map_err(|e| Error::Capture(format!("cannot run the capture sidecar `{command}`: {e}")))?;
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        log::info!(target: "bircher_capture", "{line}");
    }
    let mut words = Vec::new();
    let mut model = None;
    let mut timeline = SpeakerTimeline::default();
    for line in String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        match protocol::parse_line(line) {
            Ok(SidecarEvent::Words { committed, .. }) => words.extend(committed),
            Ok(SidecarEvent::Speakers { end, spans, .. }) => timeline.add(end, &spans),
            Ok(SidecarEvent::Model {
                name: Some(name), ..
            }) => model = Some(name),
            Ok(SidecarEvent::Error {
                code,
                message,
                fatal: true,
            }) => {
                return Err(Error::Capture(format!(
                    "transcribe {track:?} failed: {code}: {message}"
                )));
            }
            Ok(SidecarEvent::Unknown) => log_unknown(line),
            Ok(_) => {}
            Err(e) => log_malformed(line, &e),
        }
    }
    sent.map_err(|e| {
        Error::Capture(format!(
            "cannot send the audio key to transcribe {track:?}: {e}"
        ))
    })?;
    if !output.status.success() {
        return Err(Error::Capture(format!(
            "transcribe {track:?} exited with {}",
            output.status
        )));
    }
    Ok(Transcription {
        words: words.into_iter().map(|w| timeline.label(w)).collect(),
        model,
    })
}

/// Converts the audio file `file` to the system track file of a meeting in `dir`, sealed with `key`
/// (`bircher-capture import`). The answer is the length of the audio in seconds.
pub fn import_audio(
    command: &CaptureCommand,
    file: &Path,
    dir: &Path,
    key: &DataKey,
) -> Result<f64> {
    let args = [
        OsStr::new("import"),
        OsStr::new("--file"),
        file.as_os_str(),
        OsStr::new("--out"),
        dir.as_os_str(),
        OsStr::new("--key"),
        OsStr::new("stdin"),
    ];
    let mut child = command
        .command(&args)?
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Error::Capture(format!("cannot start the capture sidecar `{command}`: {e}"))
        })?;
    let sent = match child.stdin.take() {
        Some(mut stdin) => send_key(&mut stdin, key),
        None => Ok(()),
    };
    let output = child
        .wait_with_output()
        .map_err(|e| Error::Capture(format!("cannot run the capture sidecar `{command}`: {e}")))?;
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        log::info!(target: "bircher_capture", "{line}");
    }
    let mut duration_s = None;
    for line in String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        match protocol::parse_line(line) {
            Ok(SidecarEvent::Stopped { duration_s: s, .. }) => duration_s = Some(s),
            Ok(SidecarEvent::Error {
                code,
                message,
                fatal: true,
            }) => return Err(Error::Capture(format!("import failed: {code}: {message}"))),
            Ok(SidecarEvent::Unknown) => log_unknown(line),
            Ok(_) => {}
            Err(e) => log_malformed(line, &e),
        }
    }
    sent.map_err(|e| Error::Capture(format!("cannot send the audio key to import: {e}")))?;
    if !output.status.success() {
        return Err(Error::Capture(format!(
            "import exited with {}",
            output.status
        )));
    }
    duration_s
        .filter(|s| *s > 0.0)
        .ok_or_else(|| Error::Capture("import gave no audio".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record_args(command: &CaptureCommand) -> (String, Vec<String>) {
        args_of(command.record(
            &RecordAudio::Sealed {
                dir: "/m1".into(),
                key: DataKey::generate().unwrap(),
            },
            &CaptureScope::All,
        ))
    }

    fn args_of(cmd: Result<Command>) -> (String, Vec<String>) {
        let cmd = cmd.unwrap();
        (
            cmd.get_program().to_string_lossy().into_owned(),
            cmd.get_args()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
        )
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn a_sidecar_with_another_signature_does_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("bircher-capture");
        fs::write(&sidecar, "#!/bin/sh\n").unwrap();
        let requirement = SidecarRequirement::parse_for_test(
            "identifier \"app.bircher.capture\" and anchor apple generic",
        );
        let command = CaptureCommand::at(sidecar.clone()).signed_as(Some(requirement));
        let message = list_apps(&command, Duration::from_secs(5))
            .unwrap_err()
            .to_string();
        assert_eq!(
            message.split(": ").take(2).collect::<Vec<_>>(),
            [
                "capture",
                &format!(
                    "the helper program `{}` does not have the signature of the app",
                    sidecar.display()
                )
            ]
        );
        assert!(command
            .record(&RecordAudio::MemoryOnly, &CaptureScope::All)
            .is_err());
    }

    const BUNDLED: &str = "/Applications/Bircher.app/Contents/MacOS";
    const DEV: &str = "/repo/src-tauri/target/debug";

    struct Logs(Mutex<Vec<String>>);

    impl log::Log for Logs {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }

        fn log(&self, record: &log::Record) {
            lock(&self.0).push(record.args().to_string());
        }

        fn flush(&self) {}
    }

    static LOGS: Logs = Logs(Mutex::new(Vec::new()));

    /// Sends the log of this test binary to `LOGS`.
    fn capture_logs() {
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| {
            log::set_logger(&LOGS).unwrap();
            log::set_max_level(log::LevelFilter::Info);
        });
    }

    /// What the log received so far that contains `text`.
    fn logged(text: &str) -> Vec<String> {
        lock(&LOGS.0)
            .iter()
            .filter(|line| line.contains(text))
            .cloned()
            .collect()
    }

    #[test]
    fn a_skipped_sidecar_line_reaches_the_log_without_its_words() {
        capture_logs();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("talks.sh");
        std::fs::write(
            &path,
            [
                "#!/bin/sh",
                r#"echo '{"type":"diarization","text":"Quarterly pricing"}'"#,
                r#"echo '{"type":"words","track":"mic","committed":[{"w":"pricing","s":"pricing"}],"provisional":[]}'"#,
                r#"echo '{"type":"stopped","durationS":1,"files":{}}'"#,
            ]
            .join("\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();

        transcribe(
            &CaptureCommand::at(path),
            Path::new("/m1/mic.pcm"),
            Track::Mic,
            None,
            false,
            None,
        )
        .unwrap();
        assert_eq!(logged("pricing"), Vec::<String>::new());
        assert_eq!(
            logged("skipping"),
            [
                r#"skipping a sidecar event of unknown type "diarization" (49 bytes)"#,
                r#"skipping a malformed sidecar line of type "words" (Data error, 91 bytes)"#,
            ]
        );
    }

    #[test]
    fn the_environment_override_wins_and_mjs_runs_with_node() {
        assert_eq!(
            record_args(&CaptureCommand::resolve(
                Some("/repo/scripts/fake-capture.mjs".into()),
                Path::new(DEV)
            )),
            (
                "node".into(),
                strings(&[
                    "/repo/scripts/fake-capture.mjs",
                    "record",
                    "--out",
                    "/m1",
                    "--key",
                    "stdin"
                ])
            )
        );
        assert_eq!(
            record_args(&CaptureCommand::resolve(
                Some("/opt/bircher-capture".into()),
                Path::new(BUNDLED)
            )),
            (
                "/opt/bircher-capture".into(),
                strings(&["record", "--out", "/m1", "--key", "stdin"])
            )
        );
    }

    #[test]
    fn without_an_override_the_sidecar_next_to_the_executable_runs() {
        let expected = (
            format!("{BUNDLED}/bircher-capture"),
            strings(&["record", "--out", "/m1", "--key", "stdin"]),
        );
        assert_eq!(
            record_args(&CaptureCommand::resolve(None, Path::new(BUNDLED))),
            expected
        );
        assert_eq!(
            record_args(&CaptureCommand::resolve(
                Some("".into()),
                Path::new(BUNDLED)
            )),
            expected
        );
    }

    #[test]
    fn a_native_sidecar_outside_an_app_bundle_disclaims() {
        let command = CaptureCommand::resolve(None, Path::new(DEV));
        assert_eq!(
            record_args(&command),
            (
                format!("{DEV}/bircher-capture"),
                strings(&["--disclaim", "record", "--out", "/m1", "--key", "stdin"])
            )
        );
        assert_eq!(
            args_of(command.record(&RecordAudio::MemoryOnly, &CaptureScope::All)),
            (
                format!("{DEV}/bircher-capture"),
                strings(&["--disclaim", "record", "--audio", "none"])
            )
        );
    }
}
