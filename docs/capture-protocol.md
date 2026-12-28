# Capture sidecar protocol

`bircher-capture` is a Swift command-line program. It records the microphone and the system audio as two
separate tracks, and it transcribes each track with Parakeet (FluidAudio, Core ML). The Rust core starts it
as a child process. The two processes talk in NDJSON: one JSON object per line.

- stdout carries events (sidecar to core). Nothing else goes to stdout.
- stdin carries commands (core to sidecar).
- stderr carries human-readable logs. The core may copy them to its log. The core must not parse them.

## Time

All times are seconds (a JSON number) since the session origin. The session origin is `t = 0`, the instant
the `started` event describes. Both tracks use the same origin, so a mic word at `12.4` and a system word at
`12.4` happened at the same moment.

## Audio files

`record` writes one file per track into `--out`:

| File | Format |
|---|---|
| `mic.pcm` | Raw PCM, 16 000 Hz, mono, signed 16-bit little-endian, no header |
| `system.pcm` | Same format |
| `mic.pcm.enc`, `system.pcm.enc` | The same PCM, sealed (see "Sealed audio"). With `--key stdin` the sidecar writes these and no `.pcm` file |
| `capture.json` | Manifest: format, origin as Unix ms, tracks, model, and `"encryption": "bircher-audio-v1"` when the audio is sealed. Written at start |

Sample `i` of a track is at time `i / 16000`. The sidecar fills capture gaps with zero samples, so a sample
offset is always a position on the shared timeline. A crash leaves valid files: the length of the audio
gives the duration.

### Sealed audio

The core gives the sidecar one audio key per meeting (32 bytes). A sealed file holds the PCM of one track:

```
file   = header chunk*
header = "BIRCHER1" (8 bytes, ASCII) | salt (16 random bytes) | check (16 bytes)
chunk  = length (u32, little-endian) | ciphertext (length bytes) | tag (16 bytes)
```

- Both derived values are HKDF-SHA256 with the audio key as the input key and the header salt as the salt.
  The file key is 32 bytes with the info `bircher audio v1 key`. The check is 16 bytes with the info
  `bircher audio v1 check`. Each file has its own salt, so the two tracks of a meeting never share a file key.
- Chunk `i` (the first is 0) is AES-256-GCM under the file key. The nonce is 4 zero bytes and then `i` as a
  big-endian u64. There is no additional data. `length` is the plaintext byte count, from 1 to 65 536.
- The writer writes the header when it creates the file. It seals each write of samples as one chunk, or as
  several when the write is longer than 65 536 bytes, and it appends each chunk with one write call. So a
  crash leaves complete chunks and at most one incomplete chunk at the end.
- A reader applies these rules in order. A file shorter than the header (40 bytes) holds no audio and is
  damaged. Another magic or another check is the error `audio_unreadable`: the file is not sealed audio, or
  the key is wrong. So a wrong key on a file with a header is always an error and never empty audio.
- Then the reader decrypts the chunks in order. The audio ends at the end of the file. It also ends at the
  first chunk that is damaged: an incomplete chunk, a `length` of 0 or above 65 536, or a chunk that fails
  authentication. The reader keeps the audio before the damage and emits the warning `audio_damaged`. A
  crash or a power loss damages only the end of a file, so an interrupted meeting keeps its audio up to that
  point.
- A reader cannot detect that someone cut whole chunks off the end. A crash does the same.
- The plaintext of the chunks, joined, is the raw PCM of the `.pcm` format.

### The audio key on stdin

With `--key stdin`, the first line on stdin must be the key command. The sidecar reads it before it does
anything else:

```json
{"cmd":"key","key":"<64 hex digits>"}
```

If the line is missing or is not a valid key, the sidecar emits the fatal error `bad_key`, writes no audio
and exits with code 2. The key never appears in arguments, in the environment, in an event or in a log.
`record` needs `--key stdin`, `--key none` or `--audio none`. Without one of them it emits the fatal error
`bad_arguments`, so a caller cannot record plain audio by accident. `--key none` writes plain `.pcm` files. Only tests and
development tools use it. `transcribe` without `--key` reads plain `.pcm` files.

## Commands

### `bircher-capture record`

```
bircher-capture [--disclaim] record (--out <dir> --key stdin|none | --audio none) [--tracks mic,system] [--model ultra|v3|none]
               [--asr-chunk <s>] [--echo-cancel off] [--speakers off] [--system-apps <bundle id>,...]
               [--replay-mic <audio file>] [--replay-system <audio file>] [--replay-speed <x>]
               [--replay-fault <fault>,...]
```

