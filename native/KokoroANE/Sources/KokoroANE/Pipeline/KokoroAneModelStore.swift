// Derived from FluidAudio (Apache-2.0), commit 0b1f46289fe2; modified for ReadAloud. See NOTICE.
@preconcurrency import CoreML
import Foundation

/// Per-stage compute-unit assignment for the laishere chain.
///
/// Default placement (OS 26 and earlier): all stages on `cpuAndNeuralEngine`
/// EXCEPT noise + tail (iSTFT) on `cpuAndGPU`. This is the only routing that
/// runs on every Apple Silicon generation there: the prosody RNN crashes the
/// GPU MPSGraph JIT (`GPURNNOps`) on M5/macOS 26.5 if placed on `all`, and
/// the tail iSTFT crashes `libBNNS` if placed on CPU/ANE — so the RNN-bearing
/// stages stay on ANE while the iSTFT goes to the GPU. See #667.
///
/// On OS 27+ the GPU stages themselves abort in MPSGraph under CoreML
/// (#843), so the default swaps noise + tail to `.cpuOnly` — see
/// ``aneTailCpu``.
///
/// (The earlier "Prosody/Noise/Tail on `all`" placement matched laishere's
/// iOSDemo and ran fine on M2, but crashes by default on M5. The tail was
/// always meant to run fp32 on CPU/GPU — ANE rejects the exp/sin/iSTFT — so
/// pinning it to GPU is faithful, not a hack.)
public struct KokoroAneComputeUnits: Sendable, Equatable {
    public var albert: MLComputeUnits
    public var postAlbert: MLComputeUnits
    public var alignment: MLComputeUnits
    public var prosody: MLComputeUnits
    public var noise: MLComputeUnits
    public var vocoder: MLComputeUnits
    public var tail: MLComputeUnits

    public init(
        albert: MLComputeUnits = .cpuAndNeuralEngine,
        postAlbert: MLComputeUnits = .cpuAndNeuralEngine,
        alignment: MLComputeUnits = .cpuAndNeuralEngine,
        prosody: MLComputeUnits = .cpuAndNeuralEngine,
        // Noise defaults to GPU: the stage is all-fp32 (its sin(cumsum)
        // phase collapses in fp16), so the fp16-only ANE takes none of it
        // and `.cpuAndNeuralEngine` degenerates to plain CPU — measured
        // slower than `.cpuOnly`. It has zero RNN ops, so the #667 GPU ban
        // never applied to it. Measurements in the `aneTailGpu` note.
        noise: MLComputeUnits = .cpuAndGPU,
        vocoder: MLComputeUnits = .cpuAndNeuralEngine,
        tail: MLComputeUnits = .cpuAndGPU
    ) {
        self.albert = albert
        self.postAlbert = postAlbert
        self.alignment = alignment
        self.prosody = prosody
        self.noise = noise
        self.vocoder = vocoder
        self.tail = tail
    }

    /// Default — OS-dependent. On OS 26 and earlier: RNN stages on ANE,
    /// noise + tail iSTFT on GPU (both are fp32-only graphs the ANE cannot
    /// take); identical to ``aneTailGpu``. See #667 and the `noise:`
    /// parameter note above.
    ///
    /// On OS 27+: identical to ``aneTailCpu`` — the GPU stages abort
    /// intermittently inside MPSGraph under CoreML on the 27 line (#843,
    /// FB24243070), so noise + tail move to `.cpuOnly`. That route is not
    /// known to be safe either (#889); `KokoroAneManager.initialize()` logs
    /// the advisory on the 27 line.
    public static var `default`: KokoroAneComputeUnits {
        defaultUnits(for: ProcessInfo.processInfo.operatingSystemVersion)
    }

    /// Testable seam for the OS-conditional ``default``.
    static func defaultUnits(for version: OperatingSystemVersion) -> KokoroAneComputeUnits {
        version.majorVersion >= 27 ? .aneTailCpu : .aneTailGpu
    }

    /// CPU+GPU only (skip ANE entirely). Useful for a baseline / debugging.
    public static let cpuAndGpu = KokoroAneComputeUnits(
        albert: .cpuAndGPU, postAlbert: .cpuAndGPU, alignment: .cpuAndGPU,
        prosody: .cpuAndGPU, noise: .cpuAndGPU, vocoder: .cpuAndGPU, tail: .cpuAndGPU
    )


    /// CPU-only (no ANE, no GPU). Slowest but most predictable; useful
    /// as a debugging / fallback baseline.
    public static let cpuOnly = KokoroAneComputeUnits(
        albert: .cpuOnly, postAlbert: .cpuOnly, alignment: .cpuOnly,
        prosody: .cpuOnly, noise: .cpuOnly, vocoder: .cpuOnly, tail: .cpuOnly
    )

    /// M5 / macOS 26.5 stability: all stages `.cpuAndNeuralEngine` except the
    /// tail (iSTFT) and noise on `.cpuAndGPU`. Keeps the prosody RNN off the
    /// GPU (which otherwise hits the `GPURNNOps` JIT assert) while keeping the
    /// iSTFT off the CPU/BNNS path (which otherwise segfaults in `libBNNS`).
    /// See #667.
    ///
    /// Noise is `.cpuAndGPU` deliberately: the stage is all-fp32 (its
    /// `sin(cumsum)` phase math collapses in fp16), so the fp16-only ANE can
    /// take none of it and `.cpuAndNeuralEngine` degenerates to plain CPU —
    /// measured even slower than `.cpuOnly` (131.9 vs 116.8 ms at T2=800).
    /// It contains zero RNN ops, so the #667 GPU ban never applied to it;
    /// MLComputePlan places 239/239 ops on GPU at 1.9-3.3x the CPU speed
    /// (28.9 vs 55.8 ms at T2=400), ~10% of en synth / ~15% of zh. Same
    /// fp32 math, so output is unchanged.
    public static let aneTailGpu = KokoroAneComputeUnits(
        albert: .cpuAndNeuralEngine, postAlbert: .cpuAndNeuralEngine,
        alignment: .cpuAndNeuralEngine, prosody: .cpuAndNeuralEngine,
        noise: .cpuAndGPU, vocoder: .cpuAndNeuralEngine,
        tail: .cpuAndGPU
    )

