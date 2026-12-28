import Foundation
import Testing
@testable import KokoroANE

/// Launch costs and steady-state speed. Opt in with KOKORO_ANE_BENCH=1.
@Suite(.serialized, .enabled(if: ProcessInfo.processInfo.environment["KOKORO_ANE_BENCH"] != nil))
struct LaunchBenchmarkTests {
    static let sentences = [
        "Apple silicon combines the CPU, GPU, and Neural Engine on a single chip with unified memory.",
        "Because every processor shares the same memory pool, large models can move between them without copying data.",
        "On September 25, 2026, the leaderboard listed 92 models, but only 16 of them had open weights.",
        "Short sentences are fine.",
        "The reader app speaks one sentence at a time, so the time to the first audio matters as much as the overall speed.",
    ]

    static func ms(_ d: Duration) -> Int { Int(Double(d.components.seconds) * 1000 + Double(d.components.attoseconds) / 1e15) }

    @Test(.timeLimit(.minutes(10)))
    func launchThenFirstWordsThenSteadyState() async throws {
        let clock = ContinuousClock()
        let manager = KokoroAneManager(directory: testAssetsDirectory)
        try await manager.assets.ensureAll()

        var start = clock.now
        try await manager.initialize()
        let initialize = Self.ms(clock.now - start)

        start = clock.now
        try await manager.warmUp()
        let warmUp = Self.ms(clock.now - start)

        // The first words a user hears after Play: a short opening chunk.
        start = clock.now
        let opening = try await manager.synthesizeDetailed(text: "Apple silicon combines")
        let openingMs = Self.ms(clock.now - start)

        var medianTotal = 0.0, audioTotal = 0.0, firstRunTotal = 0.0
        for sentence in Self.sentences {
            var runs: [Double] = []
            var audio = 0.0
            for _ in 0 ..< 3 {
                start = clock.now
                let result = try await manager.synthesizeDetailed(text: sentence)
                runs.append(Double(Self.ms(clock.now - start)))
                audio = result.durationSeconds
            }
            firstRunTotal += runs[0]
            medianTotal += runs.sorted()[1]
            audioTotal += audio
            print("ANE-PORT runs=\(runs.map(Int.init))ms audio=\(String(format: "%.2f", audio))s  \(sentence.prefix(40))")
        }
        print("ANE-PORT initialize=\(initialize)ms warmUp=\(warmUp)ms opening(3 words, \(String(format: "%.2f", opening.durationSeconds))s audio)=\(openingMs)ms")
        print("ANE-PORT x real-time: median \(String(format: "%.1f", audioTotal * 1000 / medianTotal)), first runs \(String(format: "%.1f", audioTotal * 1000 / firstRunTotal))")

        #expect(audioTotal * 1000 / medianTotal > 10)
    }
}
