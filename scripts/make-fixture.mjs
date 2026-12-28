// Generates fixtures/capture-session.ndjson: a 40 s two-track session in the capture protocol.
import { writeFileSync } from "node:fs";

const utterances = [
  { track: "system", at: 1.0, text: "Thanks for joining. Let's review the launch plan for the notes app." },
  { track: "mic", at: 6.2, text: "Sure. I think we should ship the capture work first." },
  { track: "system", at: 11.0, text: "Agreed. Priya suggested we move the beta to March fifteenth." },
  { track: "mic", at: 16.5, text: "Can someone send the revised proposal by Friday?" },
  { track: "system", at: 21.0, text: "I can draft it, but we have not decided who owns pricing." },
  { track: "mic", at: 27.0, text: "Let's leave pricing open and revisit it next week." },
  { track: "system", at: 32.0, text: "Okay. One blocker is the audio permission prompt on older Macs." },
];
const words = [];
for (const u of utterances) {
  let t = u.at;
  for (const w of u.text.split(" ")) {
    const dur = 0.12 + w.length * 0.035;
    words.push({ track: u.track, w, s: +t.toFixed(2), e: +(t + dur).toFixed(2), c: 0.9 });
    t += dur + 0.08;
  }
}
const events = [];
const push = (t, e) => events.push({ t, e });
push(0, { type: "started", startedAtUnixMs: 0, sampleRate: 16000, tracks: ["mic", "system"], model: "parakeet-ultra", audioDir: "" });
push(0, { type: "model", state: "loading" });
push(0.8, { type: "model", state: "ready", name: "parakeet-ultra" });
for (let t = 0.1; t < 40; t += 0.5) {
  const talking = (track) => words.some((w) => w.track === track && w.s <= t && t <= w.e + 0.3);
  push(+t.toFixed(1), { type: "level", t: +t.toFixed(1), levels: { mic: talking("mic") ? 0.18 : 0.004, system: talking("system") ? 0.22 : 0.0 } });
}
// Words become provisional when spoken and committed about 2 s later, like the sliding window.
for (const track of ["mic", "system"]) {
  const tw = words.filter((w) => w.track === track);
  for (let i = 0; i < tw.length; i++) {
    const committed = tw.filter((w) => w.e + 2.0 <= tw[i].e && !w.done);
    committed.forEach((w) => (w.done = true));
    const provisional = tw.slice(0, i + 1).filter((w) => !w.done);
    const strip = ({ w, s, e, c }) => ({ w, s, e, c });
    push(tw[i].e, { type: "words", track, committed: committed.map(strip), provisional: provisional.map(strip) });
  }
  const rest = tw.filter((w) => !w.done);
  rest.forEach((w) => (w.done = true));
  push(39.5, { type: "words", track, committed: rest.map(({ w, s, e, c }) => ({ w, s, e, c })), provisional: [] });
}
push(24.0, { type: "gap", track: "system", start: 23.4, end: 24.0, reason: "device_change" });
push(40, { type: "stopped", durationS: 40, files: { mic: "mic.pcm", system: "system.pcm" } });
events.sort((a, b) => a.t - b.t);
writeFileSync(new URL("../fixtures/capture-session.ndjson", import.meta.url), events.map(({ e }) => JSON.stringify(e)).join("\n") + "\n");
console.log(`${events.length} events, ${words.length} words`);
