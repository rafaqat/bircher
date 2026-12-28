import Foundation
import Testing
@testable import KokoroANE

/// Golden output recorded once from FluidAudio v0.17.5 (NemoTextProcessing off) on the
/// same pinned model files. The port must reproduce it exactly.
struct Fixture: Decodable {
    let text: String
    let normalizedText: String?
    let phonemes: String
    let inputIds: [Int32]
    let predictedDurations: [Int32]
    let sampleCount: Int
    let rms: Double
    let peak: Float
    let samplesFile: String?
    let deterministic: Bool
}

enum Fixtures {
    static let directory = Bundle.module.url(forResource: "Fixtures", withExtension: nil)!

    static let all: [Fixture] = {
        let data = try! Data(contentsOf: directory.appending(path: "fixtures.json"))
        return try! JSONDecoder().decode([Fixture].self, from: data)
    }()

    static func samples(_ file: String) -> [Float] {
        let data = try! Data(contentsOf: directory.appending(path: file))
        return data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
    }
}

/// Model files: `KOKORO_ANE_ASSETS`, or the default test cache (downloaded on first run).
let testAssetsDirectory: URL = {
    if let path = ProcessInfo.processInfo.environment["KOKORO_ANE_ASSETS"] { return URL(fileURLWithPath: path) }
    return FileManager.default.homeDirectoryForCurrentUser.appending(path: "Library/Caches/KokoroANE-tests")
}()

/// One manager for the whole suite: loading the 7 models takes seconds.
actor SharedManager {
    static let shared = SharedManager()
    private var manager: KokoroAneManager?

    func get() async throws -> KokoroAneManager {
        if let manager { return manager }
        let created = KokoroAneManager(directory: testAssetsDirectory)
        try await created.assets.ensureAll()
        try await created.initialize()
        manager = created
        return created
    }
}

@Suite(.serialized, .timeLimit(.minutes(10)))
struct FixtureEquivalenceTests {
    @Test(arguments: Fixtures.all.indices)
    func frontendMatches(index: Int) async throws {
        let fixture = Fixtures.all[index]
        let manager = try await SharedManager.shared.get()

        let frontend = try await manager.resolveFrontend(for: fixture.text)

        #expect(frontend.normalizedText == fixture.normalizedText)
        #expect(frontend.phonemes == fixture.phonemes)
    }

    @Test(arguments: Fixtures.all.indices)
    func chainMatches(index: Int) async throws {
        let fixture = Fixtures.all[index]
        let manager = try await SharedManager.shared.get()

        let result = try await manager.synthesizeDetailed(text: fixture.text)

        #expect(result.inputIds == fixture.inputIds)
        #expect(result.predictedDurations == fixture.predictedDurations)
        #expect(result.samples.count == fixture.sampleCount)
        let squares = result.samples.reduce(0.0) { $0 + Double($1) * Double($1) }
        let rms = (squares / Double(max(1, result.samples.count))).squareRoot()
        #expect(abs(rms - fixture.rms) <= 1e-6 * max(1, fixture.rms))
    }

    @Test func expandedWordsStartAtTheirFirstSpokenGroup() async throws {
        let fixture = Fixtures.all[2]  // "Apple silicon combines the CPU, GPU, and Neural Engine …"
        let manager = try await SharedManager.shared.get()
        let result = try await manager.synthesizeDetailed(text: fixture.text)
        let groups = KokoroAneWordTiming.groupStartTimes(
            inputIds: fixture.inputIds, predictedDurations: fixture.predictedDurations, spaceId: 16)

        let times = try await manager.wordStartTimes(for: fixture.text, result: result)

        #expect(times.count == 16)
        // "CPU," and "GPU," are each spoken as 3 letters: groups 4–6 and 7–9.
        #expect(times[3] == groups[3])   // the
        #expect(times[4] == groups[4])   // CPU,
        #expect(times[5] == groups[7])   // GPU,
        #expect(times[6] == groups[10])  // and
        #expect(times[15] == groups.last)  // memory.
    }

    @Test(arguments: [3, 4, 5, 6])
    func wordStartTimesRiseOncePerWord(index: Int) async throws {
        let fixture = Fixtures.all[index]
        let manager = try await SharedManager.shared.get()
        let result = try await manager.synthesizeDetailed(text: fixture.text)

        let times = try await manager.wordStartTimes(for: fixture.text, result: result)

        #expect(times.count == fixture.text.split(separator: " ").count)
        #expect(zip(times, times.dropFirst()).allSatisfy { $0 < $1 })
        // The first word starts after the leading silence, not at 0.
        #expect(times.first == KokoroAneWordTiming.seconds(atFrame: Int(fixture.predictedDurations[0])))
    }

    @Test(arguments: Fixtures.all.indices.filter { Fixtures.all[$0].samplesFile != nil })
    func audioMatchesSampleForSample(index: Int) async throws {
        let fixture = Fixtures.all[index]
        let expected = Fixtures.samples(fixture.samplesFile!)
        let manager = try await SharedManager.shared.get()

        let result = try await manager.synthesizeDetailed(text: fixture.text)

        try #require(result.samples.count == expected.count)
        let maxDiff = zip(result.samples, expected).map { abs($0 - $1) }.max() ?? 0
        #expect(maxDiff == 0, "max sample difference \(maxDiff)")
    }
}