- `--key stdin` seals the audio files with the key from stdin (see "The audio key on stdin"). The core
  always passes it.

- `--audio none` is the memory-only mode. The sidecar writes no audio file, no `capture.json` and no folder.
  It transcribes from memory as usual. `started.audioDir` is an empty string and `stopped.files` is empty.
  `--out` is not needed. `--key stdin` together with `--audio none` is the fatal error `bad_arguments`,
  and the sidecar then reads nothing from stdin.
- `--tracks` default: `mic,system`.
- `--system-apps` limits the system track to the audio of these apps (see "Capture scope"). Without it, the
  system track holds the audio of every process except the sidecar.
- `--model` default: `ultra` (Parakeet Ultra). `none` records audio and emits no `words` events.
- `--asr-chunk` default: `4`. FluidAudio publishes one token revision per chunk, so this sets live latency.
  Measured on an M4: 2 s gives a 1.7 s median commit lag at about 7% of one core per track; 4 s gives 3.2 s
  at about 3.5%.
- `--replay-<track>` reads an audio file instead of the device, in real time multiplied by `--replay-speed`.
  At a speed above 1 the audio runs ahead of the session clock, so test pause and resume at speed 1.
  It exercises the same timeline, file and ASR code without devices or permissions. `--replay-fault`
  simulates device changes on a replay track (see "Device changes and sleep").
- `--disclaim` (or `BIRCHER_CAPTURE_DISCLAIM=1`) re-launches the sidecar as its own TCC-responsible process,
  so macOS asks for microphone and system-audio permission for `bircher-capture` itself. Use it when the parent
  is not a bundled app with usage descriptions (`tauri dev`, a terminal). Without permission, a process tap
  delivers digital silence, not an error.
- The caller. A sidecar from a release runs each command except `check` only for the app. With a team signature, the parent
  process must have the identifier `app.bircher.notes` or `app.bircher.notes.dev` (Bircher Dev) and a signature
  from the same team. Inside an app
  bundle (`X.app/Contents/MacOS`), the parent process must be the file that `CFBundleExecutable` names. For
  another parent, and after `--disclaim`, the sidecar emits the fatal error `caller_refused` and exits with
  code 2 before it reads stdin, opens a device, reads the calendar or opens a file. `check` has no such
  rule: it reads no private data. A development build, with no team and outside a bundle,
  works for any program. In a build from `scripts/build-app.sh` with a certificate, macOS also kills the
  sidecar at its start, for each command, unless the app starts it (see "Sidecar trust" in
  `architecture.md`). So scripts and tests use the development build.
- Pause and resume: see "Pause, resume and private spans".
- Stop: write `{"cmd":"stop"}` and a newline to stdin, or close stdin. The sidecar finishes the
  transcription of the audio it has, emits `stopped`, and exits with code 0.
- Echo cancellation. On laptop speakers, meeting audio also reaches the microphone. When both tracks are
  recorded, the sidecar removes it from the mic audio before ASR. It runs a linear filter, then LocalVQE
  v1.3 (FluidAudio, Core ML, CPU), then a gate that silences what the two leave of pure echo, each with the
  system track as the reference (see "Echo" in `architecture.md`). LocalVQE removes only echo that arrives
  about 30 ms to 1 s after its reference, and each track file can be up to 150 ms off the shared clock. So
  the sidecar pairs each mic sample with the system sample 350 ms later in the file. In the Kokoro scenario
  this removes echo from 300 ms before to 600 ms after the system tap. The mic waits at most 1 s for the
  reference. At the start of system audio the mic audio also waits one time, at most 4 s, until the linear
  filter has 2 s of system audio to fit. The gate adds 0.24 s.
  `mic.pcm` keeps the raw microphone audio, so `transcribe --reference` can clean it again.
  The first recording downloads the model (19.6 MB) from Hugging Face. Until the model is loaded, the mic
  audio goes to ASR raw, so a slow download delays neither the transcript nor the stop. If the model cannot
  load or fails, the sidecar emits the warning `echo_cancellation_unavailable` and transcribes the raw mic
  audio. `--echo-cancel off` turns echo cancellation off. In all cases the core still flags mic segments that
  repeat the system track as echo. (Apple voice processing silenced both tracks in a test, so it is not used.)

