// Derived from FluidAudio (Apache-2.0), Speaker/CampPlusEmbedder.swift and
// Speaker/CampPlusModels.swift; modified for ReadAloud. See NOTICE.
@preconcurrency import CoreML
import Foundation

/// CAM++ speaker-embedding extractor: 16 kHz mono audio → 192-d L2-normalized
/// embedding. Cosine similarity between embeddings measures how much two
/// recordings sound like the same speaker — the voice cloner's score.
///
/// Pipeline: waveform → [preprocessor, fp32/CPU] → fbank [1,T,80]
/// → [CAM++, fp16/GPU] → [1,192] → L2 normalize.
public actor CampPlusEmbedder {
    public static let embeddingDim = 192
    public static let sampleRate = 16_000
    /// kaldi fbank expects int16-range samples.
    private static let waveformScale: Float = 32_768.0

    private let preprocessor: MLModel
    private let model: MLModel

    /// Loads the two compiled models from `directory` (use
    /// ``KokoroAneAssets/campPlus(directory:)`` to download them first).
    public static func load(from directory: URL) throws -> CampPlusEmbedder {
        let cpu = MLModelConfiguration()
        cpu.computeUnits = .cpuOnly
        // CAM++ has a dynamic time dimension, which the ANE compiler rejects;
        // it is tiny (~7 M), so CPU/GPU is fine. The dynamic length avoids
        // padding corrupting the statistics-pooled embedding.
        let gpu = MLModelConfiguration()
        gpu.computeUnits = .cpuAndGPU
        return CampPlusEmbedder(
            preprocessor: try loadModel("CamPlusPreprocessor", from: directory, configuration: cpu),
            model: try loadModel("CamPlusPlus", from: directory, configuration: gpu))
    }

    init(preprocessor: MLModel, model: MLModel) {
        self.preprocessor = preprocessor
        self.model = model
    }

    /// 16 kHz mono samples in [-1, 1] → 192-d L2-normalized embedding.
    public func embed(_ audio: [Float]) throws -> [Float] {
        let wav = try MLMultiArray(shape: [1, audio.count as NSNumber], dataType: .float32)
        let p = wav.dataPointer.assumingMemoryBound(to: Float32.self)
        for i in audio.indices { p[i] = audio[i] * Self.waveformScale }

        let feats = try preprocessor.prediction(
            from: MLDictionaryFeatureProvider(dictionary: ["waveform": MLFeatureValue(multiArray: wav)]))
        guard let fbank = feats.featureValue(for: "features")?.multiArrayValue else {
            throw KokoroAneError.unexpectedOutputShape(
                stage: "CamPlusPreprocessor", expected: "features", got: "nothing")
        }
        let out = try model.prediction(
            from: MLDictionaryFeatureProvider(dictionary: ["feats": MLFeatureValue(multiArray: fbank)]))
        guard let emb = out.featureValue(for: "embedding")?.multiArrayValue else {
            throw KokoroAneError.unexpectedOutputShape(
                stage: "CamPlusPlus", expected: "embedding", got: "nothing")
        }

        var v = [Float](repeating: 0, count: emb.count)
        if emb.dataType == .float32 {
            let ep = emb.dataPointer.assumingMemoryBound(to: Float32.self)
            for i in 0..<emb.count { v[i] = ep[i] }
        } else {
            for i in 0..<emb.count { v[i] = emb[i].floatValue }
        }
        let norm = max(sqrt(v.reduce(0) { $0 + $1 * $1 }), 1e-9)
        return v.map { $0 / norm }
    }

    /// Cosine similarity of two L2-normalized embeddings.
    public nonisolated static func cosine(_ a: [Float], _ b: [Float]) -> Float {
        zip(a, b).reduce(0) { $0 + $1.0 * $1.1 }
    }

    private static func loadModel(
        _ name: String, from directory: URL, configuration: MLModelConfiguration
    ) throws -> MLModel {
        let compiled = directory.appendingPathComponent("\(name).mlmodelc")
        guard FileManager.default.fileExists(atPath: compiled.path) else {
            throw KokoroAneError.modelNotLoaded(name)
        }
        return try MLModel(contentsOf: compiled, configuration: configuration)
    }
}
