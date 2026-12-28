#!/usr/bin/env python3
"""End-to-end check of the capture sidecar without devices or permissions.

Speaks two tracks with Kokoro (scripts/testvoice.py) at known offsets, streams them through
`bircher-capture record --replay-*` (same timeline, file and ASR code as live capture), and asserts the committed
words, their timing, the file alignment, and the protocol shape. The audio is sealed with a random key, as the
core does it, and scripts/sealed_audio.py opens the files (it needs the Python `cryptography` package).
Then it replays device faults (`--replay-fault`) and asserts the gaps, the warnings and the words around them.
Exits non-zero on the first failed assertion.

Usage: scripts/verify-sidecar.py [--bin native/BircherCapture/.build/release/bircher-capture] [--speed 4]
"""
import argparse
import array
import json
import os
import secrets
import subprocess
import sys
import tempfile
import threading
import wave

from sealed_audio import open_sealed
from testvoice import speak

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RATE = 16000
EVENT_TYPES = {"started", "model", "level", "words", "gap", "warning", "error", "stopped", "scope", "speakers"}
# The limit for the diarization error rate of the three-voice meeting, with a collar of 0.25 s.
DER_LIMIT = 0.10
ASSERTION = 'PreventUserIdleSystemSleep named: "Bircher is recording a meeting"'


def write_track(path, parts):
    with wave.open(path, "wb") as f:
        f.setnchannels(1)
        f.setsampwidth(2)
        f.setframerate(RATE)
        f.writeframes(b"".join(parts))
    return len(b"".join(parts)) / 2 / RATE


def silence(seconds):
    return b"\x00\x00" * int(RATE * seconds)


def check(condition, message):
    print(("PASS " if condition else "FAIL ") + message)
    if not condition:
        sys.exit(1)


def holds_assertion(pid):
    listing = subprocess.run(["pmset", "-g", "assertions"], capture_output=True, text=True).stdout
    return any(f"pid {pid}(" in line and ASSERTION in line for line in listing.splitlines())


