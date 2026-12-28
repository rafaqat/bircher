# Bircher

A local meeting notepad for macOS. Bircher records your microphone and the meeting audio without a bot,
transcribes both on the device with Parakeet, and lets you type rough notes. Each note block links back to
the transcript passages that were spoken when you typed it. Nothing leaves the Mac. The database and the
audio files are encrypted on disk, and the key is in your login Keychain.

While a meeting records you can pause it or go off the record, and the transcript shows each such span.
You choose which apps the meeting audio comes from, and the meeting shows what it records.
For each recording you choose what the Mac keeps: encrypted audio for recovery, deleted after a number of
days, or no audio at all.

![A typed note highlights the transcript passages it links to. Dimmed "echo" rows are meeting audio that reached the mic.](docs/img/evidence-highlight.jpg)

Status, version 0.1.0: two-track capture, live and batch transcription, a recoverable transcript, and a
notepad with evidence links. The transcript shows who speaks on the meeting audio as Speaker A, B, C, and you
can give each speaker a name. A language model on the Mac writes the enhanced note and answers questions
about your meetings. The note has a template for each kind of meeting: Meeting, Talk or video, Stand-up and
One-to-one. You can import audio files as meetings, put meetings in folders, search all meetings, export a
meeting as Markdown, take the title of a new meeting from your calendar, get an offer to record when a call app starts to use the
microphone, and let other programs read your meetings through a local MCP server. Bircher transcribes English
only.

## Recording other people

Bircher records the people you talk to. In many places the law requires that they know about the recording,
or that they agree to it. Tell the people in the meeting before you record. You are responsible for how you
use the recordings and the transcripts.

## Layout

| Path | What it is |
|---|---|
| `native/BircherCapture` | Swift capture sidecar: Core Audio process tap + AVAudioEngine mic, shared clock, PCM files, FluidAudio Parakeet ASR |
| `native/KokoroANE` | ReadAloud's Kokoro text-to-speech package, copied unchanged (see `VENDORED_FROM` and `NOTICE`). Tests only |
| `native/BircherVoice` | `bircher-voice`, a test tool that speaks a sentence to a WAV file with KokoroANE. Not part of the app |
| `src-tauri` | Rust core (Tauri 2): meeting lifecycle, sidecar supervision, segmentation, SQLite, evidence links |
| `src` | React + TypeScript + Tiptap notepad |
| `docs/architecture.md` | Components, data model, core API |
| `docs/capture-protocol.md` | The NDJSON contract between the sidecar and the core |
| `docs/roadmap.md` | The stages after milestone 1, each unit with its check |
| `~/Library/Application Support/Bircher/Models` | The language model for the enhanced notes (7.66 GB), after you download it in the settings panel "Notes model" |
| `scripts/` | App build, sidecar build, fake sidecar, fixture generator, end-to-end sidecar check, a second implementation of the sealed audio format |

## Install the app

Requirements: macOS 14.2 or later on Apple Silicon, Xcode, Rust, Node, pnpm.

```bash
pnpm install
```

```bash
scripts/build-app.sh --install
```

The script builds the sidecar, the UI and the core, signs `Bircher.app` and copies it to `/Applications`.
Without `--install` the app stays in `src-tauri/target/release/bundle/macos`. At the first recording, macOS
asks for the microphone and for system audio recording. Allow both.

### Try a new build beside the app that you use

```bash
scripts/build-app.sh --dev --install
```

This builds and installs `Bircher Dev.app`. It is the same program with its own identity:

| | Bircher | Bircher Dev |
|---|---|---|
| Bundle identifier | `app.bircher.notes` | `app.bircher.notes.dev` |
| Data folder | `~/Library/Application Support/Bircher` | `~/Library/Application Support/Bircher Dev` |
| Keychain item (service) | `app.bircher.notes` | `app.bircher.notes.dev` |
| Log | `~/Library/Logs/app.bircher.notes/Bircher.log` | `~/Library/Logs/app.bircher.notes.dev/Bircher Dev.log` |

Bircher Dev cannot open the meetings of Bircher, and its installation does not replace `Bircher.app`. macOS
asks Bircher Dev for its own permissions. The two apps use the same model files in
`~/Library/Application Support/Bircher/Models`, so Bircher Dev does not download them again. A debug build
(`pnpm tauri dev`) is also Bircher Dev. The script installs an app only when the program in it and its
`Info.plist` name the identifier that you asked for.

The repository holds no model files. The app downloads each model the first time it needs it:

| Model | When | Size | Memory the Mac needs |
|---|---|---|---|
| Speech (Parakeet Ultra) | The first recording | About 650 MB | |
| Speakers (Sortformer) | The first recording | 235 MB | |
| Echo (LocalVQE) | The first recording with both tracks | About 19 MB | |
| Notes (Gemma 4 12B) | When you start the download in "Notes model" | 7.66 GB | 16 GB |
| Search (Qwen3-Embedding 0.6B) | When you start the download in "Search model" | 639 MB | 8 GB |