- Speakers. With a system track and an ASR model, the sidecar runs the streaming Sortformer model (v2.1,
  the 2 s chunk) on the system track and reports who speaks as `speakers` events. The mic track has one
  speaker, the user, so it gets no speaker model. The model has four output slots. Each voice keeps its slot
  for the whole recording, and a fifth voice shares the slot of another voice. The first recording
  downloads the model (235 MB) from `FluidInference/diar-streaming-sortformer-coreml` on Hugging Face.
  Until the model is loaded, the system audio waits for it in memory, so the first events come late and
  no audio is lost. If the model cannot load or fails, the sidecar emits the warning `speakers_unavailable`
  and the recording continues without `speakers` events. `--speakers off` turns the speaker model off.

### Pause, resume and private spans

During `record`, stdin takes two more commands:

```json
{"cmd":"pause","reason":"paused"}
{"cmd":"pause","reason":"private"}
{"cmd":"resume"}
```

A pause starts a span at the session time at which the sidecar reads the command. `resume` or `stop` ends
it. `paused` means that the user put the recording on hold. `private` means that the user marked the span
as off the record. Both do the same thing to the audio. Only the reason differs.

- The sidecar sets every audio sample whose time is inside a span to zero before anything else sees it. So
  the files, the echo canceller and the ASR get zeros for the span, and nothing that was said. The sidecar
  decides this by the time of each sample, not by the time at which a chunk arrives, so audio that a device
  delivers late cannot leak across a span border in either direction.
- After `resume`, the mic track stays silent for 0.5 s more. A device stamps its audio late by its input
  latency (100 to 200 ms for a Bluetooth microphone), and the room echo of meeting audio from the span reaches
  the microphone after the span ends. The guard keeps both out of the mic file and the transcript. So the mic
  gap of a span ends 0.5 s after the resume, and the system gap ends at the resume. A span that `stop` ends
  has no guard, because nothing is recorded after it.
- A span that `stop` ends stays in force until the sidecar exits. Its gaps end at the stop. Audio that a
  device delivers after the files are closed is dropped. A `pause` or `resume` that the sidecar reads after a stop
  started does nothing.
- The devices keep running during a span. The sidecar discards the audio inside its own process, so the
  macOS microphone indicator stays on.
- The timeline does not stop, and `level` events report 0.
- Time inside a span does not count toward the `mic_silent` and `system_audio_silent` warnings.
- The sidecar emits `pause` when a span starts and `resume` when `resume` ends it. When a span ends, by
  `resume` or by `stop`, the sidecar emits one `gap` event for each track with the span's start, its end and
  its reason. A span that `stop` ends gets no `resume` event.
- `pause` during a span with the same reason does nothing. With the other reason it ends the span and starts
  a new one at the same instant: the sidecar emits the gaps of the old span and a new `pause` event, and no
  `resume`.
- `resume` outside a span does nothing. A `pause` with another reason value is ignored and logged to stderr.
- Words that end before a span stay in the transcript. A word that the speaker had not finished when the
  span started can be missing.

### Capture scope

The system track comes from a Core Audio process tap. By default the tap holds every process except the
sidecar itself. `--system-apps us.zoom.xos,com.google.Chrome` limits it to the audio of those apps.

- An app is a bundle ID. A process belongs to the app when one of these is true:
  - The process's Core Audio bundle ID (`kAudioProcessPropertyBundleID`) is the app's bundle ID.
  - It starts with the app's bundle ID and a period. So `com.google.Chrome.helper` belongs to
    `com.google.Chrome`, and `com.google.ChromeBeta` does not.
  - The process that macOS holds responsible for it belongs to the app by the first rule. Safari plays audio
    from `com.apple.WebKit.GPU`, and macOS holds Safari responsible for that process.
- The sidecar never taps its own process, except as the silent placeholder described below.
- Apps start and end audio processes during a meeting. A browser starts a helper when a tab plays sound, and
  Zoom can start after the recording. The sidecar watches the Core Audio process list and updates the tap
  when the processes of the selected apps change. The update causes no gap.
- When none of the selected apps has an audio process, the tap holds only the sidecar's own process, which
  plays nothing. So the system track records silence, and the tap exists when an app starts. The `scope`
  event says that no selected app runs.
- A bundle ID has 1 to 255 characters from `A-Z`, `a-z`, `0-9`, `.` and `-`, and does not start with `-` or
  `.`. Another value, or more than 32 apps, is the fatal error `bad_arguments`.