def record(binary, options, stop_after, while_running=None):
    """Runs one replay recording to its stop. Returns the exit code, the events and the audio key."""
    process = subprocess.Popen(
        [binary, "record", "--key", "stdin"] + options,
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    key = secrets.token_bytes(32)
    process.stdin.write(json.dumps({"cmd": "key", "key": key.hex()}) + "\n")
    process.stdin.flush()

    def send_stop():
        process.stdin.write('{"cmd":"stop"}\n')
        process.stdin.flush()

    threading.Timer(stop_after, send_stop).start()
    if while_running:
        threading.Timer(1.5, while_running, [process.pid]).start()
    events = [json.loads(line) for line in process.stdout if line.strip()]
    process.wait()
    return process.returncode, events, key


def committed(events):
    words = {"mic": [], "system": []}
    for e in events:
        if e["type"] == "words":
            words[e["track"]] += e["committed"]
    return words, {track: " ".join(w["w"] for w in ws) for track, ws in words.items()}


def open_track(out, track, key):
    with open(os.path.join(out, f"{track}.pcm.enc"), "rb") as f:
        return open_sealed(key, f.read())


def check_onset(words, track, word, expected, nth=0):
    got = [w["s"] for w in words[track] if w["w"] == word][nth]
    check(expected - 0.8 <= got <= expected + 0.3, f"{track} '{word}' starts at {got:.2f}s, spoken at {expected:.2f}s")


def check_gaps(events, expected):
    """`expected` holds one (track, reason, start, earliest end, latest end) for each gap event."""
    gaps = sorted((e["track"], e["start"], e["end"], e["reason"]) for e in events if e["type"] == "gap")
    check(len(gaps) == len(expected), f"{len(expected)} gap events: {gaps}")
    for (track, start, end, reason), (want_track, want_reason, want_start, earliest, latest) in zip(gaps, sorted(expected)):
        check((track, reason) == (want_track, want_reason) and abs(start - want_start) <= 0.02
              and earliest - 0.02 <= end <= latest + 0.02,
              f"{track} {reason} gap {start:.3f}s to {end:.3f}s, expected {want_start:.3f}s to "
              + (f"{earliest:.3f}s" if earliest == latest else f"{earliest:.3f}-{latest:.3f}s"))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", default=os.path.join(ROOT, "native/BircherCapture/.build/release/bircher-capture"))
    parser.add_argument("--speed", type=float, default=4)
    args = parser.parse_args()

    work = tempfile.mkdtemp(prefix="bircher-verify-")
    a = speak(work, "a", "af_heart", "Priya suggested we move the beta to March fifteenth.")
    b = speak(work, "b", "af_heart", "We have not decided who owns pricing.")
    c = speak(work, "c", "bm_daniel", "Can someone send the revised proposal by Friday?")
    them_second = 2.0 + len(a) / 2 / RATE + 1.5
    write_track(os.path.join(work, "them.wav"), [silence(2.0), a, silence(1.5), b, silence(3.0)])
    write_track(os.path.join(work, "you.wav"), [silence(6.0), c, silence(6.0)])
    duration = 6.0 + len(c) / 2 / RATE + 6.0

    out = os.path.join(work, "session")
    held = []
    returncode, events, key = record(
        args.bin,
        ["--out", out, "--replay-speed", str(args.speed),
         "--replay-mic", os.path.join(work, "you.wav"), "--replay-system", os.path.join(work, "them.wav")],
        duration / args.speed + 8, while_running=lambda pid: held.append((pid, holds_assertion(pid))))

    types = [e["type"] for e in events]
    check(returncode == 0, f"sidecar exited with 0 (got {returncode})")
    check(types[0] == "started" and types[-1] == "stopped", "first event is started, last is stopped")
    check(all(t in EVENT_TYPES for t in types), "every event type is in the protocol")
    check(not any(e["type"] == "error" for e in events), "no error events")

    words, text = committed(events)
    check(text["system"] == "Priya suggested we move the beta to March 15. We have not decided who owns pricing.",
          f"system text: {text['system']!r}")
    check(text["mic"] == "Can someone send the revised proposal by Friday?", f"mic text: {text['mic']!r}")

    for track, word, expected in [("system", "Priya", 2.0), ("system", "We", them_second), ("mic", "Can", 6.0)]:
        check_onset(words, track, word, expected)

    check(sorted(os.listdir(out)) == ["capture.json", "mic.pcm.enc", "system.pcm.enc"],
          f"the session folder holds only sealed audio: {sorted(os.listdir(out))}")
    sizes = {}
    for track in ("mic", "system"):
        pcm, damaged = open_track(out, track, key)
        check(not damaged, f"{track}.pcm.enc opens complete with the key")
        sizes[track] = len(pcm) / 2 / RATE
    check(abs(sizes["mic"] - (6.0 + len(c) / 2 / RATE + 6.0)) < 0.2, f"mic.pcm.enc holds {sizes['mic']:.2f}s")

    check(held == [(held[0][0], True)], "pmset lists the idle sleep assertion of the sidecar while it records")
    check(not holds_assertion(held[0][0]), "the assertion is gone after the sidecar exits")

    verify_device_change(args.bin, work, a, b, c)
    verify_stall_and_dead(args.bin, work, a, b, c)
    verify_trailing_gaps(args.bin, work)
    verify_speakers(args.bin, work)
    verify_import(args.bin, work)
    verify_bad_faults(args.bin, work)
    print(f"ok: {len(events)} events in the first run, work dir {work}")


def verify_device_change(binary, work, a, b, c):
    """A device change on each track. The system change loses the first of two equal sentences. The mic change
    loses half a second of silence and continues at 24 kHz."""
    la, lb, lc = (len(x) / 2 / RATE for x in (a, b, c))
    lost_from = 2.0 + la + 1.0
    lost = 0.5 + lb + 1.0
    second_b = lost_from + lost + 0.5
    them = write_track(os.path.join(work, "them-change.wav"),
                       [silence(2.0), a, silence(1.5), b, silence(1.5), b, silence(3.0)])
    mic_lost_from = 1.0 + lc + 0.5
    second_c = mic_lost_from + 0.5 + 0.5
    you = write_track(os.path.join(work, "you-change.wav"), [silence(1.0), c, silence(1.5), c, silence(6.0)])

    out = os.path.join(work, "session-change")
    faults = f"system:change@{lost_from:.3f}+{lost:.3f},mic:change@{mic_lost_from:.3f}+0.5/24000"
    print(f"device change: --replay-fault {faults}")
    returncode, events, key = record(
        binary,
        ["--out", out, "--replay-speed", "4", "--replay-fault", faults,
         "--replay-mic", os.path.join(work, "you-change.wav"), "--replay-system", os.path.join(work, "them-change.wav")],
        max(them, you) / 4 + 8)
    check(returncode == 0 and events[-1]["type"] == "stopped", "the recording with device changes stops with exit code 0")
    check(not any(e["type"] in ("error", "warning") for e in events), "a device change that restarts is no error and no warning")
    check_gaps(events, [
        ("mic", "device_change", mic_lost_from, mic_lost_from + 0.5, mic_lost_from + 0.5),
        ("system", "device_change", lost_from, lost_from + lost, lost_from + lost),
    ])

    words, text = committed(events)
    check(text["system"] == "Priya suggested we move the beta to March 15. We have not decided who owns pricing.",
          f"system text without the lost sentence: {text['system']!r}")
    check_onset(words, "system", "Priya", 2.0)
    check_onset(words, "system", "We", second_b)
    check(text["mic"] == "Can someone send the revised proposal by Friday? Can someone send the revised proposal by Friday?",
          f"mic text across the change to 24 kHz: {text['mic']!r}")
    check_onset(words, "mic", "Can", 1.0)
    check_onset(words, "mic", "Can", second_c, nth=1)

    pcm, damaged = open_track(out, "system", key)
    check(not damaged and abs(len(pcm) / 2 / RATE - them) < 0.05,
          f"system.pcm.enc keeps its timeline: {len(pcm) / 2 / RATE:.2f}s of {them:.2f}s")

    def span(start, end):
        return pcm[int(start * RATE) * 2:int(end * RATE) * 2]

    check(not any(span(lost_from + 0.02, lost_from + lost - 0.02)), "the lost sentence is zeros in system.pcm.enc")
    check(any(span(second_b, second_b + lb)), "the sentence after the change is in system.pcm.enc")
    pcm, damaged = open_track(out, "mic", key)
    check(not damaged and abs(len(pcm) / 2 / RATE - you) < 0.05,
          f"mic.pcm.enc keeps its timeline across the rate change: {len(pcm) / 2 / RATE:.2f}s of {you:.2f}s")


def verify_stall_and_dead(binary, work, a, b, c):
    """At speed 1, because the watchdog runs on the session clock. The system source stalls in a silence and the
    watchdog restarts it. The mic source dies after its sentence."""
    la, lc = len(a) / 2 / RATE, len(c) / 2 / RATE
    stall = 2.0 + la + 0.775
    second = 2.0 + la + 4.0
    dead = 1.0 + lc + 0.65
    write_track(os.path.join(work, "them-stall.wav"), [silence(2.0), a, silence(4.0), b, silence(4.0)])
    write_track(os.path.join(work, "you-dead.wav"), [silence(1.0), c, silence(11.0)])

    out = os.path.join(work, "session-stall")
    faults = f"system:stall@{stall:.3f},mic:dead@{dead:.3f}"
    print(f"stall and dead: --replay-fault {faults}")
    returncode, events, key = record(
        binary,
        ["--out", out, "--replay-fault", faults,
         "--replay-mic", os.path.join(work, "you-dead.wav"), "--replay-system", os.path.join(work, "them-stall.wav")],
        second + len(b) / 2 / RATE + 1.8)
    stopped = events[-1]
    check(returncode == 0 and stopped["type"] == "stopped", "the recording with a stall and a dead source stops with exit code 0")
    check(not any(e["type"] == "error" for e in events), "a lost source is no error")
    warnings = [e["code"] for e in events if e["type"] == "warning"]
    check(warnings == ["mic_lost"], f"the dead mic warns once and the stalled system track never: {warnings}")
    # The watchdog restarts a source 2.0 s after its last callback and looks every 0.1 s. The upper limit
    # leaves 0.2 s for a busy machine.
    check_gaps(events, [
        ("mic", "device_change", dead, stopped["durationS"], stopped["durationS"]),
        ("system", "device_change", stall, stall + 2.0, stall + 2.3),
    ])
    check(stopped["durationS"] - dead > 6, f"the mic was dead for {stopped['durationS'] - dead:.1f}s, at least 3 failed restarts")

    words, text = committed(events)
    check(text["system"] == "Priya suggested we move the beta to March 15. We have not decided who owns pricing.",
          f"system text around the stall: {text['system']!r}")
    check_onset(words, "system", "We", second)
    check(text["mic"] == "Can someone send the revised proposal by Friday?", f"mic text before it died: {text['mic']!r}")
    pcm, damaged = open_track(out, "mic", key)
    check(not damaged and abs(len(pcm) / 2 / RATE - dead) < 0.02,
          f"mic.pcm.enc ends where the mic died, with no zeros to the stop: {len(pcm) / 2 / RATE:.2f}s")


def verify_trailing_gaps(binary, work):
    """A mic that never delivers and a system file that ends 1 s before the stop."""
    write_track(os.path.join(work, "short.wav"), [silence(2.0)])
    returncode, events, _ = record(
        binary,
        ["--out", os.path.join(work, "session-trailing"), "--model", "none", "--replay-fault", "mic:dead@0",
         "--replay-mic", os.path.join(work, "short.wav"), "--replay-system", os.path.join(work, "short.wav")],
        3.0)
    stopped = events[-1]
    check(returncode == 0 and stopped["type"] == "stopped", "the recording with a mic that never delivers stops with exit code 0")
    check(not any(e["type"] in ("error", "warning") for e in events), "a track without audio is no error and no warning")
    check_gaps(events, [
        ("mic", "unavailable", 0, stopped["durationS"], stopped["durationS"]),
        ("system", "dropout", 2.0, stopped["durationS"], stopped["durationS"]),
    ])


def speaker_turns(events):
    """The spans of all `speakers` events, with spans of one speaker that touch joined into one."""
    turns = []
    for event in events:
        if event["type"] != "speakers":
            continue
        for span in event["spans"]:
            before = next((t for t in turns if t[0] == span["speaker"] and abs(t[2] - span["start"]) < 0.0005), None)
            if before:
                before[2] = span["end"]
            else:
                turns.append([span["speaker"], span["start"], span["end"]])
    return sorted(turns, key=lambda t: (t[1], t[0]))


def verify_speakers(binary, work):
    """Three remote voices on the system track: the error rate against the known turns, then the same answer
    from a recording."""
    meeting = os.path.join(work, "speakers")
    subprocess.run([sys.executable, os.path.join(ROOT, "scripts/make-speaker-audio.py"), meeting],
                   check=True, stdout=subprocess.DEVNULL)
    run = subprocess.run(
        [binary, "speakers", "--pcm", os.path.join(meeting, "system.pcm"),
         "--reference", os.path.join(meeting, "speakers.json")],
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=600)
    from_file = [json.loads(line) for line in run.stdout.splitlines() if line.strip()]
    score = from_file[-1] if from_file else {}
    check(run.returncode == 0 and score.get("type") == "der", "the speakers command ends with a der event")
    check(score["der"] <= DER_LIMIT,
          f"three voices: diarization error rate {score['der']:.3f} is not above {DER_LIMIT} "
          f"(miss {score['missS']} s, false alarm {score['falseAlarmS']} s, confusion {score['confusionS']} s "
          f"of {score['referenceSpeechS']} s)")
    check(sorted(score["speakers"]) == ["george", "michael", "priya"] and len(set(score["speakers"].values())) == 3,
          f"each of the three voices has its own speaker slot: {score['speakers']}")

    with wave.open(os.path.join(meeting, "system.wav")) as f:
        duration = f.getnframes() / RATE
    returncode, events, _ = record(
        binary,
        ["--out", os.path.join(work, "session-speakers"), "--tracks", "system", "--replay-speed", "4",
         "--replay-system", os.path.join(meeting, "system.wav")],
        duration / 4 + 8)
    windows = [e for e in events if e["type"] == "speakers"]
    check(returncode == 0 and not any(e["type"] in ("error", "warning") for e in events),
          "the recording with three voices has no error and no warning")
    check(events[0].get("speakers") == ["system"], "started names system as the track with speakers events")
    check(windows and windows[0]["start"] == 0 and all(e["track"] == "system" for e in windows)
          and all(a["end"] == b["start"] for a, b in zip(windows, windows[1:])),
          f"{len(windows)} speakers windows start at 0 s and follow each other with no space between them")
    check(all(e["start"] <= s["start"] < s["end"] <= e["end"] for e in windows for s in e["spans"]),
          "each span is inside its window")
    # The replay source and the file reader scale the samples differently in the last bit, so a turn can move
    # by one model frame of 0.08 s. The recording goes on in silence after the file, so the end of a turn
    # counts only well before that.
    live, known = speaker_turns(events), speaker_turns(from_file)
    check(len(live) == len(known)
          and all(a[0] == b[0] and abs(a[1] - b[1]) < 0.1 and (abs(a[2] - b[2]) < 0.1 or b[2] > duration - 3)
                  for a, b in zip(live, known)),
          f"the recording gives the {len(known)} speaker turns of the speakers command, each within 0.1 s")

    def transcribe(options):
        run = subprocess.run(
            [binary, "transcribe", "--pcm", os.path.join(meeting, "system.pcm"), "--track", "system"] + options,
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=600)
        return run.returncode, [json.loads(line) for line in run.stdout.splitlines() if line.strip()]

    returncode, batch = transcribe(["--speakers", "on"])
    spoken = [w for e in batch if e["type"] == "words" for w in e["committed"]]
    check(returncode == 0 and speaker_turns(batch) == known,
          f"transcribe with speakers on gives the same {len(known)} speaker turns as the speakers command")
    check(len(spoken) > 200 and [e["type"] for e in batch].index("words") > len(known) // 2,
          f"transcribe with speakers on commits {len(spoken)} words after the speakers events")
    returncode, plain = transcribe([])
    check(returncode == 0 and not any(e["type"] == "speakers" for e in plain)
          and [w["w"] for e in plain if e["type"] == "words" for w in e["committed"]] == [w["w"] for w in spoken],
          "transcribe without the option has no speakers event and the same words")


def verify_import(binary, work):
    """`import` converts an audio file of each kind to the system track file, plain and sealed."""
    source = os.path.join(work, "them.wav")
    with wave.open(source, "rb") as f:
        pcm = f.readframes(f.getnframes())
    samples = len(pcm) // 2

    def run(file, out, key=None):
        done = subprocess.run(
            [binary, "import", "--file", file, "--out", out, "--key", "stdin" if key else "none"],
            input=json.dumps({"cmd": "key", "key": key.hex()}) + "\n" if key else "", capture_output=True, text=True,
            timeout=60)
        return done.returncode, [json.loads(line) for line in done.stdout.splitlines() if line.strip()]

    def track(out):
        with open(os.path.join(out, "system.pcm"), "rb") as f:
            return f.read()

    def same(track_pcm):
        """The conversion to float samples and back can move a sample by one step."""
        got, want = array.array("h", track_pcm), array.array("h", pcm)
        return len(got) == len(want) and max(abs(g - w) for g, w in zip(got, want)) <= 1

    plain = os.path.join(work, "import-plain")
    returncode, events = run(source, plain)
    check(returncode == 0 and events == [{"type": "stopped", "durationS": samples / RATE,
                                          "files": {"system": os.path.join(plain, "system.pcm")}}],
          f"import of a WAV file ends with stopped, the length {samples / RATE:.2f}s and the track file")
    check(os.listdir(plain) == ["system.pcm"] and same(track(plain)),
          "the track file of a 16 kHz mono WAV file holds the samples of the file")

    key = secrets.token_bytes(32)
    sealed = os.path.join(work, "import-sealed")
    returncode, events = run(source, sealed, key)
    opened, damaged = open_track(sealed, "system", key)
    check(returncode == 0 and os.listdir(sealed) == ["system.pcm.enc"] and not damaged and opened == track(plain),
          "with a key, the folder holds only the sealed track file, and it opens to the samples of the plain track")

    # 48 kHz stereo, each sample three times: the same sound at three times the rate.
    wide = os.path.join(work, "wide.wav")
    with wave.open(wide, "wb") as f:
        f.setnchannels(2)
        f.setsampwidth(2)
        f.setframerate(3 * RATE)
        f.writeframes(b"".join(pcm[i:i + 2] * 6 for i in range(0, len(pcm), 2)))
    out = os.path.join(work, "import-wide")
    returncode, events = run(wide, out)
    check(returncode == 0 and len(track(out)) == len(pcm),
          f"a 48 kHz stereo file gives a track of the same length ({len(track(out)) // 2} of {samples} samples)")

    compressed = os.path.join(work, "them.m4a")
    subprocess.run(["afconvert", "-f", "m4af", "-d", "aac", source, compressed], check=True)
    out = os.path.join(work, "import-m4a")
    returncode, events = run(compressed, out)
    check(returncode == 0 and abs(len(track(out)) - len(pcm)) <= 2 * RATE // 100,
          f"an M4A file gives a track of the same length ({len(track(out)) // 2} of {samples} samples)")
    transcribed = subprocess.run([binary, "transcribe", "--pcm", os.path.join(out, "system.pcm"), "--track", "system"],
                                 stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
    text = " ".join(w["w"] for e in map(json.loads, filter(str.strip, transcribed.stdout.splitlines()))
                    if e["type"] == "words" for w in e["committed"])
    check(text == "Priya suggested we move the beta to March 15. We have not decided who owns pricing.",
          f"transcribe reads the track of the M4A file: {text!r}")

    for name, content, reason in [("not-audio.wav", b"not audio", "macOS cannot read this file as audio"),
                                  ("empty.wav", None, "the file has no audio")]:
        file = os.path.join(work, name)
        if content is None:
            write_track(file, [])
        else:
            with open(file, "wb") as f:
                f.write(content)
        out = os.path.join(work, "import-" + name)
        returncode, events = run(file, out)
        check(returncode == 4 and events == [
            {"type": "error", "code": "audio_unreadable", "message": reason, "fatal": True},
            {"type": "stopped", "durationS": 0, "files": {}}] and not (os.path.exists(out) and os.listdir(out)),
            f"import of {name} is audio_unreadable ({reason}), and it leaves no track file")

    done = subprocess.run([binary, "import", "--file", source], capture_output=True, text=True, timeout=30)
    events = [json.loads(line) for line in done.stdout.splitlines() if line.strip()]
    check(done.returncode == 2 and [(e["type"], e["code"]) for e in events] == [("error", "bad_arguments")],
          "import without --out and --key is bad_arguments")


def verify_bad_faults(binary, work):
    wav = os.path.join(work, "short.wav")
    for tracks, faults in [("mic,system", "mic:change@3"), ("mic,system", "mic:stall@1,mic:pause@2"),
                           ("mic,system", "mic:dead@1,mic:stall@2"), ("mic", "system:stall@1")]:
        out = os.path.join(work, "session-bad")
        run = subprocess.run(
            [binary, "record", "--out", out, "--key", "none", "--model", "none", "--tracks", tracks,
             "--replay-mic", wav, "--replay-system", wav, "--replay-fault", faults],
            stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
        events = [json.loads(line) for line in run.stdout.splitlines() if line.strip()]
        check(run.returncode == 2 and [(e["type"], e.get("code"), e.get("fatal")) for e in events] == [("error", "bad_arguments", True)]
              and not os.path.exists(out),
              f"--replay-fault {faults} with --tracks {tracks} is bad_arguments and records nothing")


if __name__ == "__main__":
    main()