The build itself downloads the pinned llama.cpp server (`scripts/fetch-llama.sh`) and the dependencies of
the three package managers.

The script signs with the first Developer ID Application certificate in your Keychain, then with the first
Apple Development certificate. Set `BIRCHER_SIGN_IDENTITY` to use another one. macOS ties the two permissions
and the Keychain item to the signature, so a certificate keeps them across rebuilds. Without a certificate
the script signs ad hoc, and macOS asks again after every rebuild.

## Build and run for development

The end-to-end checks need macOS 15 for `bircher-voice`, and `verify-sidecar.py` needs the Python
`cryptography` package.

```bash
scripts/build-sidecar.sh
```

```bash
pnpm install
```

```bash
BIRCHER_CAPTURE_DISCLAIM=1 pnpm tauri dev
```

`BIRCHER_CAPTURE_DISCLAIM=1` makes macOS ask for microphone and system-audio permission for `bircher-capture`
itself. An unbundled dev build has no usage descriptions of its own, and without permission a process tap
records silence instead of failing. The first recording downloads Parakeet Ultra (about 650 MB) from
`FluidInference/parakeet-ultra-coreml`, and the speaker model (Sortformer, 235 MB) from
`FluidInference/diar-streaming-sortformer-coreml`, into `~/Library/Application Support/FluidAudio/Models`.

The first start creates the database key in your login Keychain (service `app.bircher.notes`, or
`app.bircher.notes.dev` for Bircher Dev). An unsigned
development build gets a new code identity with every rebuild, so after a rebuild macOS asks for your login
password before the app can read the key. To avoid that, a debug build can keep the key of a separate data
folder in a file:

```bash
BIRCHER_DATA_DIR=$PWD/.dev-data BIRCHER_KEY_FILE=$PWD/.dev-data/key BIRCHER_CAPTURE_DISCLAIM=1 pnpm tauri dev
```

`BIRCHER_KEY_FILE` works only together with `BIRCHER_DATA_DIR`, and release builds ignore it. The key in the
Keychain has no second copy: if the login Keychain is reset, the meetings cannot be opened.

To run the app without a microphone or a model, replay the recorded fixture:

```bash
BIRCHER_CAPTURE_BIN=$PWD/scripts/fake-capture.mjs pnpm tauri dev
```

Only a debug build reads `BIRCHER_CAPTURE_BIN`. The installed app runs only the sidecar inside its bundle,
so no other program can use its microphone and system-audio permission.

## Verify

```bash
swift test --package-path native/BircherCapture
```

```bash
pnpm test
```

```bash
python3 scripts/verify-sidecar.py
```

```bash
cargo test --manifest-path src-tauri/Cargo.toml
```

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test real_sidecar -- --ignored
```

`verify-sidecar.py` speaks two tracks with Kokoro voices, streams them through the real sidecar and ASR, and
asserts the exact words and their timing on both tracks. It seals the audio with a random key and opens the
files with `scripts/sealed_audio.py`, a second implementation of the format. It also speaks a meeting with
three remote voices (`scripts/make-speaker-audio.py`) and checks that the diarization error rate stays at or
below 10%, and that a recording gives the same speaker turns as the `speakers` command. It converts WAV and
M4A files with the `import` command and checks the track files. `real_sidecar` runs the Rust core against the real
sidecar with a spoken echo scenario, once with echo cancellation and once without. It also imports an audio
file and checks the transcript of the meeting. It also checks that the
meeting folder holds only sealed audio and that a rebuild reads it, and that each segment of the three-voice
meeting has the speaker slot of its voice, live and after a rebuild. Neither needs
permissions. Both need the cached Parakeet and Sortformer models. `real_sidecar` also needs the LocalVQE
model.

`scripts/fetch-llama.sh` puts the pinned llama.cpp server into `src-tauri/binaries/llama`
(`build-app.sh` runs it). With those files and the notes model on disk, this command gives the recorded
fixture and a transcript of 14,000 tokens to the real model. It takes about 3 minutes and 8 GB of memory:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test real_llm -- --ignored --nocapture
```

This command gives the labelled meetings in `fixtures/facts/` to the real model and prints precision and
recall of the fact extraction. It takes about 20 minutes. `BIRCHER_FACTS_ONLY=standup,vendor` runs a subset:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test real_facts -- --ignored --nocapture
```

This command prints the note that one template gives for one meeting file, with the real model. It takes one
to six minutes. The template ids are `meeting`, `talk`, `standup` and `one_to_one`:

```bash
BIRCHER_TEMPLATE=talk BIRCHER_TEMPLATE_FILE=fixtures/templates/talk.txt \
  cargo test --manifest-path src-tauri/Cargo.toml --test real_templates -- --ignored --nocapture
