# Bircher architecture (milestone 1)

Bircher is a local meeting notepad for macOS. It records the microphone and the meeting audio without a bot,
transcribes both on the device, and lets the user type rough notes. Each note block links back to the
transcript passages that were spoken when the user typed it.

Milestone 1 scope: reliable two-track capture, a recoverable transcript, and editable notes with evidence
links. No language model yet.

## Components

| Component | Path | Responsibility |
|---|---|---|
| Capture sidecar | `native/BircherCapture` (Swift) | Mic + system audio, shared clock, sealed PCM files, echo cancellation, Parakeet ASR, speaker spans. See `capture-protocol.md` |
| Application core | `src-tauri` (Rust, Tauri 2) | Meeting lifecycle, sidecar supervision, transcript segmentation, encrypted SQLite store, keys, evidence links |
| Notepad UI | `src` (React, TypeScript, Tiptap, Vite) | Meeting list, notepad, live transcript, evidence navigation |

The sidecar and the core share one contract: the NDJSON protocol. `fixtures/capture-session.ndjson` is a
recorded example of it. `scripts/fake-capture.mjs` replays that file with real timing, so the core and the UI
can run without a microphone or a model.

## Data model

SQLite file: `~/Library/Application Support/Bircher/bircher.db`. Audio: `~/Library/Application Support/Bircher/meetings/<meeting id>/`.
Both are encrypted (see "Encryption at rest").

| Table | Purpose |
|---|---|
| `meetings` | `id` (ULID text), `title`, `created_at_ms`, `started_at_ms` (session origin, null until capture starts), `ended_at_ms`, `timezone`, `state`, `audio_dir`, `audio_key` (32 random bytes, null for a meeting recorded before encryption), `recording_mode` (`recoverable` or `memory_only`, null for a draft), `audio_deleted_at_ms`, `capture_scope` (JSON `CaptureScope`, null for a draft and for a meeting recorded before capture scope), `search_stale` (1 when a text of the meeting changed after the search index was written), `program_access` (1 when the user opened the meeting to other programs), `invitees` (the names of the people of the calendar event as a JSON list, null with no event), `template` (the template of the enhanced note, null for `meeting`; see "Note templates"). `folder_id` (null: the meeting is in no folder) |
| `folders` | `id` (`fld_` + ULID), `name` (1 to 60 characters; no two folders have one name, in any letter case), `created_at_ms` |
| `settings` | `key`, `value` (JSON text). Keys: `recording_mode`, `audio_retention`, `capture_scope`, `auto_enhance`, `program_access`, `calendar`, `call_prompt` |
| `capture_gaps` | `meeting_id`, `track`, `start_s`, `end_s`, `reason` |
| `capture_sleeps` | `meeting_id`, `at_s` (session time of the sleep), `slept_s` (wall-clock seconds the Mac slept), `ended` (0 or 1: the sleep ended the recording) |
| `transcript_revisions` | `id`, `meeting_id`, `number` (1, 2, ...), `source` (`live` or `batch`), `asr_model`, `created_at_ms`, `corrects` (the revision that this one corrects, null for a capture and for a rebuild). Unique `(meeting_id, number)` |
| `transcript_segments` | `id` (text, `seg_<ulid>`), `revision_id`, `track`, `start_s`, `end_s`, `text`, `words_json` (committed words), `speaker` (slot of the speaker model, null when not known), `closed` (0 or 1) |
| `jobs` | `id`, `meeting_id`, `kind` (`enhance`, `embed`), `state` (`queued`, `running`, `done`, `failed`), `attempts`, `error`, `created_at_ms`, `started_at_ms`, `finished_at_ms`, `parts_done`, `parts_total` (how many of its model calls have their output; null before the first report of an attempt), `version` (grows with each change of the row). At most one `queued` or `running` job for each meeting and kind |
| `job_ids` | `last_id`: one row with the highest job id that the database gave out. A new job gets `last_id + 1`, so the id of a deleted job never comes back |
| `inference_runs` | `job_id`, `step`, `model_id`, `model_revision`, `quantisation`, `prompt_version`, `input_hash` (SHA-256 of the input text), `output`, `duration_ms`, `created_at_ms`. Primary key `(job_id, step)` |
| `participants` | `revision_id`, `track`, `speaker`, `name`: the name the user gave to one speaker slot of one revision. Primary key `(revision_id, track, speaker)` |
| `note_revisions` | `id`, `meeting_id`, `number`, `kind` (`human` for the notes that the user typed, `generated` for an enhanced note), `doc_json` (Tiptap JSON), `created_at_ms` (first save), `updated_at_ms` (last save), `job_id` (the job that wrote a `generated` revision, else null), `template` (the template that a `generated` note came from, null for `meeting`) |
| `note_blocks` | `note_revision_id`, `block_id`, `typed_at_s` (meeting time of the first keystroke, null if typed outside a capture), `text` |
| `evidence_links` | `note_revision_id`, `block_id`, `segment_id`, `kind` (`typed_during` for typed notes, `cited` for a source of an enhanced note) |
| `note_citations` | `note_revision_id`, `block_id`, `source_revision_id`, `source_block_id`: a block of an enhanced note cites a block of the typed notes. Primary key: all four |
| `search_index` | An FTS5 table with one row for each text that the search can find: `body`, `meeting_id`, `kind` (`title`, `segment`, `note`, `enhanced`), `ref` (the segment or the note block), `start_s`, `who`. See "Search" |
| `search_texts` | `row` (the rowid of the text in `search_index`), `meeting_id`, `kind`, `ref`, `vector` (256 signed bytes, null until the search model has read the text). See "Search" |

Rules:

- `meetings.state` is a state machine: `draft` (created, never recorded) to `recording` to `stopped`. A
  meeting found in `recording` at app launch moves to `interrupted`. An `interrupted` meeting in `recoverable`
  mode keeps its audio files, and the user can rebuild its transcript. In `memory_only` mode it keeps only
  the words that were committed before the interruption.
- A transcript revision is never edited after a newer revision exists. A rebuild creates a new revision.
  A change by the user after the recording, for example a speaker name, is also a new revision: a copy of
  the latest one with new segment ids and `corrects` set. Only a speaker name given during a recording goes
  into the revision that the capture still writes.
- The UI saves the notes 1 s after each pause in typing. The latest note revision stays open while saves
  come less than 30 s apart, for at most 5 minutes after its first save. A save into an open revision
  replaces its document, blocks and evidence links in one transaction. Any other save starts a new revision.
  A closed note revision never changes. So history keeps one revision per edit burst.
- The revision numbers of the typed notes and of the enhanced notes come from one counter for each meeting.
  The latest `human` revision is the notes of the user. The latest `generated` revision is the enhanced note.
  A save of the typed notes never changes a `generated` revision, and the reverse.
- Times in `*_s` columns are seconds since the session origin. Times in `*_ms` columns are Unix ms.
- An evidence link points at a segment of one specific revision. It never points at free text.

## Encryption at rest

The content of a meeting is encrypted on disk: the database (titles, transcript, notes) and the audio files.
This protects a copy of the files that someone gets without the user's login: a synced folder, another
account on the Mac, a disk image, a backup made after the conversion. It does not protect against a program
that runs as the user.

| What | How | Key |
|---|---|---|
| `bircher.db` and its WAL | SQLCipher 4 (AES-256-CBC with HMAC-SHA512 per page), built into the core with Apple CommonCrypto | The database key |
| `<track>.pcm.enc` | AES-256-GCM in chunks (`capture-protocol.md`, "Sealed audio") | The meeting's audio key |

This stays plain: `capture.json` (start time, tracks, model name), the meeting folder names (a ULID holds
the creation time), the file sizes (they show the duration), and the log file. The core never logs a
sidecar line, because a line can hold transcript words. `BIRCHER_DEBUG_TOKENS=1` is the exception: it writes
ASR tokens to the log, for debugging only.

Keys:

- The database key is 32 random bytes. It is the generic password with service `app.bircher.notes` and
  account `database-key` in the login Keychain. A build that is not the release app is "Bircher Dev"
  (`src-tauri/src/identity.rs`): its service is `app.bircher.notes.dev` and its data folder is
  `~/Library/Application Support/Bircher Dev`, so it cannot read the key or the meetings of the release app.
  The release app is a release build with the identifier `app.bircher.notes`. A debug build, and a build
  with `src-tauri/tauri.dev.conf.json`, is Bircher Dev. The core gives it to SQLCipher as a raw key, so opening the
  database needs no key derivation.
- Each meeting gets its own audio key, 32 random bytes, when its capture starts. The core stores it in
  `meetings.audio_key`, inside the encrypted database, before the sidecar starts. The core sends it to the
  sidecar on stdin. It never puts a key in arguments or in the environment, because other processes can
  read those. So the sidecar never sees the database key.
- A key is never written to a log, an event or the UI. The key type in the core has no serialization.

Rules:

- The core creates a database key only when the key store has no key and no encrypted database exists. It
  adds the key and never overwrites one: if another process added a key first, the core uses that key. Only
  "item not found" means that there is no key. A locked Keychain or a denied prompt is an error.
- If the database is encrypted and the Keychain has no key, or the key does not open the database, the core
  stops with an error. It never replaces the key or the database.
- There is no second copy of the database key. If the login Keychain is reset or lost, the meetings cannot
  be opened. A restored backup of the data folder needs the Keychain item too.
- One process owns a data folder. The core holds a lock on `<data_dir>/bircher.lock` while it runs, and a
  second start with the same folder stops with an error.
- A plain database from before encryption is converted when the core opens it. The core takes an exclusive
  lock on the plain file, copies it into an encrypted file with `sqlcipher_export`, and checks the copy: it
  opens with the key, it has the same schema version, and every table has the same row count. Then the core
  syncs the copy, renames it over the plain file and syncs the folder. A failure before the rename leaves
  the plain database with all its rows, and the next start converts it again.
- The conversion does not wipe the old plain blocks, and it cannot reach copies made before it: a Time
  Machine backup or an APFS snapshot from before the conversion still holds the plain database.
- A meeting with no audio key was recorded before encryption. Its `<track>.pcm` files are plain, and a
  rebuild reads them as before.
- Debug builds only: `BIRCHER_KEY_FILE=<path>` keeps the database key in that file (mode 0600) instead of the
  Keychain. An unsigned development build gets a new code identity with every rebuild, and the Keychain then
  asks for the login password again. The core accepts the variable only together with `BIRCHER_DATA_DIR`, so
  a development build cannot convert the real data folder with a key that only a file holds. Release builds
  ignore the variable.

## Recording modes and audio retention

Audio is temporary. It exists so that a crash loses nothing and so that a rebuild can make a better
transcript. The user chooses, per recording, how much audio the Mac keeps.

| Mode | What reaches the disk | What the user gives up |
|---|---|---|
| `recoverable` (default) | Sealed track files, until the retention policy deletes them | Nothing |
| `memory_only` | No audio at all. The sidecar transcribes from memory | Rebuild. After a crash, only the words committed before it remain |

The retention policy is one setting, `audio_retention`: a number of days after the meeting ended (default 7),
or `forever`. For a meeting from an audio file, the days count from the import (see "Import of audio files"). The setting `recording_mode` is the mode a new recording starts with.

