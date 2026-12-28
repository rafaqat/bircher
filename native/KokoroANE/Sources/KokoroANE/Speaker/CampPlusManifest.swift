/// CAM++ speaker-embedding models (voice-clone similarity scoring), pinned
/// to one Hugging Face revision like ``KokoroAneManifest``.
enum CampPlusManifest {
    static let repository = "FluidInference/campplus-coreml"
    static let revision = "321b18e270a4e19e69ef4a13d179b4eac07cec6a"
    static let totalBytes: Int64 = 16_615_589

    static let files: [KokoroAneAssetFile] = [
        KokoroAneAssetFile(path: "CamPlusPlus.mlmodelc/analytics/coremldata.bin", size: 243, sha256: "be20481d48572c431a3ed23606956706d4e224a0c7994ae1ab1920813edafe5f"),
        KokoroAneAssetFile(path: "CamPlusPlus.mlmodelc/coremldata.bin", size: 337, sha256: "800dc33d00a27621ead3e315fe93ec15a1800aa5d4a111c064cb1c44aeebbf3a"),
        KokoroAneAssetFile(path: "CamPlusPlus.mlmodelc/model.mil", size: 971_728, sha256: "8605afe81896c1c23d1670132817b580dac9d3789b5805a68c6463412c50c52b"),
        KokoroAneAssetFile(path: "CamPlusPlus.mlmodelc/weights/weight.bin", size: 13_854_912, sha256: "058c317b6a768cac30fcf89b46676d7df1aa1915357c44ecc7ada4e5b7c11590"),
        KokoroAneAssetFile(path: "CamPlusPreprocessor.mlmodelc/analytics/coremldata.bin", size: 243, sha256: "11e99d94be389165098b54c5de6f8745ed44de70f6fd294a20ca9548c626df77"),
        KokoroAneAssetFile(path: "CamPlusPreprocessor.mlmodelc/coremldata.bin", size: 330, sha256: "64fb697bb216eddb9f691250e45fee44b2ef87b52b047ede0063fe7275571f00"),
        KokoroAneAssetFile(path: "CamPlusPreprocessor.mlmodelc/model.mil", size: 9_364, sha256: "c551054a2a8f6ad2dba60ca9fd3512364b1c4114ea4d612bbd90d162487ecdb1"),
        KokoroAneAssetFile(path: "CamPlusPreprocessor.mlmodelc/weights/weight.bin", size: 1_778_432, sha256: "09f13054339581673c8b5745954471945a61fea54441b6e55f934f041611143a"),
    ]
}
