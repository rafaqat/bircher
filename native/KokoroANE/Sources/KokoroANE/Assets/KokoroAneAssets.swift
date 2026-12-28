import CryptoKit
import Foundation

/// One file of the pinned model set.
struct KokoroAneAssetFile: Sendable, Equatable {
    let path: String
    let size: Int64
    let sha256: String
}

/// Download progress, for an onboarding screen.
public struct KokoroAneDownloadProgress: Sendable, Equatable {
    public let completedBytes: Int64
    public let totalBytes: Int64

    public var fraction: Double {
        totalBytes > 0 ? Double(completedBytes) / Double(totalBytes) : 1
    }
}

/// Downloads the pinned files (``KokoroAneManifest``) into one directory the caller owns.
///
/// Each file is hashed before it is moved into place, so a file at its final
/// path was verified once; later checks only compare its size.
public struct KokoroAneAssets: Sendable {
    public enum AssetError: Error, Equatable {
        case checksumMismatch(path: String)
        case invalidVoiceName(String)
    }

    public let directory: URL
    let files: [KokoroAneAssetFile]
    /// Hugging Face repository and revision the pinned files come from.
    let repository: String
    let revision: String
    /// Downloads a URL to a temporary file and returns its location.
    let download: @Sendable (URL) async throws -> URL

    public init(directory: URL) {
        self.init(
            directory: directory, files: KokoroAneManifest.files,
            repository: KokoroAneManifest.repository, revision: KokoroAneManifest.revision
        ) {
            try await URLSession.shared.download(from: $0).0
        }
    }

    /// The pinned CAM++ speaker-embedding models (voice cloning similarity).
    public static func campPlus(directory: URL) -> KokoroAneAssets {
        KokoroAneAssets(
            directory: directory, files: CampPlusManifest.files,
            repository: CampPlusManifest.repository, revision: CampPlusManifest.revision
        ) {
            try await URLSession.shared.download(from: $0).0
        }
    }

    init(
        directory: URL,
        files: [KokoroAneAssetFile],
        repository: String = KokoroAneManifest.repository,
        revision: String = KokoroAneManifest.revision,
        download: @escaping @Sendable (URL) async throws -> URL
    ) {
        self.directory = directory
        self.files = files
        self.repository = repository
        self.revision = revision
        self.download = download
    }

    func remoteURL(for path: String) -> URL {
        URL(string: "https://huggingface.co/\(repository)/resolve/\(revision)/\(path)")!
    }

    public var totalBytes: Int64 { files.reduce(0) { $0 + $1.size } }

    /// True when every pinned file is installed.
    public var isComplete: Bool { files.allSatisfy(isInstalled) }

    func localURL(for path: String) -> URL { directory.appending(path: path) }

    private func isInstalled(_ file: KokoroAneAssetFile) -> Bool {
        let attributes = try? FileManager.default.attributesOfItem(atPath: localURL(for: file.path).path)
        return (attributes?[.size] as? NSNumber)?.int64Value == file.size
    }

    /// Downloads and verifies every missing file, `maxConcurrent` at a time.
    public func ensureAll(
        maxConcurrent: Int = 4,
        progress: @Sendable (KokoroAneDownloadProgress) -> Void = { _ in }
    ) async throws {
        let total = totalBytes
        var completed = files.filter(isInstalled).reduce(0) { $0 + $1.size }
        progress(KokoroAneDownloadProgress(completedBytes: completed, totalBytes: total))

        var pending = files.filter { !isInstalled($0) }[...]
        try await withThrowingTaskGroup(of: Int64.self) { group in
            func startNext() {
                guard let file = pending.popFirst() else { return }
                group.addTask { try await install(file) }
            }
            for _ in 0 ..< maxConcurrent { startNext() }
            while let bytes = try await group.next() {
                completed += bytes
                progress(KokoroAneDownloadProgress(completedBytes: completed, totalBytes: total))
                startNext()
            }
        }
    }

    private func install(_ file: KokoroAneAssetFile) async throws -> Int64 {
        try Task.checkCancellation()
        let temp = try await download(remoteURL(for: file.path))
        guard try Self.sha256(of: temp) == file.sha256 else {
            try? FileManager.default.removeItem(at: temp)
            throw AssetError.checksumMismatch(path: file.path)
        }
        try Self.move(temp, to: localURL(for: file.path))
        return file.size
    }

    /// Returns the flat fp32 voice pack, converting `voices/<name>.json` on first use.
    public func ensureVoice(_ name: String) async throws -> URL {
        // Plain IDs only, so a name can never point outside `directory`.
        guard name.wholeMatch(of: /[a-z]{2}_[a-z]+/) != nil else { throw AssetError.invalidVoiceName(name) }

        let local = localURL(for: "ANE/\(name).bin")
        if FileManager.default.fileExists(atPath: local.path) { return local }

        let temp = try await download(remoteURL(for: "voices/\(name).json"))
        defer { try? FileManager.default.removeItem(at: temp) }
        let pack = try KokoroAneVoicePack.load(fromJSON: Data(contentsOf: temp))
        try FileManager.default.createDirectory(at: local.deletingLastPathComponent(), withIntermediateDirectories: true)
        try pack.binaryData.write(to: local, options: .atomic)
        return local
    }

    private static func move(_ temp: URL, to destination: URL) throws {
        try FileManager.default.createDirectory(
            at: destination.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? FileManager.default.removeItem(at: destination)
        try FileManager.default.moveItem(at: temp, to: destination)
    }

    /// Hashes in 4 MB chunks so large files are never fully in memory.
    static func sha256(of file: URL) throws -> String {
        let handle = try FileHandle(forReadingFrom: file)
        defer { try? handle.close() }
        var hasher = SHA256()
        while let chunk = try handle.read(upToCount: 4 << 20), !chunk.isEmpty {
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }
}