A meeting's audio is always in exactly one of these states. The core derives the state on every read and
sends it to the UI as `meeting.audio`:

| `audio.state` | When | Fields |
|---|---|---|
| `none` | A draft: nothing recorded yet | |
| `kept` | A `recoverable` meeting whose audio is not deleted | `deleteAfterMs`: the end time plus the retention days, or null while the meeting records and when retention is `forever` |
| `deleted` | The policy or the user deleted the audio | `atMs` |
| `not_kept` | A `memory_only` meeting | |

Rules:

- Only a meeting with `kept` audio that is not recording can be rebuilt. `rebuild_transcript` in any other
  case is an error that names the reason.
- The sweep deletes the audio of every meeting whose `deleteAfterMs` has passed. It runs when the core
  opens, when a capture ends, when the settings change, and once an hour. It never touches a meeting that is
  recording. A shorter retention applies to old meetings too.
- `delete_audio` on a meeting whose audio is not `kept` does nothing.
- Deleting audio is one operation for the sweep and for `delete_audio`: remove the track files and
  `capture.json`, remove the meeting folder if it is empty, then set `audio_deleted_at_ms` and clear
  `audio_key` in one statement, then checkpoint the WAL. A crash between the two steps leaves files gone and a meeting that still says
  `kept`. The next sweep or rebuild finds no files, and the sweep marks it deleted. So the operation can run
  again at any point.
- The database runs with `secure_delete`, so a cleared audio key is overwritten in its page, and the
  checkpoint removes it from the WAL. Backups made before the deletion still hold the audio and its
  key.
- A plain `<track>.pcm` file from before encryption is audio like any other: the same policy deletes it.

## Capture scope

The system track holds the meeting audio that the Mac plays. By default it holds every app. The user can
limit it to the meeting apps, so that music, videos and notification sounds stay out of the recording.

- `CaptureScope` is `{ "kind": "all" }` or `{ "kind": "apps", "apps": [{ "bundleId", "name" }] }`. The
  setting `capture_scope` (default `all`) applies to every new recording. `name` is the display name the
  user saw when they picked the app, so the UI can show it while the app does not run.
- When a capture starts, the core copies the setting to `meetings.capture_scope` and passes the bundle IDs
  to the sidecar as `--system-apps`. The scope stays fixed until the capture ends. A meeting recorded before
  this unit has a null scope, which the UI shows as "all apps".
- `set_settings` refuses an `apps` scope with no app, with more than 32 apps, or with a bundle ID that the
  protocol does not allow (docs/capture-protocol.md, "Capture scope"). It drops `app.bircher.notes` and `app.bircher.notes.dev` from the
  list, because the sidecar never taps Bircher. A command-line argument then never carries a value that the
  user did not pick from the list.
- `list_apps` runs `bircher-capture apps` and returns its list, so the UI can offer the running apps.
- While a meeting records, the core keeps the sidecar's latest `scope` event in memory, like the pause state,
  and sends it as `capture:scope`. `MeetingDetail.capturing` has it too (`{ all, apps }`), so a reload shows
  it. It is null when the meeting does not record, and before the sidecar sends its first `scope`. Then the UI
  shows the meeting's stored scope.
- The sidecar follows the processes of the selected apps, so an app that starts after the recording, or a
  browser helper that starts when a tab plays sound, is captured without a gap.

## Pause and private spans

While a meeting records, the user can pause it or mark a span as private. Both stop all audio from reaching
the disk and the transcript until the user resumes. The reason is the only difference: `paused` is a hold,
`private` is off the record. Later stages can treat a private span as a place where something was said that
must not be summarized.

- The sidecar is the source of truth. The core sends the command and changes its state only when the sidecar
  emits `pause` or `resume`. The pause state lives in memory with the running capture. It is not stored,
  because a capture that ends also ends its span.
- `pause` is `{ reason, sinceS }` or null. The core adds it to `capture:state`, to each `MeetingSummary` and
  to `MeetingDetail`, so every view can show the state at any time and after a reload.
- A span becomes one `capture_gaps` row for each track with the reason `paused` or `private`, when the span
  ends. The mic row ends 0.5 s after the system row (the guard in docs/capture-protocol.md). The transcript
  shows the span as one row that ends at the resume.
- If the sidecar dies during a span, it sends no gaps. The core then stores the gaps itself when the capture
  ends, from the span's start to the latest session time the sidecar reported.
- A span shorter than the segmenter's 1.0 s pause can sit inside one segment, so its row sorts after the
  words that came before and after it. No word from inside the span shows.
- The meeting clock keeps running during a span, so times after it still match the audio files.

## Device changes and sleep

A device change or a sleep stops the audio for a moment. The meeting shows each one where it happened, and
the notes still link to the right passages after a sleep.

- The sidecar restarts a source after a device change, and the restart is a `device_change` gap. A source
  that stops is restarted by a 2 s watchdog. A source that cannot restart sends the warning `mic_lost` or
  `system_lost`, which the UI shows as a banner. The rules are in docs/capture-protocol.md, "Device changes
  and sleep".
- Session time does not advance while the Mac sleeps. Each `sleep` event becomes one `capture_sleeps` row
  and is sent as `capture:sleep`. `MeetingDetail.sleeps` lists them in time order, so a reload shows them.
  The transcript shows each sleep as a row at `at_s`, for example "Mac asleep for 1:35".
- A note block's `typed_at_ms` is wall-clock time, and a sleep moves the wall clock ahead of session time.
  So the core converts it with the meeting's sleeps: `typed_at_s = (typed_at_ms - started_at_ms) / 1000 - S`,
  where `S` is the sum of `slept_s` of the sleeps that ended at or before `typed_at_ms`. A sleep ends at the
  wall-clock time `started_at_ms + 1000 * (at_s + slept_s + the slept_s of the sleeps before it)`. A time
  inside a sleep converts to that sleep's `at_s`. Without sleeps, the conversion is the same as before. The
  core converts the stamps on each save. A relink at the stop or after a rebuild uses the stored `typed_at_s`.
- A sleep of more than 300 s ends the recording at the sleep. The sidecar emits `sleep` with `ended: true`
  and then `stopped`, so the meeting stops in the usual way. The transcript row says that the sleep ended
  the recording.
- While it records, the sidecar keeps the Mac from idle sleep. A closed lid still sleeps it.

## Transcript segmentation

The core receives committed words per track. A pure function groups them into segments. A segment closes
when one of these is true:

- The pause before the next word is 1.0 s or more.
- The last word ends with `.`, `?` or `!`, and the pause before the next word is 0.4 s or more.
- The segment is 30 s long.
- The next word has a known speaker, and that speaker is not the speaker of the segment (see "Speakers").

Parakeet can stretch the last word before a silence over that silence, mostly on a quiet track. So a word's
speech ends at its end time or 1.0 s after its start, whichever is earlier. Pauses, segment ends and the
30 s limit use that time. Real words in our recordings last at most 0.88 s.

The open segment of each track is stored with `closed = 0` and is updated in place as words arrive. When the
sidecar stops, all open segments close.

## Echo

On laptop speakers the meeting audio also reaches the microphone. Two layers handle it.

The sidecar removes it before ASR, in three stages (`EchoPass`). Each stage gets each mic sample together
with the system sample 350 ms later in the file as its reference, because LocalVQE removes only echo that
arrives after its reference and the two track files can each be 150 ms off the clock.

1. `LinearEchoCanceller` fits a 64 ms filter from the system audio to the mic audio by least squares, every
   second on the last 16 s, and subtracts the filtered system audio. On MacBook Air speakers this takes 11
   to 14 dB off the echo. It changes nothing while the system track is silent.
2. LocalVQE removes the rest. Alone, it left speech that Parakeet read: 103 words in a 78 s recording of a
   spoken clip. After stage 1 it left none.
3. `ResidualGate` silences the frames where stages 1 and 2 took more than 20 dB off the raw mic. Parakeet
   read about one false phrase in 2.5 minutes in what the stages left of pure echo, 25 dB or more below the
   raw mic. A voice over the echo passes the gate, also 24 dB below the echo.

`mic.pcm` keeps the raw audio, and a rebuild cleans it again from the two files. So the clean mic audio is a
function of the two files, and an echo cancellation mistake never destroys audio.

The core flags what is left. `src-tauri/src/echo.rs` derives, on every read, a map from each mic segment to
the system segment it repeats: at least 60% of its words (two or more) were also said on the system track
within 1.0 s. The map is never stored, so a system segment that arrives late still marks an earlier mic
segment. Echo segments stay in the transcript, dimmed, and evidence linking ignores them.

## Speakers

The mic track is one speaker, the user. The system track can hold several people. The sidecar runs the
streaming Sortformer model on the system track and reports, for each 2 s window, which of four speaker slots
spoke and when (`speakers` events).

The core gives each committed word of the system track a speaker:

- A word waits in the core until the `speakers` window that covers it arrives. At real-time speed the wait
  is 0.9 s (median, measured). After 5 s without that window, after the warning `speakers_unavailable`, and
  at the end of the capture, the word goes on with no speaker. While a word waits, the UI shows it with the
  provisional words.
- The speaker of a word is the slot with the most speech in the time of the word, moved 0.25 s later.
  Parakeet's word times run that much ahead of the speaker model's frames. With the move, 1 of 287 words of
  the first test meeting below got the wrong speaker, and 0 of 287 words of the second.
- A segment has one speaker. A word of another known speaker closes the open segment, with no pause needed.
  A word with no speaker stays in the open segment.

The UI labels the slots "Speaker A", "Speaker B" and so on. The user selects a label and types a name, and
the `participants` table keeps it. The suggestions are the names from the user's other meetings. A rebuild
runs the speaker model again (`transcribe --speakers on`), so a voice can get another slot. Each name moves
to the new slot that speaks for the longest time where the old slot spoke.

`real_sidecar` records the first test meeting below through the real sidecar and the core: 25 live segments
and 24 rebuilt segments, each with the slot of its voice.

The model choice comes from a measurement, not from the first plan. The plan named LS-EEND. On three test
meetings of 100 s to 110 s, each with three Kokoro voices and known turns (`scripts/make-speaker-audio.py`),
the diarization error rate with a collar of 0.25 s was:

| Voices | LS-EEND (DIHARD III) | Sortformer v2.1, 2 s chunk | Offline Pyannote Community-1 |
|---|---|---|---|
| One woman, two men (`af_heart`, `bm_george`, `am_michael`) | 33.1% | 3.3% | 31.5% |
| Three men (`am_adam`, `am_michael`, `am_eric`) | 30.9% | 2.1% | 15.6% |
| Three women (`af_heart`, `af_bella`, `bf_emma`) | 32.6% | 36.7% | 63.9% |

LS-EEND gave two of the three voices one slot in each meeting, with each of its four variants. Sortformer
kept three slots in the first two meetings: its error there is speech that it marks in short pauses. In the
third meeting it gave `af_heart` and `af_bella` one slot. `scripts/verify-sidecar.py` holds the first
meeting to a limit of 10%.

