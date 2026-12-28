import CryptoKit
import Foundation
import Testing
@testable import KokoroANE

struct KokoroAneAssetsTests {
    let directory = FileManager.default.temporaryDirectory.appending(path: "KokoroAneAssetsTests-\(UUID().uuidString)")

    static func file(_ path: String, contents: String) -> KokoroAneAssetFile {
        let data = Data(contents.utf8)
        let digest = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
        return KokoroAneAssetFile(path: path, size: Int64(data.count), sha256: digest)
    }

    /// Serves `contents[path]` for each requested URL, like URLSession.download, and logs requests.
    static func fakeDownload(_ contents: [String: String], log: RequestLog) -> @Sendable (URL) async throws -> URL {
        { url in
            let path = url.pathComponents.drop { $0 != KokoroAneManifest.revision }.dropFirst().joined(separator: "/")
            await log.append(path)
            let temp = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
            try Data((contents[path] ?? "unexpected").utf8).write(to: temp)
            return temp
        }
    }

    @Test func rejectsFileWithWrongChecksumAndInstallsNothing() async throws {
        let log = RequestLog()
        let assets = KokoroAneAssets(
            directory: directory,
            files: [Self.file("ANE/vocab.json", contents: "expected")],
            download: Self.fakeDownload(["ANE/vocab.json": "tampered"], log: log)
        )

        await #expect(throws: KokoroAneAssets.AssetError.checksumMismatch(path: "ANE/vocab.json")) {
            try await assets.ensureAll()
        }
        #expect(!FileManager.default.fileExists(atPath: assets.localURL(for: "ANE/vocab.json").path))
        #expect(!assets.isComplete)
    }

    @Test func downloadsOnlyMissingFilesAndReportsProgressToTotal() async throws {
        let files = [Self.file("a.bin", contents: "aaaa"), Self.file("ANE/b.bin", contents: "bb")]
        let contents = ["a.bin": "aaaa", "ANE/b.bin": "bb"]
        let firstLog = RequestLog()
        let first = KokoroAneAssets(directory: directory, files: files, download: Self.fakeDownload(contents, log: firstLog))
        let reports = ProgressLog()

        try await first.ensureAll { progress in Task { await reports.append(progress) } }
        try await Task.sleep(for: .milliseconds(50))

        #expect(first.isComplete)
        #expect(await firstLog.paths.sorted() == ["ANE/b.bin", "a.bin"])
        #expect(await reports.items.map(\.completedBytes).max() == 6)
        #expect(await reports.items.allSatisfy { $0.totalBytes == 6 })

        let secondLog = RequestLog()
        let second = KokoroAneAssets(directory: directory, files: files, download: Self.fakeDownload(contents, log: secondLog))
        try await second.ensureAll()
        #expect(await secondLog.paths.isEmpty)
    }

    @Test(arguments: ["../model", "af_heart/../x", "", "AF_HEART", "af_heart.bin"])
    func rejectsVoiceNamesThatAreNotPlainIDs(name: String) async {
        let assets = KokoroAneAssets(directory: directory, files: [], download: Self.fakeDownload([:], log: RequestLog()))

        await #expect(throws: KokoroAneAssets.AssetError.invalidVoiceName(name)) {
            _ = try await assets.ensureVoice(name)
        }
    }

    @Test func manifestPinsEveryFileTheChainLoads() {
        let paths = Set(KokoroAneManifest.files.map(\.path))
        for stage in KokoroAneStage.allCases {
            #expect(paths.contains { $0.hasPrefix("ANE/\(stage.bundleName)/") }, "missing \(stage.bundleName)")
        }
        for required in ["ANE/vocab.json", "ANE/af_heart.bin", "g2p_vocab.json", "us_lexicon_cache.json"] {
            #expect(paths.contains(required))
        }
        #expect(paths.contains { $0.hasPrefix("G2PEncoder.mlmodelc/") })
        #expect(paths.contains { $0.hasPrefix("G2PDecoder.mlmodelc/") })
        #expect(KokoroAneManifest.files.allSatisfy { $0.sha256.count == 64 })
    }
}

actor RequestLog {
    private(set) var paths: [String] = []
    func append(_ path: String) { paths.append(path) }
}

actor ProgressLog {
    private(set) var items: [KokoroAneDownloadProgress] = []
    func append(_ item: KokoroAneDownloadProgress) { items.append(item) }
}
