#!/usr/bin/env python3
"""Writes system.wav and mic.wav for an echo scenario into the given directory.

system.wav: two remote sentences. mic.wav: the same audio at 35% gain, 30 ms late (laptop speakers leaking into
the microphone), then the user's own sentence at 11.0 s. Prints the onset of each sentence as JSON.
"""
import array
import json
import os
import sys
import wave

from testvoice import speak

RATE = 16000


def synth(directory, name, voice, text):
    return array.array("h", speak(directory, name, voice, text))


def place(track, samples, at_seconds, gain=1.0):
    start = int(at_seconds * RATE)
    for i, sample in enumerate(samples):
        track[start + i] = max(-32768, min(32767, track[start + i] + int(sample * gain)))


def write(path, track):
    with wave.open(path, "wb") as f:
        f.setnchannels(1)
        f.setsampwidth(2)
        f.setframerate(RATE)
        f.writeframes(track.tobytes())


def main(directory):
    os.makedirs(directory, exist_ok=True)
    remote_a = synth(directory, "remote_a", "af_heart", "Priya suggested we move the beta to March fifteenth.")
    remote_b = synth(directory, "remote_b", "af_heart", "We have not decided who owns pricing.")
    own = synth(directory, "own", "bm_daniel", "I can send the revised proposal by Friday.")
    onsets = {"remote_a": 2.0, "remote_b": 2.0 + len(remote_a) / RATE + 1.5, "own": 11.0}
    length = int(16.0 * RATE)
    system = array.array("h", [0] * length)
    mic = array.array("h", [0] * length)
    for name, samples in (("remote_a", remote_a), ("remote_b", remote_b)):
        place(system, samples, onsets[name])
        place(mic, samples, onsets[name] + 0.03, gain=0.35)
    place(mic, own, onsets["own"])
    write(os.path.join(directory, "system.wav"), system)
    write(os.path.join(directory, "mic.wav"), mic)
    print(json.dumps(onsets))


if __name__ == "__main__":
    main(sys.argv[1])