    /// OS 27 default: like ``aneTailGpu`` but noise + tail on `.cpuOnly`,
    /// so Metal is never invoked. On the 27 line the GPU stages abort
    /// intermittently inside MPSGraph under CoreML (uncatchable in-process
    /// abort, #843, FB24243070). This route is the lesser evil, not a safe
    /// one: on iOS 27.0 it has crashed in libBNNS (`vadd_fp16_sme_internal`
    /// SIGSEGV, ~54 min into a session, #889), so the 26.x libBNNS class is
    /// not confined to 26.x. Short-run field validation on iPadOS 27.0 showed
    /// imperceptible perf cost; long sessions are the open risk.
    public static let aneTailCpu = KokoroAneComputeUnits(
        albert: .cpuAndNeuralEngine, postAlbert: .cpuAndNeuralEngine,
        alignment: .cpuAndNeuralEngine, prosody: .cpuAndNeuralEngine,
        noise: .cpuOnly, vocoder: .cpuAndNeuralEngine,
        tail: .cpuOnly
    )


    func units(for stage: KokoroAneStage) -> MLComputeUnits {
        switch stage {
        case .albert: return albert
        case .postAlbert: return postAlbert
        case .alignment: return alignment
        case .prosody: return prosody
        case .noise: return noise
        case .vocoder: return vocoder
        case .tail: return tail
        }
    }
}

/// Loads the 7-stage CoreML chain, the vocab, and voice packs from ``KokoroAneAssets``.
///
/// It never downloads model files: ``KokoroAneAssets/ensureAll(maxConcurrent:progress:)``
/// does that first (onboarding), so loading is fast and predictable.
public actor KokoroAneModelStore {

    private let logger = AppLogger(category: "KokoroAneModelStore")

    private var models: [KokoroAneStage: MLModel] = [:]
    private var vocab: KokoroAneVocab?
    private var voicePacks: [String: KokoroAneVoicePack] = [:]

    let assets: KokoroAneAssets
    private let computeUnits: KokoroAneComputeUnits

    public init(assets: KokoroAneAssets, computeUnits: KokoroAneComputeUnits = .default) {
        self.assets = assets
        self.computeUnits = computeUnits
    }

    /// Load all 7 mlmodelcs, parse vocab + default voice.
    ///
    /// Loads stage models into a local accumulator first and only commits them
    /// to `self.models` once every stage succeeds, so a failed load can be retried.
    public func loadIfNeeded() async throws {
        guard models.isEmpty else { return }
        guard assets.isComplete else {
            throw KokoroAneError.modelNotLoaded("model files are not downloaded")
        }

        let repoDir = assets.localURL(for: "ANE")
        logger.info("Loading 7 KokoroAne CoreML models from \(repoDir.path)...")
        let loadStart = Date()

        var pendingModels: [KokoroAneStage: MLModel] = [:]
        for stage in KokoroAneStage.allCases {
            let url = repoDir.appendingPathComponent(stage.bundleName)
            let cfg = MLModelConfiguration()
            cfg.computeUnits = computeUnits.units(for: stage)
            cfg.allowLowPrecisionAccumulationOnGPU = true
            let stageStart = Date()
            pendingModels[stage] = try MLModel(contentsOf: url, configuration: cfg)
            let stageElapsed = Date().timeIntervalSince(stageStart) * 1000
            logger.info("  loaded \(stage.bundleName) in \(String(format: "%.0f", stageElapsed)) ms")
        }
        logger.info("All 7 KokoroAne models loaded in \(String(format: "%.2f", Date().timeIntervalSince(loadStart)))s")

        let loadedVocab = try KokoroAneVocab.load(from: repoDir.appendingPathComponent("vocab.json"))
        logger.info("Loaded vocab (\(loadedVocab.map.count) entries)")

        self.models = pendingModels
        self.vocab = loadedVocab

        // Pre-load the default voice. Voice-pack failure does not invalidate the models.
        _ = try await voicePack(KokoroAneConstants.defaultVoice)
    }

    public func model(for stage: KokoroAneStage) throws -> MLModel {
        guard let m = models[stage] else {
            throw KokoroAneError.modelNotLoaded(stage.bundleName)
        }
        return m
    }

    public func vocabulary() throws -> KokoroAneVocab {
        guard let v = vocab else {
            throw KokoroAneError.modelNotLoaded("vocab.json")
        }
        return v
    }

    public func voicePack(_ voice: String) async throws -> KokoroAneVoicePack {
        if let cached = voicePacks[voice] { return cached }
        let pack = try KokoroAneVoicePack.load(from: try await assets.ensureVoice(voice))
        voicePacks[voice] = pack
        logger.info("Loaded voice pack '\(voice)'")
        return pack
    }

    /// Drops a cached pack so the next use re-reads its file — needed when a
    /// voice file is overwritten in place (re-cloning onto the same name).
    public func forgetVoicePack(_ voice: String) {
        voicePacks[voice] = nil
    }

    public var isLoaded: Bool {
        models.count == KokoroAneStage.allCases.count && vocab != nil
    }

    public func cleanup() {
        models.removeAll()
        voicePacks.removeAll()
        vocab = nil
    }
}