- A selected browser gives the audio of all its tabs, not only the meeting tab. macOS taps processes, not
  tabs.
- The sidecar emits `scope` after `started` and whenever the reported list changes.
- With `--replay-system`, the system track holds the replay file, and no tap runs. The sidecar still reports
  `scope` from the running processes, so the event path can be tested without permissions.

### Device changes and sleep

A device change stops a track's audio for a moment. The sidecar restarts the source and reports each change
as a `device_change` gap.

- The mic source restarts when AVAudioEngine reports a configuration change: a new default input, AirPods,
  a Bluetooth reconnect, or a new sample rate.
- The system source rebuilds its tap and aggregate device when the default output device changes, when the
  output device's nominal sample rate changes, or when the tap's format changes. AirPods change their sample
  rate when their microphone opens, so the same device can need a rebuild.
- A watchdog covers the changes that no notification reports. After a track delivered its first audio, the
  sidecar restarts its source when no audio callback arrives for 2 s. A callback with digital silence counts
  as audio. While a restart fails, for example because no input device exists, the sidecar tries again every
  2 s. The warning `<track>_lost` (`mic_lost` or `system_lost`) comes once for each loss: at the first failed
  restart, or when restarts start without an error but the track has had no audio for 6 s. A loss after the
  track delivered audio again emits it again. A restart before the first audio of a
  track starts the watchdog for that track too. When the audio of a lost track is back, the track gets a
  `gap` event that ends at the new audio. Its reason is `device_change`, or `unavailable` when the track had
  no audio before.
- After a restart, the first audio of the track starts a `device_change` gap from the end of the track's
  audio to the start of the new audio when 10 ms or more are missing. Without a restart, only a hole of more
  than 150 ms is a gap (`dropout`), so normal jitter is not reported. Audio that overlaps is trimmed as before.
- At the stop, a track whose audio ends more than 150 ms before the stop gets one more gap, to the stop. Its
  reason is `device_change` when the source was waiting for a restart, `unavailable` when the track never
  delivered audio, and `dropout` otherwise. A source waits for a restart from the moment the sidecar restarts
  it, also when the restart fails, to its first audio after that. So a source that went quiet less than 2 s
  before the stop gets `dropout`. The sidecar does not add zero samples at the end of a file.
- While it records, the sidecar holds the power assertion `PreventUserIdleSystemSleep` with the name
  `Bircher is recording a meeting`. So a meeting that only listens does not let the Mac go to idle sleep. The
  display can still sleep. A closed lid or the Sleep command still sleeps the Mac.
- Session time does not advance while the Mac sleeps, because the host clock stops. So a sleep has no length
  on the timeline and adds no zero samples. Before the Mac sleeps, the sidecar stops both sources. After the
  wake, it emits `sleep` and starts the sources again, so each track gets a `device_change` gap for the
  restart.
- After a sleep, `startedAtUnixMs + 1000 * t` is no longer the wall-clock time of `t`. The wall-clock time of
  session time `t` is `startedAtUnixMs + 1000 * (t + S)`, where `S` is the sum of `sleptS` of the sleeps at
  or before `t`.
- When the Mac slept for more than 300 s, the sidecar does not start the sources again. It emits `sleep`
  with `ended: true` and then ends the recording as if `stop` had come at the sleep: it transcribes the audio
  it has and emits `stopped`. So a Mac that wakes the next morning does not record the room into the meeting
  of the day before.
- A pause or private span that is open at a sleep stays open after the wake.
- `--replay-fault` simulates device changes on a replay track, so the restart and gap code runs without
  devices. It is a comma-separated list of faults. Each fault is `<track>:<kind>@<t>`, and `t` is in seconds
  of the replay file:
  - `change@<t>+<lost>` and `change@<t>+<lost>/<rate>`. At `t` the source acts as a new device. It drops
    `lost` seconds of audio, restarts and continues. With `/<rate>`, it delivers its buffers at `rate` Hz
    from then on, so the resampler sees a new input format.
  - `stall@<t>`. At `t` the source stops delivering. The watchdog restarts it, and it continues at the
    current position of the session clock. The audio between is lost.
  - `dead@<t>`. At `t` the source stops delivering, and every restart fails.

  A time is digits with an optional fraction, such as `12` or `4.25`. `lost` is above 0. `rate` is a whole
  number from 8000 to 192000. A track can have several faults. These are the fatal error `bad_arguments`: a
  fault in another form, a fault for a track without a replay file, two faults of one track at the same time,
  a fault inside the lost audio of a `change`, and a fault after `dead`.

  The watchdog runs on the session clock, so test `stall` and `dead` at speed 1. At a higher speed the file
  is ahead of the session clock, and a stalled source continues where it stopped. A fault whose time a stall
  skipped fires at once. A replay file that ends is not restarted, and its track gets a `dropout` gap at the
  stop. A real sleep cannot be replayed, because the host clock does not stop. The sleep path is checked by
  hand.

