// Derived from FluidAudio (Apache-2.0), commit 0b1f46289fe2; modified for ReadAloud. See NOTICE.
import Foundation

/// One step of ``KokoroAneManager/prepare(progress:)``, for an onboarding screen.
public enum KokoroAnePreparationStep: Sendable, Equatable {
    /// Downloading the pinned model files (only missing files are fetched).
    case downloading(KokoroAneDownloadProgress)
    /// Loading the 7 Core ML stages; the first time on a device, macOS also compiles them for the ANE.
    case loadingModels
    /// One silent synthesis so the first real sentence starts without the first-call cost.
    case warmingUp
    case ready
}

/// English Kokoro 82M on the 7-stage CoreML chain
/// (ANE-resident, derived from [laishere/kokoro-coreml](https://github.com/laishere/kokoro-coreml)
/// via FluidAudio's `KokoroAneManager`).
///
/// Pipeline:
///   * Text → written-form normalization via ``EnglishTextNormalizer``
///   * Text → IPA via ``KokoroAneEnglishPhonemizer`` (Misaki lexicon first,
///     per-word BART `G2PModel` fallback for OOV words)
///   * IPA → input ids via `KokoroAneVocab`, chunked at 510 phonemes
///   * Voice pack slice via `KokoroAneVoicePack`
///   * 7 stages via `KokoroAneSynthesizer`
///
/// Concurrency: actor-isolated. `KokoroAneModelStore` is an actor too.
public actor KokoroAneManager {

    private let logger = AppLogger(category: "KokoroAneManager")
    private let store: KokoroAneModelStore
    private let g2p: G2PModel
    private var defaultVoice: String

    /// Model files, for onboarding checks such as ``KokoroAneAssets/isComplete``.
    public nonisolated let assets: KokoroAneAssets

    /// English frontend: Misaki lexicon + custom overrides + punctuation pass-through.
    /// Built lazily (needs the chain vocab + lexicon).
    private var englishPhonemizer: KokoroAneEnglishPhonemizer?
    /// See ``setPinnedTimbre(_:)``.
    private var pinnedTimbre = false
    private var englishCustomLexicon: [String: String] = [:]
    private let englishLexiconCache = LexiconAssetCache()

    /// - Parameter directory: where model files are stored; the caller owns it
    ///   (for a sandboxed app, a folder in Application Support).
    public init(
        directory: URL,
        defaultVoice: String = KokoroAneConstants.defaultVoice,
        computeUnits: KokoroAneComputeUnits = .default
    ) {
        self.init(assets: KokoroAneAssets(directory: directory), defaultVoice: defaultVoice, computeUnits: computeUnits)
    }

    init(assets: KokoroAneAssets, defaultVoice: String, computeUnits: KokoroAneComputeUnits) {
        self.assets = assets
        self.defaultVoice = defaultVoice
        self.store = KokoroAneModelStore(assets: assets, computeUnits: computeUnits)
        self.g2p = G2PModel(directory: assets.directory)
    }

    // MARK: - Lifecycle

    /// Everything needed before the first word: download missing files, load and
    /// compile the models, then warm up. Safe to call again; finished steps are skipped.
    public func prepare(progress: @Sendable (KokoroAnePreparationStep) -> Void = { _ in }) async throws {
        if !assets.isComplete {
            try await assets.ensureAll { progress(.downloading($0)) }
        }
        progress(.loadingModels)
        try await initialize()
        progress(.warmingUp)
        try await warmUp()
        progress(.ready)
    }

    /// Load all 7 mlmodelcs + vocab + default voice pack and the English frontend.
    /// Requires the model files (``KokoroAneAssets/ensureAll(maxConcurrent:progress:)``).
    public func initialize() async throws {
        if let advisory = Self.osAdvisory(for: ProcessInfo.processInfo.operatingSystemVersion) {
            logger.warning(advisory)
        }
        try await store.loadIfNeeded()
        try await g2p.ensureModelsAvailable()
    }

    /// Runs one short synthesis and discards it. The first prediction after each
    /// launch pays a one-time cost (measured ~0.7 s on M4); this moves it out of
    /// the user's first Play.
    public func warmUp() async throws {
        _ = try await synthesizeDetailed(text: "Hello.")
    }

    #if os(macOS)
    private static let runningOnMacOS = true
    #else
    private static let runningOnMacOS = false
    #endif

    /// The 26.4+ OS line carries an Apple BNNS bug that can intermittently
    /// crash synthesis in libBNNS on any compute-unit routing
    /// (FluidAudio #328/#587/#667/#817). macOS 26.6 fixes it; iOS 26.6 still
    /// crashes, and iOS 27.0 crashes on both routes (#843, #889).
    static func isBnnsCrashProneOS(
        _ version: OperatingSystemVersion, onMacOS: Bool = runningOnMacOS
    ) -> Bool {
        if version.majorVersion >= 27 { return !onMacOS }
        guard version.majorVersion == 26, version.minorVersion >= 4 else { return false }
        return onMacOS ? version.minorVersion <= 5 : true
    }

    /// The warning `initialize()` logs on a crash-prone OS build, or nil.
    static func osAdvisory(
        for version: OperatingSystemVersion, onMacOS: Bool = runningOnMacOS
    ) -> String? {
        guard isBnnsCrashProneOS(version, onMacOS: onMacOS) else { return nil }
        if version.majorVersion >= 27 {
            return "iOS/iPadOS 27: no Core ML route for Kokoro ANE is known to be safe "
                + "(FluidAudio #889). Consider the MLX engine on this OS line."
        }
        return "This OS build has a known Apple BNNS bug that can intermittently crash "
            + "Kokoro synthesis (EXC_BAD_ACCESS in libBNNS). macOS 26.6 fixes it "
            + "(FluidAudio #844)."
    }

    /// `true` once the 7 mlmodelcs + vocab are resident.
    public func isAvailable() async -> Bool {
        await store.isLoaded
    }

    /// Override the voice used by default.
    public func setDefaultVoice(_ voice: String) {
        self.defaultVoice = voice
    }

    /// Install (or clear) a user-supplied English pronunciation override.
    ///
    /// Entries map a word to a Misaki-style IPA string (e.g.
    /// `["to": "tə", "GIF": "ʤˈɪf"]`). The exact spelling is checked
    /// first, then the lower-cased form, before the bundled Misaki
    /// lexicon and the BART G2P fallback. Pass `[:]` to clear.
    public func setEnglishCustomLexicon(_ entries: [String: String]) {
        englishCustomLexicon = entries
        // Rebuild the cached frontend with the new overrides on next use.
        englishPhonemizer = nil
    }

    /// Drop loaded mlmodelcs + voice packs. The store reloads on next call.
    public func cleanup() async {
        await store.cleanup()
        englishPhonemizer = nil
    }

    // MARK: - Synthesis

    /// Text → samples + per-stage timings. Long text is chunked at 510 phonemes.
    public func synthesizeDetailed(
        text: String,
        voice: String? = nil,
        speed: Float = KokoroAneConstants.defaultSpeed
    ) async throws -> KokoroAneSynthesisResult {
        try await synthesizeDetailed(text: text, voice: voice, pack: nil, speed: speed)
    }

    /// Synthesis from an in-memory voice pack. The voice cloner scores
    /// thousands of candidate tensors that have no name, and the store caches
    /// packs by name — so candidates bypass the store entirely.
    public func synthesizeDetailed(
        text: String,
        pack: KokoroAneVoicePack,
        speed: Float = KokoroAneConstants.defaultSpeed
    ) async throws -> KokoroAneSynthesisResult {
        try await synthesizeDetailed(text: text, voice: nil, pack: pack, speed: speed)
    }

    private func synthesizeDetailed(
        text: String,
        voice: String?,
        pack: KokoroAneVoicePack?,
        speed: Float
    ) async throws -> KokoroAneSynthesisResult {
        let frontend = try await resolveFrontend(for: text)
        // Chunk after normalization / G2P so written forms are never split; the
        // cap is in Unicode scalars, as the vocab encoder counts it.
        let chunks = PhonemeChunker.chunk(
            frontend.phonemes, maxLength: KokoroAneConstants.maxPhonemeLength, countsUnicodeScalars: true)
        guard chunks.count > 1 else {
            return try await runChain(
                phonemes: frontend.phonemes, normalizedText: frontend.normalizedText,
                voice: voice, pack: pack, speed: speed)
        }
        var parts: [KokoroAneSynthesisResult] = []
        for chunk in chunks {
            try Task.checkCancellation()
            parts.append(
                try await runChain(phonemes: chunk, normalizedText: nil, voice: voice, pack: pack, speed: speed))
        }
        var result = KokoroAneSynthesisResult.concatenating(parts)
        result.normalizedText = frontend.normalizedText
        result.phonemes = frontend.phonemes
        return result
    }

    /// Start time (seconds into `result.samples`) of each whitespace-separated word of `text`.
    ///
    /// Exact: taken from the predicted durations, so it includes the leading silence and
    /// pauses. A word spoken as several groups ("CPU" → C P U, "2026" → twenty twenty six)
    /// starts at its first group. If per-word phonemization does not account for every
    /// spoken group (a written form that spans words), words map proportionally instead.
    public func wordStartTimes(for text: String, result: KokoroAneSynthesisResult) async throws -> [TimeInterval] {
        guard let spaceId = try await store.vocabulary().map[" "] else { return [] }
        let groups = KokoroAneWordTiming.groupStartTimes(
            inputIds: result.inputIds, predictedDurations: result.predictedDurations, spaceId: spaceId)
        let words = text.split(whereSeparator: \.isWhitespace)
        guard !groups.isEmpty, !words.isEmpty else { return [] }

        var groupCounts: [Int] = []
        for word in words {
            let phonemes = try await resolveFrontend(for: String(word)).phonemes
            groupCounts.append(phonemes.split(separator: " ").count)
        }

        guard groupCounts.reduce(0, +) == groups.count else {
            return words.indices.map { groups[$0 * groups.count / words.count] }
        }
        var times: [TimeInterval] = []
        var next = 0
        for count in groupCounts {
            // A word with no spoken group (a lone dash) shares the next word's start.
            times.append(groups[min(next, groups.count - 1)])
            next += count
        }
        return times
    }

    /// Drops a cached voice pack so the next use re-reads its file — needed
    /// when a voice file is overwritten in place (re-cloning a saved voice).
    public func forgetVoicePack(_ voice: String) async {
        await store.forgetVoicePack(voice)
    }

    /// When enabled, every synthesis takes its timbre (decoder) style from
    /// the pack's row-mean, while prosody stays length-selected — so the
    /// voice's timbre no longer shifts with sentence length. Off keeps the
    /// original per-length behavior (and the bit-exact fixtures).
    public func setPinnedTimbre(_ enabled: Bool) {
        pinnedTimbre = enabled
    }

    /// The exact phoneme string ``synthesizeDetailed(text:voice:speed:)`` would feed the chain.
    public func phonemes(for text: String) async throws -> String {
        try await resolveFrontend(for: text).phonemes
    }

    /// Text normalization + G2P, returning both halves so the result can report
    /// the normalized text it actually spoke.
    func resolveFrontend(for text: String) async throws -> (normalizedText: String?, phonemes: String) {
        // "3:45" → "three forty five", "2024" → "twenty twenty four". No-op for plain prose.
        let normalized = EnglishTextNormalizer.normalizeForFrontend(text)
        return (normalized, try await phonemize(text: normalized))
    }

    /// Bypass G2P; feed an already-IPA phoneme string directly.
    public func synthesizeFromPhonemesDetailed(
        _ phonemes: String,
        voice: String? = nil,
        speed: Float = KokoroAneConstants.defaultSpeed
    ) async throws -> KokoroAneSynthesisResult {
        try await runChain(phonemes: phonemes, normalizedText: nil, voice: voice, pack: nil, speed: speed)
    }

    /// Phonemes + an in-memory pack: the voice cloner's fast path (one G2P
    /// run up front, then only the chain per candidate).
    public func synthesizeFromPhonemesDetailed(
        _ phonemes: String,
        pack: KokoroAneVoicePack,
        speed: Float = KokoroAneConstants.defaultSpeed
    ) async throws -> KokoroAneSynthesisResult {
        try await runChain(phonemes: phonemes, normalizedText: nil, voice: nil, pack: pack, speed: speed)
    }

    // MARK: - Private

    private func runChain(
        phonemes: String,
        normalizedText: String?,
        voice: String?,
        pack packOverride: KokoroAneVoicePack?,
        speed: Float
    ) async throws -> KokoroAneSynthesisResult {
        try await store.loadIfNeeded()
        let vocab = try await store.vocabulary()
        let pack: KokoroAneVoicePack
        if let packOverride {
            pack = packOverride
        } else {
            pack = try await store.voicePack(voice ?? defaultVoice)
        }

        let inputIds = try vocab.encode(phonemes)
        // Voice pack indexing matches `convert.py:get_ref_data` — row is the
        // raw phoneme-string length in scalars (BOS/EOS not counted).
        let phonemeCount = KokoroAneVocab.phonemeLength(phonemes)
        var (styleS, styleTimbre) = pack.slice(for: phonemeCount)
        if pinnedTimbre { styleTimbre = pack.meanTimbre() }

        var result = try await KokoroAneSynthesizer.synthesize(
            inputIds: inputIds,
            styleS: styleS,
            styleTimbre: styleTimbre,
            speed: speed,
            store: store
        )
        result.normalizedText = normalizedText
        result.phonemes = phonemes
        return result
    }

    /// English text → Misaki-style IPA. Lexicon-first resolution (weak
    /// function-word forms — `to` → `tu`, not the stressed BART citation
    /// form `tˈO`), per-word BART G2P fallback for OOV words, and
    /// vocab-supported punctuation kept as prosody/pause tokens.
    private func phonemize(text: String) async throws -> String {
        let phonemizer = try await ensureEnglishPhonemizer()
        let g2p = self.g2p
        return try await phonemizer.phonemize(text) { word in
            try await g2p.phonemize(word: word)
        }
    }

    /// Build (and cache) the English frontend: chain vocab → allowed
    /// token/punctuation sets, Misaki lexicon cache → weak-form maps.
    private func ensureEnglishPhonemizer() async throws -> KokoroAneEnglishPhonemizer {
        if let cached = englishPhonemizer { return cached }

        try await store.loadIfNeeded()
        let vocab = try await store.vocabulary()
        // Stress/length marks (ˈ ˌ ː) are Unicode modifier letters, so
        // `isLetter` keeps them out of the punctuation set.
        let punctuation = Set(vocab.map.keys.filter { !$0.isLetter && !$0.isNumber && !$0.isWhitespace })

        // The lexicon is a pinned asset, so a missing file is an error, not a silent downgrade.
        try await englishLexiconCache.ensureLoaded(
            kokoroDirectory: assets.directory, allowedTokens: Set(vocab.map.keys.map(String.init)))
        let maps = await englishLexiconCache.lexicons()

        let phonemizer = KokoroAneEnglishPhonemizer(
            wordToPhonemes: maps.word,
            caseSensitiveWordToPhonemes: maps.caseSensitive,
            customLexicon: englishCustomLexicon,
            allowedPunctuation: punctuation
        )
        englishPhonemizer = phonemizer
        return phonemizer
    }
}