```

This command gives a synthetic meeting of two hours to the real model. It prints the time, the answer size,
the memory of the model server, the heat state and the battery charge for each part. It takes about 75
minutes. `BIRCHER_LONG_MEETING_MINUTES=30` gives a shorter meeting:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test long_meeting a_two_hour -- --ignored --nocapture
```

This command starts a recording while the real model works on a note. It prints how fast the model server
and its memory are gone. It takes about 10 minutes. Do not run it at the same time as the command before:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test long_meeting a_recording_ends_the_real -- --ignored --nocapture
```

This command runs the labelled search queries in `fixtures/search/queries.tsv` and prints how many find their
line (see "Search" in `docs/architecture.md`):

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test search the_labelled -- --nocapture
```

This command runs the same queries with the search model. It needs the model file in the models folder
(download it in "Search model", or set `BIRCHER_MODELS_DIR` to another folder that has it). It takes about 10 s:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test search the_labelled_queries_find_their_lines_with -- --ignored --nocapture
```

This command asks the notes model the labelled questions in `fixtures/chat/questions.tsv` and prints each
answer with its checks (see "Meeting chat" in `docs/architecture.md`). It needs the notes model and the search
model in the models folder. It takes 10 to 20 minutes. `BIRCHER_CHAT_QUESTIONS=3,18` asks only these rows:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test chat the_labelled_questions -- --ignored --nocapture
```

This command prints the time of a search over 100 meetings. `BIRCHER_SEARCH_MEETINGS` gives another number:

```bash
cargo test --manifest-path src-tauri/Cargo.toml --test search the_time_of -- --ignored --nocapture
```

To see the enhanced note in the app window without a recording, start a debug build with the stand-in for the
capture and the real model worker, then record a meeting and choose "Enhanced":

```bash
BIRCHER_DATA_DIR=$PWD/.dev-data BIRCHER_KEY_FILE=$PWD/.dev-data/key \
  BIRCHER_CAPTURE_BIN=$PWD/scripts/fake-capture.mjs \
  BIRCHER_LLAMA_BIN=$PWD/src-tauri/binaries/llama/llama-server pnpm tauri dev
```

`real_sidecar` replays audio in real time and runs eight sidecars at the same time. On a Mac under heavy load
(a load average above 16) it failed in 3 of 5 runs: a first sentence came out wrong, or a stop was late. With
a load average of 3 it passed in each run. With eight sidecars and a load average of 4, three tests failed
in one run for the same reason, and all eight passed with `--test-threads=1`. Run it again on a quiet Mac,
or add `--test-threads=1`.

Both checks speak through `scripts/testvoice.py`, which builds `bircher-voice` and runs it. Kokoro renders the
same bytes every run. The first run downloads the pinned Kokoro model (95 MB, SHA-256 checked) into
`~/Library/Application Support/Bircher/Models/kokoro-ane`. Set `BIRCHER_VOICE_MODELS` to use another folder.
To test the copied package itself:

```bash
KOKORO_ANE_ASSETS="$HOME/Library/Application Support/Bircher/Models/kokoro-ane" swift test --package-path native/KokoroANE
```

To work on the UI in a browser, run `pnpm dev` and open `http://localhost:1420/?mock`. It serves
`fixtures/meeting-detail.json`, a meeting recorded by `real_sidecar` (`BIRCHER_FIXTURE_OUT=fixtures/meeting-detail.json`).

## Known limits

- Echo cancellation was checked on the speakers of one MacBook Air at 81% to 88% volume, with speech as
  the meeting audio. With nobody speaking, the "You" track had no words, live and after a rebuild. The
  sentence of a user was checked only as a recorded voice mixed into those microphone files, from the level
  of the echo down to 24 dB below it. A person who speaks over the meeting audio, music, other speakers and
  a Bluetooth speaker are not checked.
- At the start of system audio, the "You" transcript can wait up to 4 s one time, while the sidecar measures
  the path from the speakers to the microphone.
- The system tap takes 0.15 to 3.8 s to deliver its first audio. The sidecar reports that as an
  `unavailable` gap.