### `bircher-capture apps`

Prints one `apps` event that lists the running apps a user can choose for `--system-apps`, then exits. It
needs no permission.

### `bircher-capture mic`

Follows which apps use a microphone, for the prompt that offers to record a call. It prints one `mic` event at
the start and one each time the list changes. It runs until its stdin ends, or until SIGINT or SIGTERM.

The command reads which audio processes take audio from an input device
(`kAudioProcessPropertyIsRunningInput`). It opens no device and reads no sound, so it needs no permission.

### `bircher-capture calendar`

```
bircher-capture calendar [--ask on]
```

Prints one `calendar` event, then exits. The event has the access to the calendar of macOS and the calendar
event of a meeting that starts now. With `--ask on`, macOS asks the user for the access when it did not ask
before, and the command waits for the answer. Without it, the command shows no question. The command reads
the calendar and changes nothing in it.

### `bircher-capture transcribe`

```
bircher-capture transcribe --pcm <file> --track mic|system [--reference <system file>] [--speakers on]
                          [--key stdin] [--model ultra|v3]
```

Batch transcription of one track file. It emits `model` events, then one `words` event with all words in
`committed` and an empty `provisional`, then `stopped`. Use it to finalize a transcript or to recover after a
crash. With `--reference`, the sidecar first removes the echo of that system track file from the mic file,
with the same 350 ms lead as live capture. If the model cannot load, it emits the warning
`echo_cancellation_unavailable` and transcribes the raw file. The core passes the system track file when it
transcribes the mic track file.

With `--speakers on`, the sidecar first runs the speaker model on the file and emits the `speakers` events
of the whole file, before the `words` event. If the model cannot load, it emits the warning
`speakers_unavailable` and transcribes the file without them. The core passes the option for the system
track file.

With `--key stdin`, `--pcm` and `--reference` are sealed files, and the sidecar reads the key command from
stdin first. If a sealed file does not open with the key, the sidecar emits the fatal error
`audio_unreadable` and exits with a non-zero code. If a sealed file ends in damage, the sidecar emits the
warning `audio_damaged` and transcribes the audio before the damage.

### `bircher-capture import`

```
bircher-capture import --file <audio file> --out <dir> --key stdin|none
```

Converts an audio file to the system track file of a meeting: `<dir>/system.pcm.enc` with `--key stdin`, or
`<dir>/system.pcm` with `--key none`. The file can be each type that macOS reads as audio (WAV, AIFF, CAF,
M4A, MP3, FLAC, and the audio of an MP4 file), with each sample rate and number of channels. The track has
the length of the file. The command makes `<dir>` if it is not there, opens no device and loads no model.
`transcribe --track system` then reads the track file as it reads a recording.

It emits `stopped` with the length of the audio and the path of the track file:

```json
{"type":"stopped","durationS":101.1,"files":{"system":"/…/system.pcm.enc"}}
```

If macOS cannot read the file as audio, the file has no audio, or a read fails in the middle of the file, it
emits the fatal error `audio_unreadable`, then `stopped` with no files, leaves no track file and exits with
a non-zero code. If it cannot write the track file, it emits the fatal error `io_error`.

### `bircher-capture speakers`

```
bircher-capture speakers --pcm <plain track file> [--pipeline streaming|offline] [--reference <speakers.json>]
                        [--collar <seconds>]
```

A development command. It runs the speaker model of `record` on a plain 16 kHz mono s16le file and prints
the same `speakers` events. With `--reference`, a JSON list of known turns
(`[{"speaker":"priya","start":1.0,"end":4.29}]`), the last event is the diarization error rate from
FluidAudio's scorer:

```json
{"type":"der","der":0.033,"missS":0,"falseAlarmS":2.64,"confusionS":0,"referenceSpeechS":79.14,"speakers":{"priya":0,"george":1,"michael":2}}
```

