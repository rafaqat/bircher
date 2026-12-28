import Testing
@testable import KokoroANE

struct WordTimingTests {
    // ids: BOS, "ab", space, "c", space, "d.", EOS — durations in 25 ms frames.
    @Test func groupStartTimesSkipSilenceAndSeparators() {
        let starts = KokoroAneWordTiming.groupStartTimes(
            inputIds: [0, 5, 6, 16, 7, 16, 8, 4, 0],
            predictedDurations: [10, 2, 2, 1, 3, 1, 4, 1, 1],
            spaceId: 16
        )

        // "ab" starts after BOS (10 frames), "c" after 10+2+2+1, "d." after 15+3+1.
        #expect(starts == [0.25, 0.375, 0.475])
    }
}

struct LeadingSilenceTests {
    @Test func leadingSilenceIsTheFirstTokenDuration() {
        // "Hello world." from the fixtures: 17 BOS frames of 25 ms.
        let fixture = Fixtures.all[0]
        let result = KokoroAneSynthesisResult(
            samples: [], sampleRate: 24_000, encoderTokens: fixture.inputIds.count, acousticFrames: 0,
            timings: KokoroAneStageTimings(), inputIds: fixture.inputIds, predictedDurations: fixture.predictedDurations)

        #expect(KokoroAneWordTiming.leadingSilence(of: result) == 0.425)
    }
}