- In an app built with a certificate, macOS starts the sidecar only for the app, so the sidecar inside
  `Bircher.app` does not run from a terminal. An app with an ad hoc signature has weaker checks (see "Sidecar
  trust" in `docs/architecture.md`). `scripts/build-app.sh` needs a network connection for the signature
  timestamp.
- Live words commit about 3 s after they are spoken (`--asr-chunk 4`). The last word before a silence stays
  provisional until the next speech on that track or the end of the capture.
- Kept audio is deleted 7 days after a meeting ended, unless you change "Delete audio after" in the audio
  settings. The rule also applies to meetings that already exist: the first start after an upgrade deletes
  the audio of every meeting that ended more than 7 days ago.
- An imported audio file is one track. Its transcript has speaker labels and no "You" lines, and Bircher
  removes no echo from it.
- The recording mode choice, the audio state line and the audio settings are checked in the browser mock
  (`/?mock`), not in the app window.
- During a pause or an off-the-record span, the devices keep running and the sidecar discards the audio, so
  the macOS microphone indicator stays on. After you resume, the mic stays silent for 0.5 s more, so that a
  slow microphone and the room echo of the span cannot leak into the recording. A passage cannot be marked
  private after it was recorded.
- The pause controls and the always-visible recording state are checked in the browser mock, not in the app
  window. The mock takes `/?mock&state=draft&meetings=2`, `/?mock&pause=private` and `/?mock&gaps=spans`.
- "Meeting audio from" with a list of apps is checked with unit tests, replayed audio and the browser
  mock. A live tap of selected apps has not run yet, because it needs the system-audio permission. If you
  pick a browser, the recording holds all of its tabs. The scope stays fixed while a meeting records. FaceTime
  may play call audio through the system process `com.apple.avconferenced`; that is not checked.
- A device change and a sleep are checked with replayed faults and by hand. A sleep of more than 5 minutes
  ends the recording.
- The database key has no second copy. If the login Keychain is reset or lost, the meetings cannot be
  opened. A restored backup of the data folder needs the Keychain item too.
- When the app cannot open the data folder (no key, a wrong key, a second running copy), a dialog gives the
  reason and the app quits. The details are in `~/Library/Logs/app.bircher.notes/Bircher.log`.
- The templates "Talk or video", "Stand-up" and "One-to-one" are read on one or two meetings each with the
  real model, not measured against labels (see "Note templates" in `docs/architecture.md`). The template
  choice is checked in the browser mock.
- The signed app is checked with live devices for one recording, its live transcript and one rebuild. A
  note typed in the app window, the pause controls and the audio settings are not checked there yet.
- The app is not notarized. A copy on another Mac needs "Open Anyway" in System Settings.
  `scripts/notarize.sh` sends the built app to the notary service of Apple and puts the ticket in the app. It
  needs the credentials of an Apple Developer account. The script is not run yet with real credentials.
- Encryption protects copies of the files. It does not protect against a program that runs as you. The
  start time in `capture.json`, the folder names and the file sizes stay plain.
- The Keychain path is tested with a test item, not in the running app. Sealed audio is tested with replayed
  audio, not with live devices.

## Contribute

Read `CONTRIBUTING.md` before you send a change. Report a security problem as `SECURITY.md` says, not in a
public issue.

## Licence

Copyright (C) 2026 the Bircher authors.

Bircher is free software: you can redistribute it and modify it under the terms of the GNU Affero General
Public License, version 3 only, as published by the Free Software Foundation. Bircher comes with no warranty.
The full text is in `LICENSE`. In short: if you give a changed Bircher to other people, or let them use it
over a network, you must give them your source code under the same licence.

`native/KokoroANE` is a copy of code from FluidAudio and keeps the Apache License 2.0 (see its `NOTICE` and
`LICENSE-FluidAudio`).

Bircher uses these parts from other people. The model licences are those on the model pages on
25 December 2026. Read the model page before you use a model for something other than Bircher.

| Part | Source | Licence |
|---|---|---|
| FluidAudio (speech, speakers, echo) | `FluidInference/FluidAudio` | Apache-2.0 |
| llama.cpp server, a separate program in the app | `ggml-org/llama.cpp` | MIT |
| SQLCipher, through `rusqlite` | Zetetic | BSD-style |
| Tauri, Tiptap, React, and the other crates and packages | See `src-tauri/Cargo.lock` and `pnpm-lock.yaml` | Mostly MIT or Apache-2.0. Five crates have MPL-2.0 |
| Speech model Parakeet Ultra | `FluidInference/parakeet-ultra-coreml`, from `moondream/parakeet-ultra` | CC BY 4.0 |
| Speaker model Sortformer | `FluidInference/diar-streaming-sortformer-coreml`, from `nvidia/diar_streaming_sortformer_4spk-v2.1` | The Core ML page says CC BY 4.0. The NVIDIA page says NVIDIA Open Model License |
| Echo model LocalVQE | `FluidInference/localvqe-coreml`, from `LocalAI-io/LocalVQE` | Apache-2.0 |
| Notes model Gemma 4 12B | `bartowski/gemma-4-12B-it-GGUF`, from `google/gemma-4-12B-it` | Apache-2.0 |
| Search model Qwen3-Embedding 0.6B | `Qwen/Qwen3-Embedding-0.6B-GGUF` | Apache-2.0 |
| Test voice Kokoro, tests only | `FluidInference/kokoro-82m-coreml` | Apache-2.0 |
