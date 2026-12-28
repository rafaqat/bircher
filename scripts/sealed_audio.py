"""A second implementation of Bircher sealed audio (docs/capture-protocol.md, "Sealed audio").

The sidecar seals audio with CryptoKit. This reader and writer use the Python `cryptography` package, so a
file that both accept follows the documented format. `vector` prints the test vector that
`SealedAudioTests.swift` pins. `open` reads the key as 64 hex digits from stdin, never from an argument.

Usage: sealed_audio.py vector | sealed_audio.py open <file> [<pcm out>]
"""
import struct
import sys

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

MAGIC = b"BIRCHER1"
HEADER = 8 + 16 + 16
MAX_CHUNK = 65_536


class Unreadable(Exception):
    pass


def derive(audio_key: bytes, salt: bytes, info: bytes, length: int) -> bytes:
    return HKDF(algorithm=hashes.SHA256(), length=length, salt=salt, info=info).derive(audio_key)


def nonce(index: int) -> bytes:
    return bytes(4) + struct.pack(">Q", index)


def seal(audio_key: bytes, salt: bytes, chunks: list[bytes]) -> bytes:
    aead = AESGCM(derive(audio_key, salt, b"bircher audio v1 key", 32))
    out = MAGIC + salt + derive(audio_key, salt, b"bircher audio v1 check", 16)
    for index, chunk in enumerate(chunks):
        out += struct.pack("<I", len(chunk)) + aead.encrypt(nonce(index), chunk, None)
    return out


def open_sealed(audio_key: bytes, data: bytes) -> tuple[bytes, bool]:
    """Returns the PCM and whether the file ended in damage."""
    if len(data) < HEADER:
        return b"", True
    salt = data[8:24]
    if data[:8] != MAGIC:
        raise Unreadable("another magic")
    if data[24:HEADER] != derive(audio_key, salt, b"bircher audio v1 check", 16):
        raise Unreadable("wrong key")
    aead = AESGCM(derive(audio_key, salt, b"bircher audio v1 key", 32))
    pcm, at, index = b"", HEADER, 0
    while at < len(data):
        if at + 4 > len(data):
            return pcm, True
        (length,) = struct.unpack_from("<I", data, at)
        end = at + 4 + length + 16
        if length == 0 or length > MAX_CHUNK or end > len(data):
            return pcm, True
        try:
            pcm += aead.decrypt(nonce(index), data[at + 4:end], None)
        except InvalidTag:
            return pcm, True
        at, index = end, index + 1
    return pcm, False


if __name__ == "__main__":
    if sys.argv[1] == "vector":
        key = bytes(range(32))
        salt = bytes(range(0xA0, 0xB0))
        chunks = [bytes.fromhex("010002000300"), bytes.fromhex("ffff")]
        sealed = seal(key, salt, chunks)
        assert open_sealed(key, sealed) == (b"".join(chunks), False)
        print("key   ", key.hex())
        print("salt  ", salt.hex())
        print("chunks", [c.hex() for c in chunks])
        print("file  ", sealed.hex())
        print("bytes ", len(sealed))
    else:
        key = bytes.fromhex(sys.stdin.readline().strip())
        pcm, damaged = open_sealed(key, open(sys.argv[2], "rb").read())
        if len(sys.argv) > 3:
            open(sys.argv[3], "wb").write(pcm)
        print(len(pcm), "damaged" if damaged else "complete")
