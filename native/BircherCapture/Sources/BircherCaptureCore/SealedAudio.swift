import CryptoKit
import Foundation

/// The sealed track file of docs/capture-protocol.md ("Sealed audio"): a header, then AES-GCM chunks of PCM.
public enum SealedAudio {
    public static let fileExtension = "enc"
    /// The `encryption` value of `capture.json`.
    public static let formatName = "bircher-audio-v1"
    public static let maxChunkBytes = 65_536

    static let magic = Data("BIRCHER1".utf8)
    static let headerBytes = 40
    static let tagBytes = 16

    /// The audio key from the key command. Nil unless the line is `{"cmd":"key","key":"<64 hex digits>"}`.
    public static func key(fromCommandLine line: String) -> SymmetricKey? {
        struct Command: Decodable {
            let cmd: String
            let key: String
        }
        guard let command = try? JSONDecoder().decode(Command.self, from: Data(line.utf8)), command.cmd == "key"
        else { return nil }
        let digits = command.key.utf8.map(hexValue)
        guard digits.count == 64 else { return nil }
        var bytes: [UInt8] = []
        for pair in stride(from: 0, to: 64, by: 2) {
            guard let high = digits[pair], let low = digits[pair + 1] else { return nil }
            bytes.append(high << 4 | low)
        }
        return SymmetricKey(data: bytes)
    }

    public struct Writer {
        public let header: Data
        private let fileKey: SymmetricKey
        private var nextChunk: UInt64 = 0

        public init(key: SymmetricKey) {
            self.init(key: key, salt: Data((0..<16).map { _ in UInt8.random(in: .min ... .max) }))
        }

        init(key: SymmetricKey, salt: Data) {
            header = magic + salt + check(key, salt: salt)
            fileKey = SealedAudio.fileKey(key, salt: salt)
        }

        /// One sealed chunk per element, in file order.
        public mutating func seal(_ pcm: Data) -> [Data] {
            stride(from: pcm.startIndex, to: pcm.endIndex, by: maxChunkBytes).map { start in
                let piece = pcm[start..<min(start + maxChunkBytes, pcm.endIndex)]
                // The key is 32 bytes and the nonce 12, so sealing cannot fail.
                let box = try! AES.GCM.seal(piece, using: fileKey, nonce: nonce(nextChunk))
                nextChunk += 1
                return littleEndian(UInt32(piece.count)) + box.ciphertext + box.tag
            }
        }
    }

    public struct Opened: Equatable {
        public var pcm: Data
        public var damaged: Bool
    }

    public enum Unreadable: Error {
        case notSealedAudio, wrongKey
    }

    public static func open(_ file: Data, key: SymmetricKey) throws -> Opened {
        guard file.count >= headerBytes else { return Opened(pcm: Data(), damaged: true) }
        let base = file.startIndex
        guard file.prefix(8).elementsEqual(magic) else { throw Unreadable.notSealedAudio }
        let salt = file[base + 8..<base + 24]
        guard file[base + 24..<base + headerBytes].elementsEqual(check(key, salt: salt)) else {
            throw Unreadable.wrongKey
        }
        let fileKey = fileKey(key, salt: salt)
        var pcm = Data()
        pcm.reserveCapacity(file.count - headerBytes)
        var at = base + headerBytes
        var chunk: UInt64 = 0
        while at < file.endIndex {
            guard file.endIndex - at >= 4 else { return Opened(pcm: pcm, damaged: true) }
            let length = file[at..<at + 4].reversed().reduce(0) { $0 << 8 | Int($1) }
            let end = at + 4 + length + tagBytes
            guard (1...maxChunkBytes).contains(length), end <= file.endIndex,
                  let box = try? AES.GCM.SealedBox(
                    nonce: nonce(chunk), ciphertext: file[at + 4..<end - tagBytes], tag: file[end - tagBytes..<end]),
                  let plain = try? AES.GCM.open(box, using: fileKey)
            else { return Opened(pcm: pcm, damaged: true) }
            pcm += plain
            at = end
            chunk += 1
        }
        return Opened(pcm: pcm, damaged: false)
    }

    private static func hexValue(_ byte: UInt8) -> UInt8? {
        switch byte {
        case UInt8(ascii: "0")...UInt8(ascii: "9"): byte - UInt8(ascii: "0")
        case UInt8(ascii: "a")...UInt8(ascii: "f"): byte - UInt8(ascii: "a") + 10
        case UInt8(ascii: "A")...UInt8(ascii: "F"): byte - UInt8(ascii: "A") + 10
        default: nil
        }
    }

    private static func derive(_ key: SymmetricKey, salt: Data, info: String, bytes: Int) -> SymmetricKey {
        HKDF<SHA256>.deriveKey(inputKeyMaterial: key, salt: salt, info: Data(info.utf8), outputByteCount: bytes)
    }

    private static func fileKey(_ key: SymmetricKey, salt: Data) -> SymmetricKey {
        derive(key, salt: salt, info: "bircher audio v1 key", bytes: 32)
    }

    private static func check(_ key: SymmetricKey, salt: Data) -> Data {
        derive(key, salt: salt, info: "bircher audio v1 check", bytes: 16).withUnsafeBytes { Data($0) }
    }

    private static func nonce(_ chunk: UInt64) -> AES.GCM.Nonce {
        try! AES.GCM.Nonce(data: Data(count: 4) + withUnsafeBytes(of: chunk.bigEndian) { Data($0) })
    }

    private static func littleEndian(_ value: UInt32) -> Data {
        withUnsafeBytes(of: value.littleEndian) { Data($0) }
    }
}
