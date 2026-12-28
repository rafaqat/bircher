import Foundation
import Testing
@testable import KokoroANE

/// Voice cloning needs two package services: synthesis from an in-memory
/// voice pack (candidate tensors have no name, and the store caches by
/// name), and the pinned CAM++ speaker-embedder manifest.
@Suite(.serialized, .timeLimit(.minutes(10)))
struct VoiceCloneSupportTests {
    /// A pack loaded from a voice's own file must synthesize the exact
    /// samples the named voice does — the by-pack path is the same chain,
    /// just without the name lookup.
    @Test func synthesisFromALoadedPackMatchesSynthesisByName() async throws {
        let manager = try await SharedManager.shared.get()
        let url = try await manager.assets.ensureVoice(KokoroAneConstants.defaultVoice)
        let pack = try KokoroAneVoicePack.load(from: url)

        let byName = try await manager.synthesizeDetailed(text: "Cloning check.")
        let byPack = try await manager.synthesizeDetailed(text: "Cloning check.", pack: pack)

        #expect(byPack.samples == byName.samples)
        #expect(byPack.phonemes == byName.phonemes)
    }

    /// The CAM++ manifest is pinned like the Kokoro one: unique paths, a
    /// byte total that matches its files, and both compiled models present.
    @Test func campPlusManifestIsConsistent() {
        let files = CampPlusManifest.files

        #expect(Set(files.map(\.path)).count == files.count)
        #expect(files.reduce(0) { $0 + $1.size } == CampPlusManifest.totalBytes)
        #expect(files.contains { $0.path.hasPrefix("CamPlusPlus.mlmodelc/") })
        #expect(files.contains { $0.path.hasPrefix("CamPlusPreprocessor.mlmodelc/") })
        #expect(files.allSatisfy { $0.sha256.count == 64 })
    }

    /// The assets downloader must fetch the CAM++ files from the CAM++
    /// repository, not the Kokoro one.
    @Test func campPlusAssetsPointAtTheCampPlusRepository() {
        let assets = KokoroAneAssets.campPlus(
            directory: FileManager.default.temporaryDirectory)

        let remote = assets.remoteURL(for: "CamPlusPlus.mlmodelc/model.mil")

        #expect(remote.absoluteString ==
            "https://huggingface.co/FluidInference/campplus-coreml/resolve/"
            + "\(CampPlusManifest.revision)/CamPlusPlus.mlmodelc/model.mil")
        #expect(assets.totalBytes == CampPlusManifest.totalBytes)
    }
}