`der` is (miss + false alarm + confusion) / reference speech. `--collar` is the time around each reference
boundary that the scorer leaves out, 0.25 s without the option. `speakers` gives the model slot of each
reference speaker that got one.

`--pipeline offline` runs the offline Pyannote Community-1 pipeline of FluidAudio instead (a download of
21 MB on first use) and prints one `speakers` event for the whole file. No recording and no rebuild uses
that pipeline: the option exists to compare the two.

### `bircher-capture check`

Prints one `check` event that reports permissions and devices, then exits.

## Events

Every event has a `type` field. A consumer must ignore unknown fields. A consumer must log and skip an
unknown `type`.

### `started`

```json
{"type":"started","startedAtUnixMs":1764190000000,"sampleRate":16000,"tracks":["mic","system"],"model":"parakeet-ultra","audioDir":"/abs/dir","speakers":["system"]}
```

The first event of `record`. `startedAtUnixMs` is the wall-clock time of `t = 0`. `speakers` lists the
tracks that get `speakers` events. The core holds each committed word of such a track until the `speakers`
window that covers it arrives. A sidecar that does not send the field gets no such wait.

### `model`

```json
{"type":"model","state":"downloading","progress":0.42}
{"type":"model","state":"loading"}
{"type":"model","state":"ready","name":"parakeet-ultra"}
```

Capture does not wait for the model. Audio recorded before `ready` is transcribed after `ready`.

### `level`

```json
{"type":"level","t":12.3,"levels":{"mic":0.031,"system":0.204}}
```

RMS level per track, 0 to 1, about 10 times per second.

### `words`

```json
{"type":"words","track":"mic","committed":[{"w":"Hello","s":1.20,"e":1.45,"c":0.93}],"provisional":[{"w":"wor","s":1.50,"e":1.62,"c":0.51}]}
```

- `committed`: new final words for this track. Append them. A committed word never changes.
- `provisional`: the complete current hypothesis after the committed words. Replace the previous
  provisional words of this track with this list. It can be empty.
- `w` text, `s` start, `e` end, `c` confidence (0 to 1).
- After a silence, FluidAudio can read the last word again with another spelling ("15." and then "15th.")
  and append it. The sidecar drops that second reading: a new word that starts before the end of the last
  retained word, whose letters and digits begin the same way as that word's ("15" and "15th"), in a revision
  that reaches at most 5 frames (0.4 s) past the last retained token. Any other word stays, so a second
  reading in other words ("10%." and then "ten percent.") also stays.
- The last word before a silence can stay provisional until the track has more speech or the capture stops.
  FluidAudio keeps it below its stable boundary, and the sidecar does not commit unstable tokens.
- Word times run about 0.3 to 0.5 s early against the true onset (Parakeet TDT frame timing).

### `pause` and `resume`

```json
{"type":"pause","t":41.20,"reason":"private"}
{"type":"resume","t":63.05}
```

A span started or ended at session time `t` (see "Pause, resume and private spans").

### `speakers`

```json
{"type":"speakers","track":"system","start":12,"end":14,"spans":[{"speaker":0,"start":12,"end":12.96},{"speaker":2,"start":13.2,"end":14}]}
```

Who spoke on `track` from `start` to `end`, in session time. `speaker` is the output slot of the speaker
model, 0 to 3. It names one voice for this recording only. Rules:

- The windows of a track start at 0 and follow each other with no space between them. Each second of the
  track is in one window, so the spans of all windows are the whole answer. No event revises an earlier one.
- A span is inside its window. A speaker who talks across the end of a window has a span that ends at
  `end` and a span that starts the next window. A consumer joins two spans of one speaker that touch.
- Two spans of different speakers can overlap: both people spoke.
- A window is 2 s long, and the last window can be shorter. In the replay of a 109 s meeting, each event
  came 1.0 s after the end of its window. The first events came up to 10 s late, while the model loaded.
- A pause, a private span and a gap are zeros in the track, so the model hears silence there.

### `gap`

```json
{"type":"gap","track":"system","start":40.10,"end":41.35,"reason":"device_change"}
```

The track has no real audio between `start` and `end`. The file has zeros there. `reason` is one of
`device_change`, `dropout`, `unavailable`, `paused`, `private`. The last two are spans the user asked for.

### `sleep`

```json
{"type":"sleep","t":812.4,"sleptS":95.2,"ended":false}
```

