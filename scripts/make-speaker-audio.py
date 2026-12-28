#!/usr/bin/env python3
"""Writes system.wav and speakers.json for a meeting with three remote voices into the given directory.

system.wav: 24 turns of three Kokoro voices on one track, with pauses of 0.2 s to 1.2 s between the turns
and two places where one voice starts before the other stops. speakers.json: the reference for a
diarization error rate, one span for each stretch of speech: [{"speaker": "priya", "start": 1.0, "end": 4.2}].
A span comes from the energy of the clean voice, so a pause of 0.3 s or more inside a sentence ends a span.

Usage: make-speaker-audio.py <directory> [<speaker>=<Kokoro voice> ...], for example george=am_adam.
"""
import array
import json
import os
import sys
import wave

from testvoice import speak

RATE = 16000
FRAME = RATE // 100
VOICES = {"priya": "af_heart", "george": "bm_george", "michael": "am_michael"}
# (speaker, pause before the turn in seconds, text). A pause below zero starts the turn over the one before.
TURNS = [
    ("priya", 1.0, "Thanks for joining. Let us start with the launch date for the beta."),
    ("george", 0.6, "Engineering needs two more weeks for the export feature, so the first of March is not realistic."),
    ("michael", 0.4, "From the sales side, two weeks is fine. Three customers asked for export before they sign."),
    ("priya", 0.8, "Then we move the beta to March fifteenth. George, can you confirm that date by Thursday?"),
    ("george", 0.3, "Yes. I will confirm it on Thursday after the load test."),
    ("michael", 1.2, "What about pricing? We still have not decided who owns it."),
    ("priya", 0.5, "I think finance owns the numbers, and marketing owns the page."),
    ("george", -0.4, "That works for me, as long as engineering gets the final plan names one week before launch."),
    ("michael", 0.7, "I will send the three plan names to both of you tomorrow morning."),
    ("priya", 0.4, "Good. Next topic. The support queue doubled in February."),
    ("george", 0.9, "Most of those tickets are about login. The fix shipped on Monday, so the number should drop this week."),
    ("priya", 0.2, "Can we see that on the dashboard?"),
    ("george", 0.3, "Not yet. I will add a chart for tickets by category."),
    ("michael", 0.6, "Two large accounts complained about slow reports. Is that the same problem?"),
    ("george", 0.5, "No, that is a different problem. Reports are slow when an account has more than ten thousand rows."),
    ("michael", 0.4, "One of them has forty thousand rows, and their renewal is in April."),
    ("priya", 0.7, "Then reports are the priority after export. George, please write an estimate."),
    ("george", 0.3, "I can have an estimate by next Tuesday."),
    ("michael", -0.3, "Tuesday is fine. I will tell the customer that a fix is planned."),
    ("priya", 1.0, "Last topic, hiring. We have two open roles and one offer out."),
    ("michael", 0.5, "The sales candidate accepted this morning. She starts on the first of April."),
    ("george", 0.6, "For the backend role, we have four interviews next week."),
    ("priya", 0.4, "Great. I will send the notes and the three actions after this call."),
    ("michael", 0.3, "Thanks, everyone."),
]


def speech_spans(samples, offset):
    """Stretches of speech in a clean voice recording, in seconds from `offset`."""
    frames = [samples[i:i + FRAME] for i in range(0, len(samples) - FRAME + 1, FRAME)]
    energy = [sum(s * s for s in frame) / FRAME for frame in frames]
    floor = max(energy) * 1e-4
    spans = []
    for i, value in enumerate(energy):
        if value <= floor:
            continue
        if spans and i - spans[-1][1] < 30:
            spans[-1][1] = i + 1
        else:
            spans.append([i, i + 1])
    return [(offset + a / 100, offset + b / 100) for a, b in spans]


def main(directory, voices):
    os.makedirs(directory, exist_ok=True)
    VOICES.update(pair.split("=") for pair in voices)
    track = array.array("h")
    reference = []
    cursor = 0.0
    for n, (speaker, pause, text) in enumerate(TURNS):
        samples = array.array("h", speak(directory, f"turn{n:02d}", VOICES[speaker], text))
        spans = speech_spans(samples, 0.0)
        samples = samples[:int(spans[-1][1] * RATE)]
        start = cursor + pause
        first = int(start * RATE)
        track.extend([0] * max(0, first + len(samples) - len(track)))
        for i, sample in enumerate(samples):
            track[first + i] = max(-32768, min(32767, track[first + i] + sample))
        reference += [{"speaker": speaker, "start": round(start + a, 2), "end": round(start + b, 2)} for a, b in spans]
        cursor = start + len(samples) / RATE
    track.extend([0] * RATE)
    with wave.open(os.path.join(directory, "system.wav"), "wb") as f:
        f.setnchannels(1)
        f.setsampwidth(2)
        f.setframerate(RATE)
        f.writeframes(track.tobytes())
    with open(os.path.join(directory, "system.pcm"), "wb") as f:
        f.write(track.tobytes())
    with open(os.path.join(directory, "speakers.json"), "w") as f:
        json.dump(reference, f, indent=1)
    print(json.dumps({"seconds": round(len(track) / RATE, 2), "spans": len(reference)}))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2:])
