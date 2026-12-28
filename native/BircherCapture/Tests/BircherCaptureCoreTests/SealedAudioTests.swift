import CryptoKit
import XCTest
@testable import BircherCaptureCore

private func hex(_ string: String) -> Data {
    var data = Data()
    var index = string.startIndex
    while index < string.endIndex {
        let next = string.index(index, offsetBy: 2)
        data.append(UInt8(string[index..<next], radix: 16)!)
        index = next
    }
    return data
}

private let vectorKey = SymmetricKey(data: hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"))
private let vectorSalt = hex("a0a1a2a3a4a5a6a7a8a9aaabacadaeaf")
/// Produced by an independent implementation (Python `cryptography`) of docs/capture-protocol.md.
private let vectorFile = hex(
    "4249524348455231a0a1a2a3a4a5a6a7a8a9aaabacadaeafaa83d78029f4045f798e45ba260d882c06000000fdeee3c9086c155031270698aabcbf365072d6396011020000003653b40038250893c03f4646a158cb67af8b")

final class SealedAudioTests: XCTestCase {
    func testWriterMatchesTheIndependentTestVector() throws {
        var writer = SealedAudio.Writer(key: vectorKey, salt: vectorSalt)
        let file = writer.header + writer.seal(hex("010002000300")).joined() + writer.seal(hex("ffff")).joined()
        XCTAssertEqual(file.count, 88)
        XCTAssertEqual(file, vectorFile)
        XCTAssertEqual(try SealedAudio.open(vectorFile, key: vectorKey), SealedAudio.Opened(pcm: hex("010002000300ffff"), damaged: false))
    }

    func testAWrongKeyIsAnErrorEvenWithoutChunks() {
        let otherKey = SymmetricKey(data: Data(repeating: 7, count: 32))
        for file in [vectorFile, vectorFile.prefix(40)] {
            XCTAssertThrowsError(try SealedAudio.open(file, key: otherKey)) {
                XCTAssertEqual($0 as? SealedAudio.Unreadable, .wrongKey)
            }
        }
    }

    func testAnotherMagicIsNotSealedAudio() {
        var file = vectorFile
        file[7] = UInt8(ascii: "2")
        XCTAssertThrowsError(try SealedAudio.open(file, key: vectorKey)) {
            XCTAssertEqual($0 as? SealedAudio.Unreadable, .notSealedAudio)
        }
    }

    /// The first chunk ends at byte 66 and the second at byte 88.
    func testATornTailKeepsTheCompleteChunksBeforeIt() throws {
        for length in 40...87 {
            let opened = try SealedAudio.open(vectorFile.prefix(length), key: vectorKey)
            XCTAssertEqual(
                opened,
                SealedAudio.Opened(pcm: length < 66 ? Data() : hex("010002000300"), damaged: length != 40 && length != 66),
                "cut at \(length) bytes")
        }
    }

    func testAFileShorterThanTheHeaderHoldsNoAudioAndIsDamaged() throws {
        for length in [0, 5, 39] {
            XCTAssertEqual(
                try SealedAudio.open(vectorFile.prefix(length), key: vectorKey),
                SealedAudio.Opened(pcm: Data(), damaged: true),
                "cut at \(length) bytes")
        }
    }

    /// The second chunk is bytes 66..<88: length 66..<70, ciphertext 70..<72, tag 72..<88.
    func testAFlippedBitEndsTheAudioAtThatChunk() throws {
        var file = vectorFile
        file[70] ^= 0x01
        XCTAssertEqual(try SealedAudio.open(file, key: vectorKey), SealedAudio.Opened(pcm: hex("010002000300"), damaged: true))
    }

    func testAZeroFilledTailEndsTheAudio() throws {
        let file = vectorFile.prefix(66) + Data(count: 64)
        XCTAssertEqual(try SealedAudio.open(file, key: vectorKey), SealedAudio.Opened(pcm: hex("010002000300"), damaged: true))
    }

    func testAnAuthenticChunkAbove65536BytesEndsTheAudio() throws {
        let file = vectorFile.prefix(66) + authenticChunk(Data(repeating: 1, count: 65_537), index: 1)
        XCTAssertEqual(try SealedAudio.open(file, key: vectorKey), SealedAudio.Opened(pcm: hex("010002000300"), damaged: true))
    }

    func testAnAuthenticEmptyChunkEndsTheAudio() throws {
        let file = vectorFile.prefix(66) + authenticChunk(Data(), index: 1)
        XCTAssertEqual(try SealedAudio.open(file, key: vectorKey), SealedAudio.Opened(pcm: hex("010002000300"), damaged: true))
    }

    func testALongWriteIsSealedAsSeveralChunks() throws {
        let pcm = Data((0..<131_075).map { UInt8(truncatingIfNeeded: $0) })
        var writer = SealedAudio.Writer(key: vectorKey, salt: vectorSalt)
        let chunks = writer.seal(pcm)
        XCTAssertEqual(chunks.map(\.count), [65_556, 65_556, 23])
        XCTAssertEqual(try SealedAudio.open(writer.header + chunks.joined(), key: vectorKey), SealedAudio.Opened(pcm: pcm, damaged: false))
    }

    func testEachWriterDrawsItsOwnSalt() throws {
        var first = SealedAudio.Writer(key: vectorKey)
        var second = SealedAudio.Writer(key: vectorKey)
        XCTAssertNotEqual(first.header, second.header)
        let firstChunks = first.seal(hex("0100"))
        let secondChunks = second.seal(hex("0100"))
        XCTAssertNotEqual(firstChunks, secondChunks)
        XCTAssertEqual(try SealedAudio.open(first.header + firstChunks.joined(), key: vectorKey), SealedAudio.Opened(pcm: hex("0100"), damaged: false))
        XCTAssertEqual(try SealedAudio.open(second.header + secondChunks.joined(), key: vectorKey), SealedAudio.Opened(pcm: hex("0100"), damaged: false))
    }

    func testTheKeyCommandGivesTheKey() {
        let key = SealedAudio.key(fromCommandLine: #"{"cmd":"key","key":"000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"}"#)
        XCTAssertEqual(key?.withUnsafeBytes { Data($0) }, hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"))
    }

    func testOtherLinesGiveNoKey() {
        let lines = [
            #"{"cmd":"key","key":"000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1"}"#,
            #"{"cmd":"key","key":"+00102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"}"#,
            #"{"cmd":"key","key":"g00102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"}"#,
            #"{"cmd":"start","key":"000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"}"#,
            #"{"cmd":"stop"}"#,
            "",
        ]
        for line in lines {
            XCTAssertNil(SealedAudio.key(fromCommandLine: line), line)
        }
    }
}

/// Seals one chunk of the test vector's file straight from the spec, so a test can build a chunk that
/// authenticates but breaks the length rule.
private func authenticChunk(_ plaintext: Data, index: UInt64) -> Data {
    let fileKey = HKDF<SHA256>.deriveKey(
        inputKeyMaterial: vectorKey, salt: vectorSalt, info: Data("bircher audio v1 key".utf8), outputByteCount: 32)
    let nonce = try! AES.GCM.Nonce(data: Data(count: 4) + withUnsafeBytes(of: index.bigEndian) { Data($0) })
    let box = try! AES.GCM.seal(plaintext, using: fileKey, nonce: nonce)
    return withUnsafeBytes(of: UInt32(plaintext.count).littleEndian) { Data($0) } + box.ciphertext + box.tag
}