The Mac slept at session time `t` for `sleptS` seconds of wall-clock time. Session time did not advance
during the sleep. `t` is the session time at which macOS announced the sleep. `sleptS` is the time for which
the session clock stood still: the time from the announcement to the wake on the clock that runs during a
sleep, minus the session time between them. `ended` is true when the sleep was longer than 300 s and the
sidecar ends the recording at `t`. Then `stopped.durationS` is `t`. See "Device changes and sleep".

### `warning`

```json
{"type":"warning","code":"system_audio_silent","message":"System audio has been digital silence for 15 s."}
```

The capture continues. Known codes: `system_audio_silent` (often a missing System Audio Recording permission),
`mic_silent`, `asr_lagging`, `echo_cancellation_unavailable`, `speakers_unavailable`, `audio_damaged`,
`mic_lost`, `system_lost`.

### `error`

```json
{"type":"error","code":"mic_permission_denied","message":"...","fatal":true}
```

When `fatal` is true, the process exits with a non-zero code. `stopped` follows the error, except after
`bad_arguments`, `bad_key`, `caller_refused` and `io_error`: those end the process before any audio exists. Known codes: `bad_arguments`, `bad_key`, `caller_refused`, `audio_unreadable`, `io_error`, `mic_permission_denied`,
`<track>_unavailable`, `asr_failed`, `transcribe_failed`.

### `stopped`

```json
{"type":"stopped","durationS":123.4,"files":{"mic":"/abs/dir/mic.pcm","system":"/abs/dir/system.pcm"}}
```

The last event. `files` names the files the sidecar wrote: `.pcm.enc` files when the audio is sealed.

### `scope`

```json
{"type":"scope","all":false,"apps":[{"bundleId":"us.zoom.xos","name":"zoom.us","running":true,"playing":true},{"bundleId":"com.google.Chrome","name":"Google Chrome","running":false,"playing":false}]}
```

What the system track holds now. `all` is true without `--system-apps`.

- With `--system-apps`: one entry for each selected app, in the order given. `running` is true when the app
  has at least one audio process. `playing` is true when one of its processes plays audio now
  (`kAudioProcessPropertyIsRunningOutput`). `name` is the app's display name, or the bundle ID when the app
  does not run.
- Without it: one entry for each app that plays audio now, so `running` is true for each. A process without
  a bundle ID, such as a command-line tool, is listed under its executable name with an empty `bundleId`.
- The list changes when an app starts or ends its audio processes, or starts or stops playing.

### `apps`

```json
{"type":"apps","apps":[{"bundleId":"us.zoom.xos","name":"zoom.us","playing":false},{"bundleId":"com.google.Chrome","name":"Google Chrome","playing":true}]}
```

The regular apps that run now (the apps with a Dock icon), and every other app that has an audio process.
Sorted by name. The sidecar's own app and the parent Bircher app (`app.bircher.notes`, `app.bircher.notes.dev`) are not listed.

### `mic`

```json
{"type":"mic","apps":[{"bundleId":"us.zoom.xos","name":"zoom.us"}]}
```

The regular apps (the apps with a Dock icon) that use a microphone now, sorted by name. An app is in the list
when one of its processes reads from an input device: its own process, a helper whose bundle ID starts with
the bundle ID of the app, or a process that macOS holds the app responsible for. Not in the list:

- the sidecar's own app and the parent Bircher app;
- a process without a bundle ID, as a command-line tool in a terminal;
- a service of macOS that is not an app, as `corespeechd`, which listens all the time for Siri;
- an app with a bundle ID that `--system-apps` does not accept.

### `calendar`

```json
{"type":"calendar","access":"granted","event":{"title":"Launch review","startMs":1772532000000,"endMs":1772533800000,"people":["Priya Shah","Omar"]}}
```

The only event of `bircher-capture calendar`. `access` is `granted`, `denied` or `not_asked`. Access to write
only is `denied`. `event` is there only with `granted` and an event: the event that runs now (with more than
one, the one that started last), else the first event that starts in the next 15 minutes. An event for the whole
day, a cancelled event, an event that the user declined and an event with no title are left out. The times are
Unix milliseconds. `people` has the names of the other people, at most 20, each one time, with no rooms.

### `check`

```json
{"type":"check","mic":"granted","systemAudio":"unknown","defaultInput":"MacBook Air Microphone","defaultOutput":"MacBook Air Speakers","models":{"parakeet-ultra":"cached"}}
```