The last column is the offline pipeline of FluidAudio with its default settings: segmentation, a voice
embedding for each stretch of speech, then clustering over the whole file. The plan was to run it at
rebuild as the more accurate final pass. On these meetings it is less accurate than the streaming model: it
found two voices in the first meeting and one voice in the third. A segmentation step of 0.1 with a cluster
threshold of 0.3 gave 20.3%, 14.1% and 64.0%, the best of the eight settings tried. So a rebuild runs the
same streaming model as a recording, and no part of the app runs the offline pipeline.
`bircher-capture speakers --pipeline offline` runs it for this comparison.

Limits:

- The test voices are synthetic and clean. No real meeting with known turns is measured yet.
- Two voices that sound alike can share a slot, as in the third meeting. The offline pipeline compares
  voice embeddings and was the planned answer, but it merged more voices than the streaming model. The
  user can correct a transcript only by a rename, which cannot split a slot.
- The comparison used synthetic voices only. Their embeddings can be closer to each other than the
  embeddings of real voices, so a real meeting with known turns can give another order.
- Four slots. A fifth voice shares the slot of another voice.
- When two sources play at the same time, one word can go to another slot, and the transcript then has
  segments of one word. One live check showed this: a broadcast played on the Mac together with the test
  meeting. The core does not smooth such short changes.
- A slot number means nothing outside its recording. A new sidecar process, for example after a crash,
  starts its slots again.
- The model weights have the NVIDIA Open Model License.

## Jobs

Work on a meeting after its recording runs as a job (`jobs.rs`). One worker thread runs the jobs one at a
time, oldest first. The job kinds are `enhance` (the enhanced notes of stage 4) and `embed` (the vectors for
the search by meaning, see "Search").

- A job makes each model call as a named step. The core stores the output of a step as an inference run,
  with what produced it: the model, its revision, its quantisation, the prompt version and the SHA-256 of
  the input.
- A step that has a run with the same input and the same provenance does not call the model again. Its
  stored output comes back. A step with another input calls the model, and the new run replaces the old
  one. So a step never has two runs.
- At launch, a job in `running` is a job that the last run of the app did not finish. It goes back to
  `queued` once and continues after its finished steps. A job that was in `running` at two launches goes to
  `failed`: its work can be the reason that the app stops.
- A fault in a job (an error or a panic) ends that job as `failed` with the reason. The worker goes on with
  the next job.
- What a job writes outside its steps must replace what an earlier attempt wrote.
- A job reports how far it is: `done` of its `of` parts, where a part is one model call. The core stores the
  two numbers and sends `job:state`. A new attempt starts with no progress, and its finished steps count
  again at once.
- `delete_meeting` deletes the jobs of the meeting and their runs. A job of that meeting that runs at that
  moment goes on until its current model call ends. Then its progress report fails, because its job row is
  gone, the job makes no more model calls, and the worker goes on with the next job. A job id is never used twice: with a reused id, that late write
  would go into the job of another meeting.
- When the owner of the worker ends (`Jobs` drops), it waits for a worker thread that has no job, so that the
  thread does not close the database later. SQLCipher frees its state when the process ends. A thread that
  closed the database at that moment was a memory fault at the end of `tests/jobs.rs` in 34 of 150 runs, and
  in 0 of 150 with the wait. The app does not drop `Jobs` when the user quits it, so a quit during a database
  write of a job can still have this fault. That case is not measured and not fixed: the database is
  transactional, so a fault at that moment loses no stored data.

## Scheduler

Speech comes first (`scheduler.rs`). While a recording runs, the capture sidecar holds the speech models. In
that time the worker starts no job and no language model server runs. The same rule applies while
`rebuild_transcript` runs the sidecar.

- A job that the user asks for during a recording stays `queued`. The worker starts it when the recording
  has ended. The Enhanced tab then says that the note waits for the end of the recording.
- The worker makes the check "no recording runs" and takes the next job from the queue as one step. A
  recording that starts in that moment waits for the step to end. Before, a recording could start between the
  check and the job: the job then showed `running` for a moment and went back to `queued` with no model call.
- A recording that starts while a job runs ends the model server of that job at once. The request that ran
  fails, the job goes back to `queued`, and this attempt does not count (`attempts` goes down by one). After the recording the job runs
  again: the parts that have an answer keep it, and the model reads only the other parts.
- The server of the search model stays in memory between its calls, and so does the server of the notes
  model after a question of the chat (`Scheduler::keep`, `warm.rs`). A recording that starts ends them at
  once, and no new one starts while the recording runs (see "Search" and "Meeting chat").
- The capture sidecar ends before the core stores the end of a recording, so the speech models are out of
  memory before the language model loads.
- When a recording ends in the state `stopped`, the core puts the `enhance` job of that meeting in the queue.
  It does this only when the setting `autoEnhance` is on (the default), the notes model is on this Mac, and
  the meeting has a transcript or typed notes. A recording that ended `interrupted` starts no job.
- The window stores the typed notes before it sends `stop_capture`, so the automatic note reads the last
  typed line.
- One gap: a recording can start in the 2 to 20 s in which a model server loads. That server ends when its
  load is complete, before its first request.

The checks. `tests/enhance.rs` uses the stand-in for the capture and for the model server: a meeting gets
its note when its recording ends, no note starts with the setting off or with no model, and a note that the
user asks for during another recording waits for its end. `tests/long_meeting.rs` starts a recording in the
middle of a job of 3 parts: the server is gone, the job is `queued` with 0 attempts, no request comes during
the recording, and after it the job asks only for the parts that have no answer.

With the real model (`a_recording_ends_the_real_model_server_and_its_memory_in_seconds`, ignored by
default, MacBook Air M4 with 32 GB, 24 December 2026): the model worked on part 1 of a meeting of 3 parts
and its server held 7.77 GiB. The server was gone 639 ms after the start of the recording, and the job was
`queued` at that time. No server ran in the 10 s of the recording. Part 1 had its answer 237 s after the end
of the recording.

In the app window (debug build, the stand-in for the capture, the real model): the note of a meeting was
complete 45 s after "Stop", with no click. A note that the user asked for while another meeting recorded
showed "The note waits for the end of the recording", and no server ran. After the stop of that recording
the two notes were written, one after the other, and no server stayed.

Memory, heat and battery. The long check (`a_two_hour_meeting_gets_its_note_within_the_memory_budget`) now
reads the heat state of macOS (`NSProcessInfo.thermalState`) and the battery charge each 30 s. The run with
these readings used a meeting of 30 minutes, not of two hours, because the Mac was on battery power with a
charge of 43 %:

| Measure | Value |
|---|---|
| Transcript | 374 lines, 3,942 words, 4 parts |
| Time | 941 s (16 minutes); 215 to 250 s for each part |
| Answer of each part | 4,616 to 5,791 characters; 21.2 to 23.2 characters a second |
| Memory of the model server | 8.40 to 8.61 GiB in each part; the budget is 9 GiB |
| Heat state | `fair` in each part. macOS makes the processor slower from `serious` |
| Battery | 43 % to 32 % in 16 minutes: 0.7 % for each minute of model work |

What these numbers say. The writing speed did not go down in 16 minutes, and the heat state did not reach
`serious`. The two-hour run of unit 4.6 had no trend in the time of its 15 parts (254 to 372 s), but that run
did not read the heat state or the answer sizes. At 0.7 % a minute, the note of a two-hour meeting with a
fact in each third line (74 minutes) uses about half of a full battery; that is a calculation, not a
measurement. So the automatic note is a setting that the user can switch off.

Not measured: a two-hour run with the heat and battery readings, the memory of the speech models during a
real recording, and a Mac with 16 GB.

## Language model

The enhanced notes of stage 4 come from a language model that runs on the Mac. `models.rs` in the core
knows which model that is and brings its file to the disk. No recording needs it.

The model is Gemma 4 12B, instruction-tuned, at 4 bits (`gemma-4-12B-it-Q4_K_M.gguf`, 7.66 GB, Apache
License 2.0), from the repository `bartowski/gemma-4-12B-it-GGUF` on Hugging Face. The code pins one commit
of the repository, the size of the file and its SHA-256.

- Folder: `~/Library/Application Support/Bircher/Models/gemma-4-12b-it/<commit>/`. `BIRCHER_MODELS_DIR` names
  another models folder. The folder does not follow `BIRCHER_DATA_DIR`, so a run with a test data folder
  uses the model that is on the Mac.
- Download: the core runs `/usr/bin/curl` with `--continue-at -` and writes `<file>.part`. A dropped
  connection, a stop by the user and a new start of the app all continue after the bytes on disk. The
  download gives up after four attempts in a row that add no byte. An `https` address allows only `https`
  redirects.
- Check: when all bytes are there, the core computes the SHA-256 of the `.part` file. Only a file with the
  pinned value gets its final name. Another file is deleted, and the state is `failed`. So a file with its
  final name and the pinned size is a file that passed the check. The core does not compute the SHA-256
  again at each start: that takes about 15 s for this file.
- Rollback: the pinned revisions are a list, newest first. A download fetches the first one. An older
  revision that is whole on disk stays the one in use until the newest one has passed its check. Then the
  core deletes the older folders. Today the list has one revision.
