"""Speaks test sentences with Kokoro through native/BircherVoice, which uses ReadAloud's KokoroANE package.

The first call in a process builds the tool. If the pinned Kokoro model (95 MB) is not in
~/Library/Application Support/Bircher/Models/kokoro-ane (or $BIRCHER_VOICE_MODELS), the tool downloads it.
"""
import os
import subprocess
import sys
import wave

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PACKAGE = os.path.join(ROOT, "native/BircherVoice")
TOOL = os.path.join(PACKAGE, ".build/release/bircher-voice")
_built = False


def speak(directory, name, voice, text):
    """Returns `text` as 16 kHz mono s16le bytes that start at the first spoken sound."""
    global _built
    if not _built:
        build = subprocess.run(["swift", "build", "-c", "release", "--package-path", PACKAGE],
                               capture_output=True, text=True)
        if build.returncode != 0:
            sys.exit(build.stdout + build.stderr)
        _built = True
    raw = os.path.join(directory, name + ".24k.wav")
    wav = os.path.join(directory, name + ".wav")
    subprocess.run([TOOL, "-v", voice, "-o", raw, text], check=True)
    subprocess.run(["afconvert", "-f", "WAVE", "-d", "LEI16@16000", "-c", "1", raw, wav], check=True)
    with wave.open(wav) as f:
        return f.readframes(f.getnframes())
