#!/usr/bin/env node
// Replays fixtures/capture-session.ndjson in real time so the core and UI run without a mic or a model.
// Speaks the same CLI and protocol as native/BircherCapture (docs/capture-protocol.md), pause and resume included.
// FAKE_CAPTURE_SPEED=4 replays four times faster.
// FAKE_CAPTURE_SLEEP=<t>+<sleptS> reports that the Mac slept at session time t for sleptS seconds, and each track gets
// a device_change gap for the restart. FAKE_CAPTURE_SLEEP=<t>+<sleptS>/ended ends the recording at the sleep instead.
// The fake does not wait for the sleep: session time stands still during a real one.
import { appendFileSync, readFileSync, mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { createInterface } from "node:readline";

const [command, ...rest] = process.argv.slice(2);
const arg = (name) => {
  const i = rest.indexOf(`--${name}`);
  return i >= 0 ? rest[i + 1] : undefined;
};
const speed = Number(process.env.FAKE_CAPTURE_SPEED ?? 1);
const sleepOption = process.env.FAKE_CAPTURE_SLEEP;
const sleepMatch = sleepOption?.match(/^(\d+(?:\.\d+)?)\+(\d+(?:\.\d+)?)(\/ended)?$/);
if (sleepOption && !sleepMatch) {
  process.stderr.write(`FAKE_CAPTURE_SLEEP must be <t>+<sleptS> or <t>+<sleptS>/ended, not ${JSON.stringify(sleepOption)}\n`);
  process.exit(2);
}
let sleep = sleepMatch && { t: Number(sleepMatch[1]), sleptS: Number(sleepMatch[2]), ended: Boolean(sleepMatch[3]) };
const fixture = readFileSync(new URL("../fixtures/capture-session.ndjson", import.meta.url), "utf8")
  .trim().split("\n").map((l) => JSON.parse(l));
const emit = (e) => process.stdout.write(JSON.stringify(e) + "\n");
const eventTime = (e, last) =>
  e.type === "level" ? e.t
  : e.type === "words" ? Math.max(last, ...[...e.committed, ...e.provisional].map((w) => w.e))
  : e.type === "gap" ? e.end
  : e.type === "stopped" ? 40
  : last;

if (command === "check") {
  emit({ type: "check", mic: "granted", systemAudio: "unknown", defaultInput: "Fake Microphone", defaultOutput: "Fake Speakers", models: { "parakeet-ultra": "cached" } });
  process.exit(0);
}

if (command === "calendar") {
  // FAKE_CAPTURE_CALENDAR is the answer as JSON. Without it, macOS "did not ask" and there is no event.
  // FAKE_CAPTURE_CALENDAR_LOG gets one line for each run, so a test sees if the core read the calendar.
  if (process.env.FAKE_CAPTURE_CALENDAR_LOG) {
    appendFileSync(process.env.FAKE_CAPTURE_CALENDAR_LOG, process.argv.slice(2).join(" ") + "\n");
  }
  const answer = JSON.parse(process.env.FAKE_CAPTURE_CALENDAR ?? '{"access":"not_asked"}');
  emit({ type: "calendar", ...answer });
  process.exit(0);
}

if (command === "apps") {
  emit({ type: "apps", apps: [
    { bundleId: "com.google.Chrome", name: "Google Chrome", playing: true },
    { bundleId: "com.microsoft.teams2", name: "Microsoft Teams", playing: false },
    { bundleId: "us.zoom.xos", name: "zoom.us", playing: false },
  ] });
  process.exit(0);
}

if (command === "mic") {
  // FAKE_CAPTURE_MIC is a JSON list of app lists. The fake emits one `mic` event for each list, 150 ms apart, and
  // then it runs until stdin ends, as the sidecar does. Without the variable no app uses a microphone.
  // FAKE_CAPTURE_MIC_LOG gets one line when the command starts and one when it ends.
  const log = (line) => process.env.FAKE_CAPTURE_MIC_LOG && appendFileSync(process.env.FAKE_CAPTURE_MIC_LOG, line + "\n");
  log("start");
  JSON.parse(process.env.FAKE_CAPTURE_MIC ?? "[[]]").forEach((apps, i) =>
    setTimeout(() => emit({ type: "mic", apps }), i * 150));
  await new Promise((done) => process.stdin.on("end", done).resume());
  log("end");
  process.exit(0);
}

if (command === "transcribe") {
  const track = arg("track");
  emit({ type: "model", state: "ready", name: "parakeet-ultra" });
  const all = fixture.filter((e) => e.type === "words" && e.track === track).flatMap((e) => e.committed);
  emit({ type: "words", track, committed: all, provisional: [] });
  emit({ type: "stopped", durationS: 40, files: {} });
  process.exit(0);
}

// `import`: a file that starts with "RIFF" is audio of 40 s. The track file holds the name of the source,
// not audio, and the key line from stdin, so a test can see that the core sent a key.
if (command === "import") {
  const source = readFileSync(arg("file"));
  if (source.subarray(0, 4).toString() !== "RIFF") {
    emit({ type: "error", code: "audio_unreadable", message: "macOS cannot read this file as audio", fatal: true });
    emit({ type: "stopped", durationS: 0, files: {} });
    process.exit(4);
  }
  const key = readFileSync(0, "utf8").split("\n")[0];
  mkdirSync(arg("out"), { recursive: true });
  const file = resolve(arg("out"), "system.pcm.enc");
  writeFileSync(file, `${arg("file")}\n${key}\n`);
  emit({ type: "stopped", durationS: 40, files: { system: file } });
  process.exit(0);
}

if (command !== "record") {
  process.stderr.write(`usage: fake-capture.mjs record (--out <dir> | --audio none) [--system-apps <id>,...] | transcribe --pcm <file> --track <t> | import --file <audio file> --out <dir> --key stdin | check | apps | mic | calendar [--ask on]\n`);
  process.exit(2);
}

// --audio none is memory-only: no folder and no file.
const memoryOnly = arg("audio") === "none";
const out = memoryOnly ? "" : resolve(arg("out") ?? ".");
// With --key the real sidecar writes sealed files. The fake writes empty files under the same names.
const audioFile = (t) => `${out}/${t}.${rest.includes("--key") ? "pcm.enc" : "pcm"}`;
const files = memoryOnly ? {} : { mic: audioFile("mic"), system: audioFile("system") };
if (!memoryOnly) {
  mkdirSync(out, { recursive: true });
  for (const file of Object.values(files)) writeFileSync(file, Buffer.alloc(0));
}
// No app runs in the fake, so a selected app is reported under its bundle ID, not running.
const systemApps = arg("system-apps")?.split(",");
const scope = systemApps
  ? { type: "scope", all: false, apps: systemApps.map((bundleId) => ({ bundleId, name: bundleId, running: false, playing: false })) }
  : { type: "scope", all: true, apps: [] };
const origin = Date.now();
const now = () => ((Date.now() - origin) * speed) / 1000;
const provisional = { mic: [], system: [] };
let stopping = false;

// How long a source takes to start again after a wake.
const RESTART_S = 0.3;

// The spans the user asked for, with the end of each track's silence. The open one ends at Infinity until resume
// or stop ends it. After a resume the mic stays silent for MIC_GUARD_S more.
const MIC_GUARD_S = 0.5;
const spans = [];
let open = null;
const inSpan = (track, s, e) =>
  [...spans, ...(open ? [{ start: open.start, end: { mic: Infinity, system: Infinity } }] : [])].some(
    (p) => e > p.start && s < p.end[track],
  );
const outside = (track, words) => words.filter((w) => !inSpan(track, w.s, w.e));

function endSpan(t, guard) {
  if (!open) return;
  const end = { mic: t + guard, system: t };
  for (const track of ["mic", "system"]) {
    emit({ type: "gap", track, start: open.start, end: end[track], reason: open.reason });
  }
  spans.push({ start: open.start, end });
  open = null;
}

function pause(reason) {
  if (reason !== "paused" && reason !== "private") {
    process.stderr.write(`ignoring pause with reason ${JSON.stringify(reason)}\n`);
    return;
  }
  if (open?.reason === reason) return;
  const t = now();
  endSpan(t, 0);
  open = { start: t, reason };
  emit({ type: "pause", t, reason });
}

function resume() {
  if (!open) return;
  const t = now();
  endSpan(t, MIC_GUARD_S);
  emit({ type: "resume", t });
}

function stop(t = now()) {
  if (stopping) return;
  stopping = true;
  endSpan(t, 0);
  for (const track of ["mic", "system"]) {
    if (provisional[track].length) emit({ type: "words", track, committed: provisional[track], provisional: [] });
  }
  emit({ type: "stopped", durationS: t, files });
  process.exit(0);
}

const waitUntil = async (t) => {
  const wait = origin + (t * 1000) / speed - Date.now();
  if (wait > 0) await new Promise((r) => setTimeout(r, wait));
};

// As the real sidecar: after the wake it emits `sleep`, then restarts both sources, or ends the recording at the sleep.
async function sleepAndWake() {
  const { t, sleptS, ended } = sleep;
  sleep = null;
  await waitUntil(t);
  if (stopping) return;
  emit({ type: "sleep", t, sleptS, ended });
  if (ended) return stop(t);
  for (const track of ["mic", "system"]) {
    emit({ type: "gap", track, start: t, end: t + RESTART_S, reason: "device_change" });
  }
}

createInterface({ input: process.stdin })
  .on("line", (line) => {
    let command;
    try { command = JSON.parse(line); } catch { return; }
    if (command?.cmd === "stop") stop();
    else if (command?.cmd === "pause") pause(command.reason);
    else if (command?.cmd === "resume") resume();
  })
  .on("close", stop);

let last = 0;
for (const e of fixture) {
  if (stopping) break;
  if (e.type === "stopped") break;
  const t = eventTime(e, last);
  last = t;
  if (sleep && sleep.t < t) await sleepAndWake();
  await waitUntil(t);
  if (stopping) break;
  if (e.type === "started") {
    emit({ ...e, startedAtUnixMs: origin, audioDir: out });
    emit(scope);
  } else if (e.type === "words") {
    provisional[e.track] = outside(e.track, e.provisional);
    emit({ ...e, committed: outside(e.track, e.committed), provisional: provisional[e.track] });
  } else if (e.type === "level") {
    const levels = Object.entries(e.levels).map(([track, v]) => [track, inSpan(track, e.t, e.t) ? 0 : v]);
    emit({ ...e, levels: Object.fromEntries(levels) });
  } else emit(e);
}
if (sleep && !stopping) await sleepAndWake();
// Fixture exhausted: keep "recording" silence until told to stop.
setInterval(() => emit({ type: "level", t: now(), levels: open ? { mic: 0, system: 0 } : { mic: 0.003, system: 0 } }), 500);