- Hardware: the model needs a Mac with 16 GB of memory or more. On a smaller Mac the core refuses the
  download and the UI gives the reason. The worker process holds 7.5 to 7.9 GB with this model (see "Language
  model worker"). A run on a Mac with 16 GB is not checked.
- Licence notice: the settings panel "Notes model" shows the licence and the source of the file.

States of the newest revision (`state` in `LanguageModelStatus`): `missing`, `partial` (bytes on disk, no
download runs), `downloading`, `verifying`, `ready`, `failed` (with `reason`).

## Language model worker

The model runs in `llama-server` from llama.cpp, a separate process (`llm.rs`). A fault or a memory limit in
the model then ends that process and not the app.

- Program: `scripts/fetch-llama.sh` downloads one release archive of `ggml-org/llama.cpp` (build `b13368`,
  version 1.2.0, MIT licence), checks its SHA-256 and copies `llama-server` and the 10 libraries that it
  loads into `src-tauri/binaries/llama`. `scripts/build-app.sh` copies them to
  `Bircher.app/Contents/Helpers/llama` and signs each file. The licence text is in
  `Contents/Resources/licenses/llama.cpp.txt`.
- Session: `Llm::session(model file)` starts the server and waits until `/health` reports that the model
  is loaded. The server and its memory live as long as the session. A job opens a session for its model
  calls and drops it at its end, so no model stays in memory between jobs.
- Socket: the server listens on a Unix socket in a new directory with mode 0700 below the temporary folder
  of the user. It has no TCP port. The options `--offline`, `--no-webui` and `--no-slots` turn off network
  access, the chat page and the endpoint that shows the text of a request. The server gets no variable of
  the app's environment but `PATH`.
- Request: the core sends one chat request with `/usr/bin/curl --unix-socket`. The text goes to `curl` on
  its standard input, so no transcript text is in the argument list of a process. `curl` runs with an empty
  environment and with `--disable`, so it does not read `~/.curlrc` or a proxy variable: a trace option
  there would write the text of a request to a file. Each request names a
  JSON schema. llama.cpp makes a grammar from the schema, so the answer always parses and has the fields
  of the schema, in the order of the schema. Temperature 0, seed 0, and `enable_thinking: false`: with
  reasoning on, Gemma used a whole answer of 800 tokens on its reasoning and gave no JSON.
- Errors: an answer that reaches `max_tokens`, a refused request (for example a text longer than the
  context) and a server that stops are errors with the reason. The reason of a stopped server includes
  the last lines of its log. The log has no request text.
- End: a shell starts the server and holds a pipe from the app as its standard input. When the pipe
  closes, the shell sends SIGTERM to the server, and SIGKILL after 3 s. The pipe closes when the session
  ends and also when the app stops for any reason, so a fault in the app leaves no process with the model
  in memory.
- Trust: an app with a team signature checks the `llama-server` file against the identifier
  `app.bircher.llama-server` and the team of the running app before each start. `llama-server` has the
  hardened runtime, so macOS loads only libraries that the same team signed. A build with an ad hoc
  signature has neither check.

Measured on a MacBook Air M4 with 32 GB, context 16,384 tokens, all layers on the GPU:

| Value | Result |
|---|---|
| Start of the server until the model is loaded | 2 to 4 s with the file in the cache of macOS, 17 to 20 s without |
| Memory of the server process (`ps` RSS), after the load and after a request of 14,151 tokens | 7.5 to 7.9 GB |
| Reading a transcript | 91 to 107 tokens per second |
| Writing an answer | 11 to 12 tokens per second |
| A question about a transcript of 14,151 tokens (421 lines), answer of 42 tokens | 159 s (209 s while an app build ran) |
| The same server with no GPU layers (`-ngl 0`) | 25 tokens per second to read, 6.5 to write, 10.8 GB |

The priority option of the server (`--prio -1`) did not change the speed. During a recording no server runs
("Scheduler"), so the recording does not depend on this option.

One result changes the design of the fact extraction. For the transcript of 421 lines the model gave the
correct answer and cited line 21 for line 421, in 2 runs of 2. So the core must check each citation against the text of
the cited line, and must not trust a line number alone.

## Facts

`facts.rs` gets the facts of a meeting from the language model: decisions, proposals, actions, blockers,
dates and open questions. An action can have an owner and a due day. The other kinds have none.

- The model reads numbered lines: the transcript in time order, with the name of each speaker (`You` for the
  microphone), then the blocks of the typed notes. An echo segment is not a line.
- A long meeting goes to the model in windows of at most 120 transcript lines and 14,000 characters. Two
  windows that follow each other share 20 lines. The lines of each window have the numbers 1, 2, 3, and so on.
  Each window is one model call and one step of the job.
- The schema puts the evidence before the fact: 1 to 3 pairs of a line number and a quote from that line,
  then the kind, the text, the owner and the due day. So the model finds the words first.
- The code checks each quote. A quote counts when it has 3 words or more and the cited line holds its words
  (case, punctuation and apostrophes do not count). A quote that is in exactly one other line of the request
  moves the citation to that line. A fact with no quote that counts is removed. So each fact that the core
  keeps has a source that holds words of the fact.
- The code checks each decision. For "Agreed. Priya suggested we move the beta", the model reported the move
  as a decision: the agreement is about the line before. So a decision becomes a proposal when each of its
  quotes is in a sentence with a word of suggestion ("suggested", "proposed", "recommended") and no agreement
  comes after: not in that sentence, not later in the line, and not at the start of one of the next two
  lines. The check knows English words only, and it can only move a fact to the weaker kind.
- A fact of a later window is a copy when an earlier window gave a fact of the same kind for one of the same
  lines. This removes the copies from the lines that two windows share. Two facts of one window are never
  copies of each other.
- A missing owner or due day stays empty. The prompt asks for the words of the transcript, not for a
  calendar date.

`src-tauri/tests/real_facts.rs` (ignored by default) runs the real model on the labelled meetings in
`fixtures/facts/` and counts the result against the labels. `fixtures/facts/README.md` gives the format.

Result on 24 December 2026 (MacBook Air M4, 32 GB, Gemma 4 12B at 4 bits, prompt `facts-2`), one run in two
parts:

| Meeting | Lines | Model calls | Time | Labels | Found | Missed | Wrong |
|---|---|---|---|---|---|---|---|
| `budget` | 23 | 1 | 125 s | 8 | 7 | 1 | 0 |
| `customer-call` | 22 | 1 | 125 s | 7 | 6 | 1 | 0 |
| `hiring` | 20 | 1 | 56 s | 5 | 5 | 0 | 0 |
| `launch-review` | 7 | 1 | 61 s | 5 | 4 | 1 | 0 |
| `one-on-one` (no fact) | 16 | 1 | 9 s | 0 | 0 | 0 | 0 |
| `product-sync` | 20 | 1 | 102 s | 7 | 7 | 0 | 1 |
| `standup` | 23 | 1 | 87 s | 6 | 6 | 0 | 0 |
| `traps` | 32 | 1 | 87 s | 6 | 5 | 1 | 0 |
| `vendor` | 21 | 1 | 85 s | 6 | 5 | 1 | 1 |
| `long-all-hands` | 702 | 7 | 692 s | 26 | 25 | 1 | 0 |
| All | | | 1429 s | 76 | 70 | 6 | 2 |

Precision 0.97 (70 of 72 counted facts), recall 0.92 (70 of 76 labels). Other apps used the Mac during the
run, so the times are upper values: the long meeting took 549 s in an earlier run with nothing else running.

- No fact was without evidence, and no citation moved. No suggestion came back as a decision. No owner was
  invented.
- Missed: the decision with a condition ("renewed only if legal approves") in `budget` and in its copy in the
  long meeting, the decision that "Agreed." gives to the line before it in `launch-review`, one action in
  `customer-call`, and one open question each in `traps` and `vendor`.
- Wrong: in `vendor` one line gave an action and also a date fact for the same task. In `product-sync` a
  blocker came back that the next line removes with a decision.
- Due days: 3 faults. In `vendor` the action took "this week" and not "next Tuesday". In `budget` and in its
  copy in the long meeting, "before the board meeting" gave no due day.
- The traps did what they must: a joke, a hypothetical, a corrected date, a decision that the meeting took
  back, a task that a person refused and a question that got its answer gave no wrong fact.

How the check found the decision fault. The first run (prompt `facts-1`, 9 meetings) gave precision 0.99 and
recall 0.94, and no suggestion as a decision. Then the real app showed "Agreed. Priya suggested we move the
beta" as a decision. That meeting is now `launch-review`. Three repairs were measured on it and on the other
meetings:

- Two more prompt rules: the decision fault stayed.
- One request line for each sentence: `launch-review` passed, but the long meeting needed 14 model calls and
  1105 s, and 4 other meetings got new faults, for example a date as a decision and an action as a proposal.
- The check in code on the words of a decision: this is the table above. It can only make a fact weaker, and
  it costs no model call.

Limits of this check. `long-all-hands` repeats four of the short meetings, so 48 of the 76 labels are
independent. The meetings are written text with clean sentences, not the output of the speech model. The
differences between the prompts are 1 or 2 facts, which this set cannot tell from chance: the next labelled
meetings must come from real recordings. One run also showed two wrong labels (a due day that the line does
state, and a typed note that makes a question a task); `fixtures/facts/README.md` has the label rules.

### Long meetings

The length of a meeting changes the number of model calls, not the size of one call. Each window is one
part of the job. The job reports "part 3 of 15" after each call (`Job.progress`), and a second attempt reads
the stored answers of the parts that are done.

`src-tauri/tests/long_meeting.rs` has the checks. With the stand-in for the model server, a meeting of 300
lines gives 3 parts, a report after each part, and a note that cites lines of each part; a meeting that the
user deletes in the middle of the job gets no more model calls. The ignored test
`a_two_hour_meeting_gets_its_note_within_the_memory_budget` gives two hours of speech to the real model. The
meeting repeats the nine short labelled meetings at 150 words a minute. Result on a MacBook Air M4 with 32 GB
(24 December 2026):

| Measure | Value |
|---|---|
| Transcript | 1,500 lines, 15,757 words |
| Parts (model calls) | 15 |
| Time | 4,427 s (74 minutes); 254 to 372 s for each part |
| Memory of the model server | 8.04 to 8.44 GiB in each part; the budget of the test is 9 GiB |
| Part 2 against part 15 | 8.24 GiB, then 8.19 GiB: the memory does not grow with the meeting |
| Note | 272 blocks, 266 sources on 265 different segments |
| Cited segments in each quarter of the meeting | 65, 64, 61, 75 |

What limits the time. The model reads about 100 tokens a second and writes about 11. The short labelled
meetings have a fact in each 3 to 4 lines, so each part of this meeting has an answer of about 2,900 tokens
(a calculation from 24 answer tokens for each line in the fact check, not a count from this run). That is
about 260 s of writing for each part. `long-all-hands` has 26 facts in 702 lines and needs 99 s for each
part. So two hours of a meeting like `long-all-hands` need about 25 minutes (a calculation, not a
measurement), and 74 minutes is the value for a meeting where each third line is a fact.

The answer limit. This run had a limit of 3,000 tokens for one answer, and an answer above the limit fails
the job. By the calculation above, the parts of this meeting were near that limit, so the limit is now
6,000 tokens. The test now prints the size of each answer: in a later run of 30 minutes of the same meeting
the answers had 4,616 to 5,791 characters ("Scheduler").

Not in this unit. The roadmap named sections by topic. The windows have a fixed size and an overlap, because
no measurement showed a fault that topic sections repair, and a window of 120 lines keeps the line numbers
of the citations correct ("Language model worker"). No check used a real recording of two hours, and no
check measured heat or battery: that is unit 4.7.

## Enhanced note

The `enhance` job (`enhance.rs`) reads the meeting, gets its facts, and writes a note revision of kind
`generated`:

- The note is a Tiptap document with one heading for each kind that has facts, in the order of the template
  of the meeting (see "Note templates"). For the template "Meeting" that is: Decisions, Action items, Open
  questions, Blockers, "Suggested, not agreed", Dates. Each fact is one list item. An action ends with its
  owner and due day in brackets, or with "(no owner)". A meeting with no fact gets one line that says so.
- Each list item is a note block. Its sources are the sources of its fact: `evidence_links` rows of kind
  `cited` for transcript segments, and `note_citations` rows for blocks of the typed notes.
- A source keeps its row after a rebuild of the transcript, because old revisions and their segments stay in
  the database. `get_meeting` returns each source with its text and its time. The UI shows the segment of
  the latest revision that shares the most time with it on the same track.
- The job writes the revision with its job id. A second attempt of the same job replaces that revision. A
  new job writes a new revision, and the older one stays.
- The job starts `llama-server` only for a step that has no stored run, and stops it when the job ends.
- `enhance_notes` refuses a meeting that records and a meeting with no transcript and no typed notes. A
  missing model fails the job with the reason.
- The user can change the text and the sources. `save_enhanced_notes` names the revision that the edit
  started from, and replaces its document, blocks and sources in one transaction. A source must be a segment
  of this meeting, or a typed note that the revision cites already.

In the UI the notes column has two tabs: "Your notes" and "Enhanced". The plan asked for the generated note
"beside the original". With the transcript there is no room for three columns, so the two notes share one
column. A chip beside a line gives the time of its first source. A click on the chip shows the sources in
the transcript. While a line is active, a list under the note gives its sources, and each transcript line
has a button that makes it a source or removes it.

## Note templates

A template says what the model looks for in a meeting and which sections the note has (`templates.rs`). Each
meeting has one template, in `meetings.template`. A meeting with no stored template has "Meeting".

| Template | Sections, in their order |
|---|---|
| Meeting (`meeting`) | Decisions, Action items, Open questions, Blockers, "Suggested, not agreed", Dates |
| Talk or video (`talk`) | Main points, Predictions, Advice, Open questions |
| Stand-up (`standup`) | Done, Next, Blockers, Decisions, "Suggested, not agreed", Open questions |
| One-to-one (`one_to_one`) | Updates, Feedback, Decisions, "Suggested, not agreed", Action items, Open questions |

- A template is one row of a table: its name, its system prompt, its kinds of fact in the order of the
  sections, the text of a note with no fact, and a prompt version. The windows, the request text, the JSON
  schema and the evidence check of "Facts" are the same for each template. The schema of a template permits
  only its kinds.
- The template "Meeting" has the prompt and the prompt version of the labelled meetings (`facts-2`), so the
  measurements of "Facts" stay valid for it. The model of "Stand-up" and "One-to-one" cannot give a
  proposal. Their section "Suggested, not agreed" holds the decisions that the code made proposals, because
  the cited line only suggests them (see "Facts"). The prompt version of another template has the name of the
  template, for example `facts-2+talk-1`. A stored answer of one template is not used for another.
- A unit test checks that the prompt of each template defines each kind of its sections and no other kind.
- The user chooses the template in the "Enhanced" tab. `set_meeting_template` stores the choice. The note
  that exists does not change: the next `enhance` job uses the template. The job reads the template when it
  starts, and stores it with the note revision (`note_revisions.template`). When the note on screen has
  another template than the meeting, the tab says that "Write again" gives a note with the chosen template.
- The user cannot write a template of their own yet.

Each new prompt ran with the real model on 25 December 2026. These are readings of single notes, not
measurements against labels:

| Template | Meeting | Result |
|---|---|---|
| Talk or video | A recording of 1:37 of a podcast, made with the installed app (5 lines) | 5 facts in "Main points" and "Predictions", each one in its line. The code removed 1 fact: the model wrote the correct spelling of a name in its quote, and the transcript has another spelling |
| Talk or video | `fixtures/templates/talk.txt`, a synthetic talk (13 lines) | 9 facts in the four sections, none about the joke at the start. One fact says "less than four percent" where the speaker said "about four percent" |
| Stand-up | `fixtures/facts/standup.txt` (23 lines) | 9 facts in the five sections, each one correct. The days on which a person is away are not in the note: the template has no kind for them |
| One-to-one | `fixtures/templates/one-to-one.txt`, a synthetic meeting (22 lines) | 8 facts, which are all the facts that the author of the meeting put in. A suggestion that got "I'll think about it" is not a decision. One line says "You's promotion case" |
| One-to-one | `fixtures/facts/one-on-one.txt`, small talk only (16 lines) | No fact, which is correct |

`cargo test --test real_templates -- --ignored --nocapture` with `BIRCHER_TEMPLATE` and
`BIRCHER_TEMPLATE_FILE` prints the note of one template for one file.

## Search

The search finds text in all meetings (`search.rs`). It has two parts. The keyword search finds a text that
holds the words of the query, and it needs no model. The search by meaning also finds a text that says the
same with other words. It needs the search model, which the user downloads in "Search model" (639 MB).

**Index.** The table `search_index` is an FTS5 table in the encrypted database. It has one row for each of
these texts of a meeting:

| Kind | Text |
|---|---|
| `title` | The title of the meeting |
| `segment` | Each segment of the latest transcript revision that has text and is not an echo. The row has the start time and the speaker label |
| `note` | Each block of the latest typed notes |
| `enhanced` | Each block of the latest enhanced note |

The tokenizer is `porter unicode61 remove_diacritics 2`: "deliveries" finds "delivery", and "cafe" finds
"café".

**How the index stays correct.** Database triggers set `meetings.search_stale` to 1 on each write to the
title, a transcript revision, a segment, a speaker name, a note revision or a note block. No code path of the
core has to remember the index. Before a search reads the index, it compares the texts of each stale meeting
with the rows that the index has for it. A text that did not change keeps its row. A text that is gone or
changed loses its row, and a new text gets a new row. Then the flag goes to 0. A meeting from before this
version starts stale, so the first search after an update writes the full index.

**Vectors.** The table `search_texts` has one row for each row of the index, with the same number, and a
`vector` for the search by meaning (unit 5.2 of the roadmap). A vector is the first 256 numbers of the
embedding of the text, with length 1, each as one signed byte (`search::Vector`). A row keeps its vector for as
long as its text does not change. `search::by_meaning` compares the vector of a query with each stored vector
and gives the nearest texts first. `Store::use_vector_model` removes each vector when the model or the form of
the vectors changes.

**Search model.** The model is Qwen3-Embedding 0.6B at 8 bits (`ModelSpec::qwen3_embedding_0_6b`, Apache
License 2.0, one pinned revision with its SHA-256). It has its own `ModelStore`, so the download, the check of
the file and the delete work as for the notes model. The pinned `llama-server` runs it with `--embedding
--pooling last` (`Llm::embedding_session`), on a Unix socket, with no network. `embed.rs` has the two users of
the server:

- `Embedder` starts the server at the first call and keeps it in memory. A text of a meeting goes to the model
  as it is, its first 2,000 characters at most. A query gets the instruction of the model card before it
  ("Given a web search query, retrieve relevant passages that answer the query"). An instruction with the
  word "meeting" found fewer lines.
- The job kind `embed` (`Indexer`) gives each text of one meeting its vector, 32 texts in one request. The
  progress of the job is the number of texts with a vector.

The core puts an `embed` job in the queue for each meeting that has a text with no vector: when the app
starts, when a recording ends, and at each search. A meeting that records gets no job. A meeting whose job
failed gets no new job until the app starts again.

The server leaves the memory in three cases:

- A recording starts (`Scheduler::keep`). Speech comes first. `search_with_meaning` then answers `recording`,
  and an `embed` job waits in the queue.
- The notes model starts, for an enhanced note (`NotesModelTurn`) or for an answer of the chat. The notes
  model needs the memory.
- No call used the server for 60 s.

**Deleted text.** A trigger deletes the rows and the vectors of a deleted meeting. The index has the FTS5 option
`secure-delete`, so a delete removes the words from the index pages. Without the option, FTS5 only marks the
words as deleted, and they stay in the file. `a_deleted_meeting_leaves_no_word_in_the_search_index` shows this
on a plain copy of the schema: the words and the vectors are in the file before the delete and not after it.

**Query.** Each run of letters and digits in the query is one word. The core puts each word in quotation
marks, so no character of the query is FTS5 syntax. The last word also matches as the start of a longer
word, because the user can be in the middle of it. The core asks twice:

1. Texts that hold all the words, best first (`bm25`).
2. If these are fewer than the limit (30), texts that hold some of the words. Each of these hits has
   `matched: "some_words"`, and the window shows them under their own line of text.

With the search model, `search_with_meaning` gives another list (`search::with_meaning`):

1. Texts that hold all the words, best first, as before.
2. The 12 texts whose vectors are nearest to the vector of the query, without the texts of step 1. Each of
   these hits has `matched: "meaning"`, and the window shows them under the line "Related by meaning:".

The texts with some of the words are not in this list. The window asks the two searches for each query. It
shows the keyword hits at once, and replaces them when the list with meaning arrives. The texts with all the
words are the first hits of the two lists, so the top of the list does not move. `unread` in the answer is
the number of texts with no vector yet. The window shows that number.

The model gives a nearest text for each query. For a topic that no meeting has, it also gives 12 texts. No
limit on the nearness separated the two cases in the measurement, so the window calls these hits "related",
not answers.

A hit gives the meeting, the kind, the segment or block, the start time, the speaker and a snippet of at most
24 words. The snippet comes in parts, and a part with `hit` is a word of the query. In the window, a click on
a hit opens the meeting. A segment hit moves the transcript to that line and marks it. A note hit opens the
tab of that note.

**Measure.** `fixtures/search/queries.tsv` has 49 queries with labels for the nine short meetings in
`fixtures/facts/` (184 lines). `the_labelled_queries_find_their_lines` in `tests/search.rs` runs them and
fails when a number changes:

| Kind of query | Queries | First hit, keyword search | In the first five, keyword search | First hit, with the search model | In the first five, with the search model |
|---|---|---|---|---|---|
| `keyword`: words of the line | 20 | 20 | 20 | 20 | 20 |
| `inflected`: another form of a word | 9 | 7 | 9 | 8 | 9 |
| `paraphrase`: the same meaning in other words | 15 | 2 | 4 | 9 | 12 |
| `none`: a topic that no meeting has | 5 | Not applicable | Not applicable | Not applicable | Not applicable |

The columns "with the search model" come from `the_labelled_queries_find_their_lines_with_the_search_model`
(ignored, run by name). It needs the model file and runs the real path: the `embed` jobs, the pinned
`llama-server` and `search::with_meaning`.

What the numbers say:

- The `keyword` row is a check for a regression, not a grade: each of these queries holds words of its line.
- With all the words required and no second step, 3 queries lose their line (1 `keyword`, 2 `inflected`). The
  second step finds them.
- A `paraphrase` query finds its line only when one of its words is also in the line, or has the same stem
  ("prices" and "pricing", "sleep" and "sleeping"). 11 of 15 do not have their line in the first five hits.
  This is the limit of a keyword search, and it is the measure for the vector search.
- No `none` query shows a text with all its words. 2 of the 5 show texts with some of the words, under their
  own line of text.
- With the search model, 3 `paraphrase` queries do not have their line in the first five hits ("team
  retreat", "outage after the deploy", "who is on holiday"). Their lines are at the places 10, 10 and 12 of
  the hits by meaning. This is why the list has 12 of them. The number 12 comes from these 24 queries, so it is
  a start value.
- With the search model, each `none` query shows 12 related texts that are not about its topic.
- A prototype in Python gave the same place for the line of each query. It also measured the other choices.
  Full vectors (1,024 numbers of 4 bytes) find one more line in the first five (42 of 44, not 41) and need 16
  times the space. Vectors of 128 bytes find 39. One list that mixes the two rankings (reciprocal rank fusion)
  finds 38. The line before a text, given to the model with it, found no more lines.
- The roadmap also names a reranker. It is not in this unit: no measurement shows that it is necessary. The
  questions of the meeting chat gave no reason for it either (see "Meeting chat").
- The labels are mine and the meetings are synthetic. No real meeting is in the measure.

**Time.** `the_time_of_a_search_over_many_meetings` (ignored, run by name) measured a debug build with 100
meetings of 300 lines each in an encrypted file: 0.38 s for the first search, which writes the index of all
meetings, then 1 to 34 ms for a search, and 9 ms for a search after one meeting changed. The search by meaning
over 30,101 vectors took 115 ms. A release build was not measured.

The search model on this Mac (M4, 32 GB), with the pinned `llama-server`: the server is ready 2 s after its
start. The vector of a query takes 34 to 36 ms. The 195 texts of the nine fixture meetings took 5.0 to 5.2 s
with the start of the server (19 ms for each line in a request of 32). The server held 0.92 GiB after a meeting
of 8 texts and 1.12 to 1.18 GiB in the prototype with requests of 32 lines. Not measured: a Mac with 16 GB, a
long real meeting, the heat and the battery.

## Meeting chat

The user asks a question about one meeting or about all meetings (the Ask tab, `Meetings::ask`, `chat.rs`).
The notes model answers from lines that the search finds. Each statement of the answer cites the lines that
support it. The core stores no question and no answer. Each question stands alone: the model does not get the
questions before it.

**Lines.** `chat::lines` chooses the lines that the model reads:

- A question about one meeting, when the transcript and the typed notes of that meeting have at most 10,000
  characters: the whole meeting.
- In the other cases, `search::for_question` finds texts in this order: at most 6 texts with all the words of
  the question, the 12 nearest texts by meaning, and at most 8 texts with some of the words. Only transcript
  lines and typed notes count. A title and an enhanced note are not evidence. A found transcript line comes
  with the 2 lines before it and the 2 lines after it. The lines stop at 10,000 characters.
- Without the search model, the lines come by their words only. The same applies when the search model has a
  fault. The log then has a warning.

The request has the meetings oldest first. Each meeting starts with its title and its day in words
("Tuesday 3 March 2026"). Each line has a number and the speaker. A line with `…` marks lines that are not in
the request. The typed notes of a meeting come after its transcript lines. The question is the last line of
the request.

**Answer.** The model answers with JSON of a schema: at most 5 statements. Each statement has its evidence
first (1 to 3 line numbers, each with a quote from the line) and then one sentence. When the request has lines
of more than one meeting, the answer also has `meetings_differ`. `chat::read` makes the answer of the core:

- A statement stays only when one of its quotes is in the cited line. A quote has 3 words or more, or it is the
  whole of a shorter line. A quote that is in exactly one other line of the request counts for that line. The
  core removes each other statement and writes only their number to the log.
- A statement does not name its meeting. The window shows the meeting, the day, the speaker and the time of
  each cited line, and a click opens that line. The code makes this link from the cited line. In the
  measurement, the model put the title of one meeting before the words of another.
- The statements of the older meeting come first.
- When the model says that the meetings differ, and the statements cite more than one meeting, the answer has
  `later`: the latest of the cited meetings. The code finds it from the dates. The window then says "These
  meetings do not agree. The later one is …". In the measurement, the sentence of the model about the later
  meeting was wrong or not clear in 3 of 3 answers.
- An answer with no statement becomes `no_answer`, with the number of lines that the model read.

The check shows that the words of a quote are in a line. It does not show that the statement follows from the
line.

**The notes model.** One of these has the turn for a model at a time (`ModelTurn`): the job for an enhanced
note, a question, or an `embed` job. While the job for an enhanced note runs, a question gets the answer
`busy`. A job that starts during a question waits for the answer. A question waits for an `embed` job that
runs, which takes seconds. During a recording, a question gets the answer `recording`, and a recording that
starts ends the model server in the middle of an answer.

After an answer, the server of the notes model stays in memory for 90 s (`warm.rs`, `CHAT_MODEL_IDLE`), so the
next question does not wait for the model to load. The server keeps its last request. When the next request
starts with the same text, the model reads only the new part. The server ends when a recording starts, before
the job for an enhanced note starts, and after 90 s with no question. The chat ends the server of the search
model before the notes model answers, and an `embed` job does not start it again during the answer. In the
first check with the real app such a job did, and the two servers ran together. On a Mac with less than
24 GB, the server of the notes model ends after each answer, because the next question starts the search
model. This limit of 24 GB is not measured on a smaller Mac. One case stays: a search of the user during an
answer starts the search model beside the notes model (about 1 GiB more).

**Measure.** `fixtures/chat/questions.tsv` has 28 questions with labels for 11 synthetic meetings: the nine
short meetings in `fixtures/facts/` and two in `fixtures/chat/meetings/` that decide a launch date and then
move it. `the_labelled_questions_get_their_answers` in `tests/chat.rs` (ignored, run by name) asks the real
models: the search model finds the lines, and the notes model answers. It prints each answer and fails when a
number changes. A label gives the lines that an answer must cite, the words that it must say, the meetings
that it must not cite, and the later meeting.

| Kind of question | Questions | Answer or no answer, as labelled | Labelled line in the request | Cites a labelled line | Says the labelled words | Cites no meeting about another thing | Later meeting as labelled | All checks |
|---|---|---|---|---|---|---|---|---|
| `one`: about one meeting | 9 | 9 | 9 | 9 | 9 | 9 | 9 | 9 |
| `all`: about all meetings, one meeting has the answer | 7 | 7 | 7 | 7 | 7 | 7 | 7 | 7 |
| `apart`: about all meetings, the question names one meeting | 2 | 2 | 2 | 2 | 2 | 2 | 2 | 2 |
| `conflict`: two meetings give different answers | 2 | 2 | 2 | 2 | 2 | 1 | 2 | 1 |
| `none`: no line has the answer | 8 | 7 | Not applicable | Not applicable | Not applicable | 8 | 8 | 7 |

What the numbers say:

- 26 of 28 questions pass all checks. The two that fail have the same fault: a statement about a thing that is
  near the question and is not the thing. For "What is the launch date?" about all meetings, the answer has
  the two launch dates and also "The submission date is the 15th" from the planning of a mobile release. For
  the same question about the hiring meeting, which has no launch, the answer is "The start date is not known".
- 4 of the `none` questions are questions of the other kinds, asked about a meeting that does not have the
  answer. A model that always answers fails them, and a model that never answers fails their twins.
- A labelled line was in the request of each question, so this measure gives no reason for a reranker, and the
  chat has none. This is a weak result: a request about all meetings held 30 to 82 of about 200 lines. With
  100 real meetings the search must leave out much more.
- The core removed no statement, and no statement cited lines of two meetings. The real model did not test the
  quote check in this measure. `tests/chat.rs` tests it with the stand-in for the model.
- Three versions of the request text were measured on all questions. With version 2, the model named the
  meeting and the later meeting in its sentences. 24 of 28 passed with the first labels, which is 26 with the
  two corrected labels below. No label checked the sentences about the later meeting, and these were wrong or
  not clear. With version 3, the model gave `meetings_differ` and named the meeting: 24 of 28. It put the
  title of the wrong meeting before a statement and left out the older meeting. Version 4 is the text of this
  section.
- I changed two labels after I read the answers. "The team decided not to roll back" did not have a labelled
  word, and the line "The 15th. Got it." also supports the day of the submission.
- The labels are mine and the meetings are synthetic. No real meeting is in the measure. Each question ran one
  time, with the temperature 0.

**Time.** On this Mac (M4, 32 GB), with the pinned `llama-server`, in the run that gave the table. Other
programs also used the Mac:

| Step | Time |
|---|---|
| The notes model loads (not for a question in the 90 s after an answer) | 2 to 10 s |
| A question about one meeting, with an answer (430 to 1,000 tokens in the request, 75 to 130 written) | 13 to 26 s |
| A question about one meeting, with no answer (15 tokens written) | 11 to 15 s |
| A question about all meetings, with an answer (1,000 to 2,000 tokens in the request, 80 to 230 written) | 29 to 53 s |
| A question about all meetings, with no answer (1,800 to 2,300 tokens in the request) | 27 to 41 s |

These times are longer than the speeds in "Language model worker" give (about 100 tokens read and 11 written
in a second). The same question with the same request took 18 s in one run and 29 s in another, so the other
programs on the Mac change the time. A quiet Mac is not measured.

The server keeps its last request, and the next request reads only the text after the common start. In the
measurement this was the fixed text of the request, about 260 tokens, and for a second question about the
same short meeting 474 of 996 tokens. The server option `--swa-full` lets the model go back to each place: the
second question then read 22 tokens, not 522. The chat does not use the option. The server held 8.6 GiB with
it and a context of 4,096 tokens, 9.9 GiB with 8,192 and 11.8 GiB with 16,384, against 5.5 GiB without it
after the same two questions. The gain is only for a meeting that is short enough to go into the request
whole, and the measurement does not show how much time it saves: the second question took 18 s with the
option, and 18 s and 29 s without it.

Not measured: a Mac with 16 GB, a long real meeting, a release build.

## Export

The window makes the Markdown text of a meeting (`src/export.ts`): the title, the start time, the notes of the
tab in view, and the transcript with the speaker and the time of each line. A mic line that repeats the meeting
audio is not in it. Text that looks like Markdown markup gets a backslash, so it stays text.

- "Copy notes" and "Copy notes and transcript" put the Markdown text on the clipboard.
- "Save to a file…" writes the notes and the transcript to a file (`save_meeting_file`, `export.rs`). The
  core shows the save panel of macOS on the window. The user chooses the file there, and the core takes no
  path from the window. The panel suggests the title and the day of the meeting as the file name ("Launch
  review 2026-03-03.md"). The core writes a part file and renames it, so a write that fails leaves a file
  that was there. The part file has a random name and is made new, so the core does not write to a file or a
  link that another program put in the folder. The core removes it when a step fails.
- The text on the clipboard and the file are not encrypted. The window says so for the file. Only the user
  can read a new file (mode 0600). A file that is replaced keeps its permissions.

Checked in the debug app: the panel opens on the window with the suggested name. "Save" wrote a file with the
title, the time and the transcript, and left no part file. "Cancel" wrote no file. In one of four runs the
panel closed and wrote the file with no press from the check, less than 3 s after it opened. The cause is not
known, and the three other runs did not show it.

## Calendar

A new meeting can take its title and the names of its people from the calendar of macOS. The calendar is off
by default.

What the user sets:

- The setting `calendar` (default `false`). The section "Calendar" of the sidebar has the switch.
- When the user turns the switch on, the window calls `calendar_access(ask: true)`. macOS then asks the user for
  the access to the calendar, the first time only. The window stores the setting only after the answer
  `granted`. After `denied`, the switch stays off, and the window says where the user changes the answer:
  System Settings, Privacy & Security, Calendars.
- The user can take the access away later in System Settings. The section then shows the same text while the
  switch is on, and a new meeting has no event.

What the core does:

- `create_meeting("")` reads the calendar when the setting is on. A title from the caller stays, and the core
  does not read the calendar for it. With the setting off, the capture sidecar does not run.
- The core runs `bircher-capture calendar` (docs/capture-protocol.md). The sidecar has the frameworks of macOS,
  and the app is the responsible process, so the question of macOS names Bircher and shows the text
  `NSCalendarsFullAccessUsageDescription` of `Info.plist`. The hardened runtime needs the entitlement
  `com.apple.security.personal-information.calendars`, which `Entitlements.plist` has.
- The event of a meeting is the event that runs now. With more than one, it is the one that started last: a
  short meeting inside a long block. With none, it is the first event that starts in the next 15 minutes. An
  event for the whole day, a cancelled event, an event that the user declined and an event with no title are
  never the event of a meeting (`CalendarPick` in `BircherCaptureCore`).
- The meeting gets the title of the event. `meetings.invitees` gets the names of the other people, at most 20,
  each name one time. A room is not a person. The core stores no other field of the event.
- Another person writes the text of an invitation. The core stores the title as one line of at most 200
  characters and each name as one line of at most 80 characters, with no control characters
  (`CalendarEvent::cleaned`). So a title cannot add lines to the request for the chat model, which has the
  title of each meeting.
- The calendar is a help. With no access, with no event, after 3 seconds with no answer, and when the sidecar
  fails, the meeting is "Untitled meeting" with no people, and the log has the cause.
- The sidecar reads the calendar and changes nothing in it.

Where the names show:

- The meeting view has the line "In the calendar event: ...".
- The names are the first suggestions when the user gives a speaker a name.
- "Copy notes" and "Save to a file…" have the line "People in the calendar event: ...".
  The export shows the title and the names as plain text: it puts a backslash before a bracket, before `<`
  and before a character reference, so text of an invitation cannot make a picture, a link or HTML in the
  file. The same rule applies to the notes and to the transcript. A bare web address stays as it is.
- The notes model, the chat and the search do not get the names: the transcript does not say who of them
  spoke. The tools for other programs do not give them.

Not checked: the question of macOS and a read of a real calendar. They need a click of the user in the
installed app. The checks used a fake sidecar answer, and the real sidecar with no access (`not_asked`, no
question shown).

## Folders

A folder holds meetings. A meeting is in one folder or in none.

- The sidebar has a list "Folder": "All meetings", each folder with the number of its meetings, and "No
  folder". The choice changes which meetings the sidebar lists. The window does not store the choice: it shows
  all meetings when it opens.
- "New folder" makes a folder and shows it. "Rename folder" and "Delete folder" change the folder that the
  sidebar shows. "Delete folder" needs a second click, and it deletes only the folder: its meetings stay, in
  no folder.
- The meeting head has a list "Folder" when there is at least one folder. It puts the meeting in a folder or
  in none.
- A new meeting gets the folder that the sidebar shows. This is also true for the meeting of the call prompt.
- The search and the chat read all meetings. The folder choice does not limit them.
- The Markdown export and the MCP server do not give the folder of a meeting.

The store keeps the folder of a meeting in `meetings.folder_id` (migration 18). The rules for a name are in
the core: `Meetings::create_folder` and `rename_folder` remove the spaces around the name and refuse an empty
name and a name of more than 60 characters, and the store refuses the name of another folder. The window
shows the error of the core.

## Import of audio files

"Import" in the sidebar makes one meeting from each audio file that the user chooses. Use it for a recording
from another program or device.

- The app shows the open panel of macOS, and it accepts more than one file. The window gives the core no
  path. The file types are WAV, M4A, MP3, AIFF, CAF, FLAC, MP4 and AAC.
- The core reads the files one after the other (`Meetings::import_audio_files`), and only one import runs at
  a time. For each file it makes a draft with the name of the file as its title. `bircher-capture import`
  converts the file to the sealed system track file of that meeting, with a new audio key. Then the draft
  becomes a stopped meeting (`Lifecycle::Imported`).
- The audio of a file is the system track, because one file holds all the speakers. So the transcript has
  speaker labels and no "You" lines.
- The transcript comes from the same work as "Rebuild transcript". The search index and the enhanced note
  follow as after a recording.
- The meeting ends at the time the file was last changed, and it starts the length of the audio before
  that. For a recording that nobody changed, these are the times of the recording. A copy of a file can have
  the time of the copy.
- The days of "Delete audio after" count from the import, not from the end of the old recording. The
  original file stays where it is: Bircher does not change it and does not delete it.
- The core reports each file with `import:state` events. The sidebar shows the file that the import reads
  now. A file that fails does not stop the files after it. If the file is not audio, there is no meeting, and
  the window shows the reason. If only the transcript fails, the meeting stays with its audio, and "Rebuild
  transcript" can make the transcript later.
- The meetings of an import get the folder that the sidebar shows, as a new meeting does. One file opens as
  its meeting. More files do not change which meeting the window shows.
- If the app stops during an import, the file that it read stays as a draft or as a meeting without a
  transcript. The files after it are not imported.

## Call prompt

With the switch "Call prompt" on, Bircher offers to record when an app starts to use the microphone: "zoom.us
uses the microphone. Record this call?". The switch is off by default (`Settings.call_prompt`).

Privacy rules:

- While the switch is off, the core does not start the watch, and nothing looks at the apps.
- The watch is the sidecar command `bircher-capture mic`. It reads which processes take audio from an input
  device. It opens no microphone and reads no sound, so macOS asks for no permission and shows no microphone
  mark for it.
- A recording starts only when the user chooses "Record". "Not now" starts nothing.
- The list of apps stays in memory. The core stores nothing about it, and nothing leaves the Mac.

How it works:

- `set_settings` starts the watch before it stores `call_prompt: true`, and ends it after it stores `false`.
  A watch that cannot start is an error, and the setting stays off. When the app opens with the setting on,
  the watch starts; a failure there is a log line, and the app opens without the watch.
- The core keeps the last list (`mic_apps`) and sends each list to the window as `mic:apps`. The end of the
  watch gives an empty list. The sidecar ends when the core closes its stdin, so it also ends when the app
  ends in any way.
- The sidecar lists only apps with a Dock icon (docs/capture-protocol.md, `mic`). On macOS 26.1 the service
  `corespeechd` reads from the microphone all the time for Siri. It is not an app, so it gives no prompt.
- The window shows the prompt for the first app of the list that the user did not answer for (`calls.ts`).
  There is no prompt while a meeting records. An answer, "Record" or "Not now", holds until the app stops to
  use the microphone: its next call gets a new prompt.
- "Record" makes a new meeting, starts its recording with the settings for new recordings, and opens it.
  With the calendar on, the meeting gets its title from the calendar event, as each new meeting does.
- When the prompt comes, the window calls `call_attention`: the Dock icon moves once if Bircher is not in
  front. Bircher sends no notification of macOS: that needs a permission, and it puts the name of the app into
  Notification Centre.

Limits:

- The prompt comes for each Dock app that uses the microphone, also for an app that is not a call: a voice
  memo, a dictation app, a browser tab that listens.
- A call where the user only listens and the microphone is off in the call app can give no prompt.
- The prompt is in the Bircher window. With the window closed or hidden behind another Space, the user sees
  only the Dock icon.

## Access for other programs

Another program on this Mac can read meetings through the Model Context Protocol (MCP). The access is off by
default, and the user chooses each meeting that a program can read.

What the user sets:

- The setting `programAccess` (default `false`) is the switch for all programs. The section "Other programs"
  of the sidebar has it, with the command that an MCP client starts.
- Each meeting has `programAccess` (default `false`). With the switch on, the meeting view shows the box
  "Other programs can read this meeting". A meeting stays closed until the user ticks it.

The tools (`mcp.rs`). Each tool only reads:

| Tool | Result |
|---|---|
| `list_meetings` | The open meetings, newest first: id, title, date, state. |
| `get_meeting(id)` | One open meeting as text: the notes of the user, the enhanced notes, and the transcript with the speaker and the time of each line. A mic line that repeats the meeting audio is not in it. |
| `search_meetings(query)` | The texts of the open meetings with the words of the query, 20 at most. This is the search by words. The search model does not run. |

- The core checks the switch and the meeting for each call (`Meetings::program_*`), not once for a
  connection. A closed meeting gives the same answer as a meeting that is not there.
- A fault of a tool is a result with `isError`, so that the model of the client can read it. With the switch
  off, each tool gives such a result.
- The server tells the client that the text of a meeting is data and not an instruction. The client decides
  what it does with that.

The protocol. `mcp::answer` takes one JSON-RPC message and gives the answer. It keeps nothing between two
messages. It serves both kinds of client of the specification of 28 July 2026:

- A client that starts with `initialize` gets the versions `2025-11-25`, `2025-06-18`, `2025-03-26` and
  `2024-11-05`.
- A client that sends its version with each request gets `2026-07-28`: `server/discover`, and `resultType`
  in each result.

The socket and the bridge (`program_socket.rs`):

- The app listens on the Unix socket `programs/mcp.sock` in the data folder, only while the switch is on.
  The folder `programs` has mode 0700 and the socket has mode 0600: the data folder itself is open to other
  users of the Mac. A message is one line of JSON, as on the standard streams of an MCP server.
- An MCP client starts `Bircher.app/Contents/MacOS/bircher --mcp`. With this argument the program opens no
  window. It carries the lines between the client and the socket, and it ends when the client closes its
  side. When Bircher is not open, or the switch is off, it ends with exit code 1 and one line of text.
- A message has 1 MiB at most. Eight programs can connect at one time.
- When the user turns the switch off, the app removes the socket and ends the connections in less than a
  second.

Limits that the user must know:

- Each program that runs as the user can connect while the switch is on. The socket does not know which
  program it is.
- The text that a program reads is outside the encrypted database from then on.
- A program reads a meeting only while Bircher is open.
- `get_meeting` gives the whole meeting. A client with a small limit for one result can cut a long meeting.

Checked: 10 tests on the answers, the socket and the bridge program (`tests/mcp.rs`). The test for the choice
of meetings fails when the check of the meeting or the check in the search is removed. In the debug app, the
bridge read a test meeting with lines of both kinds of client, and the official Python client (`mcp` 2.4.1)
read it with `initialize` and with `discover`. The socket went away with the switch, and it came back after a
hard stop and a new start. Not checked: Claude Desktop or another client with a window.

## Sidecar trust

macOS gives the microphone and system-audio permissions to `Bircher.app`. The sidecar is a file inside the
bundle, so macOS lets it record with those permissions when the app starts it, and also when another program
starts it as its own responsible process. Three checks keep the permissions with the app.

- macOS starts the sidecar only for the app. `scripts/build-app.sh` signs the sidecar with launch
  constraints: its parent process and its responsible process must have the signing identifier of the app
  and the team of the signature. For another parent, macOS kills the sidecar when it starts (exit code
  137), for each command, also when the file is a copy or a hard link outside the bundle. macOS reads the
  parent when the sidecar starts, so a program cannot start the sidecar and then replace itself with the
  Bircher executable.
- The sidecar works only for the app (`CallerRule`, `Caller.swift`). Each command except `check` ends with
  the error `caller_refused` unless the parent process passes: for a sidecar with a team signature, the parent has
  the identifier of the app and a signature from that team; for a sidecar inside an app bundle, the parent
  is the app executable of the bundle. This check also runs in a build that has no launch constraints.
  It covers `calendar` and `import` too, because the sidecar inside the app also has the calendar
  permission and the folder permissions of the app. `check` reads no private data and has no such rule.
- The app runs only its sidecar. A release build ignores `BIRCHER_CAPTURE_BIN` and resolves symlinks in its
  own path. Before each run of the sidecar, an app with a team signature checks the whole sidecar file
  against the identifier `app.bircher.capture` and the team of the running app (`src-tauri/src/trust.rs`).

Limits. A build with an ad hoc signature has no team: it has no launch constraints, the sidecar checks only
the path of its parent, and the app does not check the sidecar file. A program that can change files inside
`Bircher.app` can replace the sidecar between the check of the app and the run. The launch constraints are
checked with a Developer ID signature on macOS 26.1. `build-app.sh` stops with an error when macOS does not
enforce them for the signature of a build.

## Evidence links for typed notes

When the user types the first character of a note block during a capture, the UI stamps the block with the
current wall-clock time. The core converts it to meeting time (`typed_at_s`). On save, a pure function in
`src-tauri/src/evidence.rs` selects the segments that support each block. People usually write a note a few
seconds after they hear the point, so the selection looks back from `typed_at_s`:

1. Only segments that started at or before `typed_at_s` and ended at most 15 s before it can be cited.
2. The window ends where speech last stopped before the keystroke. If someone is still talking at the
   keystroke, the window ends at the keystroke.
3. The block cites every candidate that ended within 4 s before the end of the window.

So a note typed while someone talks cites that segment and the segment just before it (often the question
it answers). A note typed after a silence cites the last exchange. A note typed more than 15 s after the
last speech cites nothing. Echo segments are removed before selection. Live words commit about 3 s late,
so the core links the notes again when the capture stops and after a transcript rebuild. When the links
change, the relink is a save like any other: it replaces the open note revision or starts a new one.

## Core API (Tauri)

Commands (all return `Result<T, String>`):

| Command | Returns |
|---|---|
| `list_meetings()` | `MeetingSummary[]` newest first. Each has `pause`, as in `capture:state`, and `folderId` (null: no folder) |
| `search(query)` | `SearchHit[]`, at most 30, best first: `{ meetingId, meetingTitle, meetingAtMs, kind, reference, startS, who, snippet, matched }`. `kind` is `title`, `segment`, `note` or `enhanced`. `matched` is `all_words` or `some_words`. `snippet` is `{ text, hit }[]`. A query with no letter and no digit gives no hit. See "Search" |
| `search_with_meaning(query)` | `MeaningSearch`: `{ state: "ready", hits, unread }`, `{ state: "no_model" }` or `{ state: "recording" }`. `hits` are `SearchHit[]`, at most 30: the texts with all the words (`matched: "all_words"`), then at most 12 texts by meaning (`matched: "meaning"`). `unread` is the number of texts of all meetings with no vector yet. It starts the search model, which takes about 2 s when the model is not in memory. An error if the model program does not start |
| `ask_meetings(scope, question)` | `ChatAnswer`. `scope` is `{ kind: "meeting", id }` or `{ kind: "all" }`. The answer is `{ state: "answered", statements, later }`, `{ state: "no_answer", read }`, `{ state: "no_model" }`, `{ state: "recording" }` or `{ state: "busy" }`. A statement is `{ text, lines }`, and a line is `{ meetingId, meetingTitle, meetingAtMs, kind, reference, startS, who, text }` with the `kind` `segment` or `note`. `later` is `{ meetingId, title, atMs }` or null. It can take a minute (see "Meeting chat"). An error if the question has no word |
| `save_meeting_file(id, text)` | `string` or null. Shows the save panel and writes `text` (the Markdown of the meeting, made by the window) to the file that the user chooses. The answer is the path of the file, or null when the user closed the panel (see "Export") |
| `create_meeting(title)` | `Meeting`. With an empty title and the setting `calendar` on, the meeting gets the title and the people of its calendar event (see "Calendar") |
| `rename_meeting(id, title)` | `()` |
| `list_folders()` | `Folder[]`: `{ id, name, createdAtMs }`, sorted by name. Letter case does not change the order |
| `create_folder(name)` | `Folder`. The core removes the spaces around the name. An error when the name is empty, has more than 60 characters, or is the name of another folder in any letter case |
| `rename_folder(id, name)` | `()`; the same rules for the name. An error for a folder that is not there |
| `delete_folder(id)` | `()`; deletes the folder. Its meetings stay, in no folder. An error for a folder that is not there |
| `import_audio_files()` | `number` or null; shows the open panel for audio files and starts the import of the chosen files (see "Import of audio files"). The answer is the number of files, or null when the user closed the panel. The work goes on after the answer |
| `set_meeting_folder(id, folder)` | `()`; puts the meeting in the folder, or with `folder: null` in no folder. An error for a meeting or a folder that is not there |
| `get_meeting(id)` | `MeetingDetail`: meeting (with `recordingMode`, `audio` and `captureScope`), latest revision segments, `participants` (the named speakers of that revision), gaps, sleeps, latest human note revision, evidence links, `enhanced` (the latest generated note revision with `citations`, or null), `enhanceJob` (the latest `enhance` job in any state, or null), `echoes` map, `pause`, `capturing`. `invitees` has the names of the people of the calendar event, empty with no event. `template` is the id of the template of the next enhanced note |
| `start_capture(id, mode?)` | `()`; spawns the sidecar. `mode` is `recoverable` or `memory_only`. Without it, the `recording_mode` setting applies |
| `delete_audio(id)` | `()`; deletes the kept audio of a meeting that is not recording |
| `delete_meeting(id)` | `()`; deletes a meeting that is not recording: its audio first, then its notes, transcript and row. `secure_delete` writes zeros over the rows |
| `get_settings()` | `Settings`: `{ recordingMode, audioRetention, captureScope, autoEnhance, programAccess, calendar, callPrompt }`. `calendar` (default `false`) lets a new meeting take its title and its people from the calendar (see "Calendar"). `autoEnhance` (default `true`) starts the enhanced note when a recording ends. `programAccess` (default `false`) lets other programs read the meetings that the user opened (see "Access for other programs"). `audioRetention` is `{ "kind": "days", "days": 7 }` or `{ "kind": "forever" }`. `callPrompt` (default `false`) turns the call prompt on (see "Call prompt") |
| `set_settings(settings)` | `()`; stores the settings and runs the sweep. `days` must be 1 to 3650. `captureScope` follows the rules in "Capture scope". `programAccess` makes or removes the socket for other programs. `callPrompt` starts or ends the watch for apps that use a microphone, and an error of the start leaves the setting off |
| `set_meeting_program_access(id, open)` | `()`; opens a meeting to other programs, or closes it |
| `program_access_command()` | `{ command, args }`: what an MCP client starts, this program with `--mcp` |
| `calendar_access(ask)` | `"granted"`, `"denied"` or `"not_asked"`: what macOS lets the app do with the calendar. With `ask`, macOS asks the user when it did not ask before, and the call waits up to 120 seconds for the answer |
| `mic_apps()` | `AppRef[]`: the apps that use a microphone now. Empty while the call prompt is off |
| `call_attention()` | `()`; asks for the attention of the user in the Dock, once. Nothing happens while the app is in front |
| `list_apps()` | `RunningApp[]`: `{ bundleId, name, playing }`, sorted by name, from `bircher-capture apps` |
| `stop_capture(id)` | `()`; sends `stop`, waits for `stopped` |
| `pause_capture(id, reason)` | `()`; `reason` is `paused` or `private`. Sends `pause` to the sidecar. An error if the meeting is not recording |
| `resume_capture(id)` | `()`; sends `resume`. An error if the meeting is not recording |
| `save_notes(id, doc_json, blocks)` | `EvidenceLink[]` for the saved note revision |
| `enhance_notes(id)` | `Job`; puts an `enhance` job in the queue, or returns the one that is in the queue or runs. An error if the meeting records, or has no transcript and no typed notes. `job:state` reports each change. After `done`, `get_meeting` has the note |
| `note_templates()` | `NoteTemplate[]`: `{ id, name, about }` for each template of the enhanced note, in the order of the list in the window |
| `set_meeting_template(id, template)` | `()`; the next enhanced note of the meeting uses this template (see "Note templates"). An error for a meeting that is not there |
| `save_enhanced_notes(id, revision_id, doc_json, blocks)` | `Citation[]`; `blocks` is `{ blockId, text, sources }[]`, and a source is `{ segment: id }` or `{ note: blockId }`. Replaces the document, the blocks and the sources of that generated revision. A `Citation` is `{ blockId, kind: "segment", segmentId, track, startS, endS, text }` or `{ blockId, kind: "note", noteRevisionId, noteBlockId, text }` |
| `rebuild_transcript(id)` | `()`; runs `transcribe` on the track files and stores a new `batch` revision. Needs `kept` audio. Speaker names follow their voices (see "Speakers") |
| `rename_speaker(id, track, speaker, name)` | `()`; names a speaker slot of the latest revision. An empty name removes the name. At most 80 characters. After a recording the result is a new revision with new segment ids, so read the meeting again |
| `speaker_names()` | `string[]`: each name a speaker has in any meeting, sorted |
| `language_model_status(model?)` | `model` is `notes` (the default) or `search`, also for the three commands below. `LanguageModelStatus`: `{ id, name, quantisation, source, licence: { name, url }, revision, totalBytes, state, doneBytes?, reason?, usableRevision, memoryBytes, minMemoryBytes, supported }` (see "Language model") |
| `download_language_model(model?)` | `()`; starts the download of the newest revision or continues it. Does nothing when a download runs or the model is ready. An error on a Mac with too little memory |
| `cancel_language_model_download(model?)` | `()`; stops the download. The bytes on disk stay |
| `delete_language_model(model?)` | `()`; deletes each revision on disk. An error while a download runs |

Events (Tauri `emit`):

| Event | Payload |
|---|---|
| `capture:state` | `{ meetingId, state, pause, model?: { state, progress? } }`. `pause` is `{ reason, sinceS }` during a span and null outside one |
| `capture:level` | `{ meetingId, t, levels: { mic?, system? } }` |
| `capture:segments` | `{ meetingId, revisionId, upserted: Segment[], echoes }` (`echoes` is the whole revision's map) |
| `capture:provisional` | `{ meetingId, track, words: Word[] }`: the committed words that wait for their speaker, then the sidecar's provisional words |
| `capture:gap` | `{ meetingId, gap }` |
| `capture:warning` | `{ meetingId, code, message }` |
| `capture:sleep` | `{ meetingId, sleep }`. `sleep` is `{ atS, sleptS, ended }`, as stored in `capture_sleeps` |
| `job:state` | `Job`: `{ id, meetingId, kind, state, attempts, error, createdAtMs, startedAtMs, finishedAtMs, progress, version }`, on each change of state and for each part of a running job. `progress` is `{ done, of }` or null. Of two reports of one job, the one with the higher `version` is the newer one: a recording puts a `running` job back to `queued`, so the state does not order them |
| `model:status` | `LanguageModelStatus`, on each change of the download and every 0.5 s while bytes arrive. One event kind for the two models: `id` tells which one |
| `capture:scope` | `{ meetingId, all, apps: ScopeApp[] }`. `ScopeApp` is `{ bundleId, name, running, playing }`, as in the sidecar's `scope` event |
| `import:state` | `{ file, position, of, state }`: one file of an import. `position` counts from 1. `state` is `running`, `done` with `meetingId`, or `failed` with `reason` and `meetingId` (null when the file is not a meeting) |
| `mic:apps` | `{ apps: AppRef[] }`: the apps that use a microphone now, at the start of the watch and at each change. Empty when the watch ends |

The core runs the Tauri sidecar `binaries/bircher-capture`, which is next to the app executable. A debug build
runs the program that the `BIRCHER_CAPTURE_BIN` environment variable names instead, for example
`scripts/fake-capture.mjs`. A release build ignores the variable: macOS gives the sidecar the app's microphone
and system-audio permission, so the signed app runs only the sidecar inside its bundle.
