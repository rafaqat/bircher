import XCTest
@testable import BircherCaptureCore

final class WordCommitterTests: XCTestCase {
    private func t(_ piece: String, _ start: Double) -> Token {
        Token(piece: piece, start: start, end: start + 0.1, confidence: 0.9)
    }

    func testNothingCommitsBeforeTokensAreStable() {
        var committer = WordCommitter()
        let delta = committer.apply(retained: 0, stable: 0, newTokens: [t("▁hel", 0), t("lo", 0.1)], terminal: false)
        XCTAssertEqual(delta.committed, [])
        XCTAssertEqual(delta.provisional.map(\.w), ["hello"])
    }

    func testStableWordCommitsOnlyWhenTheNextStableTokenStartsAWord() {
        var committer = WordCommitter()
        let tokens = [t("▁hel", 0), t("lo", 0.1), t("▁wor", 0.3), t("ld", 0.4)]
        let first = committer.apply(retained: 0, stable: 2, newTokens: tokens, terminal: false)
        XCTAssertEqual(first.committed, [], "the token after 'hello' is not stable yet")
        let second = committer.apply(retained: 4, stable: 3, newTokens: [], terminal: false)
        XCTAssertEqual(second.committed, [Word(w: "hello", s: 0, e: 0.2, c: 0.9)])
        XCTAssertEqual(second.provisional.map(\.w), ["world"])
    }

    func testRevisionReplacesTheProvisionalTail() {
        var committer = WordCommitter()
        _ = committer.apply(retained: 0, stable: 0, newTokens: [t("▁the", 0), t("▁cat", 0.2)], terminal: false)
        let delta = committer.apply(retained: 1, stable: 0, newTokens: [t("▁car", 0.2), t("▁park", 0.4)], terminal: false)
        XCTAssertEqual(delta.provisional.map(\.w), ["the", "car", "park"])
    }

    func testTerminalCommitsEverythingOnce() {
        var committer = WordCommitter()
        _ = committer.apply(retained: 0, stable: 0, newTokens: [t("▁send", 0), t("▁it", 0.2), t(".", 0.3)], terminal: false)
        let delta = committer.apply(retained: 3, stable: 3, newTokens: [], terminal: true)
        XCTAssertEqual(delta.committed.map(\.w), ["send", "it."])
        XCTAssertEqual(delta.provisional, [])
        XCTAssertEqual(committer.apply(retained: 3, stable: 3, newTokens: [], terminal: true).committed, [])
    }

    func testUnknownAndBlankPiecesAreDropped() {
        var committer = WordCommitter()
        let delta = committer.apply(retained: 0, stable: 0, newTokens: [t("<unk>", 0), t("▁hi", 0.1), t("<blank>", 0.2)], terminal: true)
        XCTAssertEqual(delta.committed.map(\.w), ["hi"])
    }

    func testRetainedBelowCommittedKeepsTheCommittedPrefix() {
        var committer = WordCommitter()
        _ = committer.apply(retained: 0, stable: 3, newTokens: [t("▁a", 0), t("▁b", 0.2), t("▁c", 0.4)], terminal: false)
        XCTAssertEqual(committer.committedTokenCount, 2)
        let delta = committer.apply(retained: 1, stable: 2, newTokens: [t("▁B", 0.2), t("▁x", 0.6)], terminal: false)
        XCTAssertEqual(delta.committed, [])
        XCTAssertEqual(delta.provisional.map(\.w), ["x"])
    }

    /// Pieces with their start times. Each token ends where the next one starts, as FluidAudio times them.
    private func timed(_ pieces: [(String, Double)]) -> [Token] {
        pieces.enumerated().map { index, piece in
            let end = index + 1 < pieces.count ? pieces[index + 1].1 : piece.1 + 0.08
            return Token(piece: piece.0, start: piece.1, end: end, confidence: 0.9)
        }
    }

    /// The system track of the replay scenario, as the sidecar logged it with `BIRCHER_DEBUG_TOKENS=1`.
    private var sentenceBeforeTheSilence: [Token] {
        timed([
            (" Pri", 1.52), ("ya", 2.08), (" su", 2.40), ("gg", 2.48), ("este", 2.56), ("d", 2.72), (" we", 2.88),
            (" m", 3.04), ("ove", 3.12), (" the", 3.28), (" bet", 3.44), ("a", 3.60), (" to", 3.92), (" Mar", 4.08),
            ("ch", 4.24), (" ", 4.40), ("1", 4.48), ("5", 4.64), (".", 4.88),
        ])
    }

    func testASecondReadingOfTheLastWordIsNotANewWord() {
        var committer = WordCommitter()
        var committed = committer.apply(retained: 0, stable: 15, newTokens: sentenceBeforeTheSilence, terminal: false).committed
        committed += committer.apply(retained: 19, stable: 15, newTokens: [], terminal: false).committed
        let secondReading = timed([(" ", 4.32), ("1", 4.40), ("5", 4.56), ("th", 4.80), (".", 5.04)])
        let afterSilence = committer.apply(retained: 19, stable: 19, newTokens: secondReading, terminal: false)
        XCTAssertEqual(afterSilence.provisional.map(\.w), ["15."])
        committed += afterSilence.committed
        committed += committer.apply(retained: 24, stable: 24, newTokens: [], terminal: true).committed
        XCTAssertEqual(
            committed.map(\.w), ["Priya", "suggested", "we", "move", "the", "beta", "to", "March", "15."])
    }

    /// In the sweep-3.2 recording the second reading started one frame after the retained word.
    func testASecondReadingThatStartsInsideTheLastWordIsNotANewWord() {
        var committer = WordCommitter()
        var committed = committer.apply(retained: 0, stable: 15, newTokens: sentenceBeforeTheSilence, terminal: false).committed
        committed += committer.apply(retained: 19, stable: 15, newTokens: [], terminal: false).committed
        let secondReading = timed([(" ", 4.48), ("1", 4.56), ("5", 4.64), ("th", 4.80), (".", 5.04)])
        committed += committer.apply(retained: 19, stable: 19, newTokens: secondReading, terminal: false).committed
        committed += committer.apply(retained: 24, stable: 24, newTokens: [], terminal: true).committed
        XCTAssertEqual(
            committed.map(\.w), ["Priya", "suggested", "we", "move", "the", "beta", "to", "March", "15."])
    }

    func testAPeriodOnTheFrameOfTheLastLetterStillEndsTheLastWord() {
        var committer = WordCommitter()
        _ = committer.apply(
            retained: 0, stable: 15, newTokens: Array(sentenceBeforeTheSilence.dropLast()), terminal: false)
        let delta = committer.apply(retained: 18, stable: 15, newTokens: timed([(".", 4.64)]), terminal: false)
        XCTAssertEqual(delta.provisional.map(\.w), ["March", "15."])
    }

    /// With room noise, Parakeet put the period of this sentence at 5.76 s, 1.2 s after the last letter.
    func testASentenceThatStartsBeforeALatePeriodIsNewSpeech() {
        var committer = WordCommitter()
        let sentence = Array(sentenceBeforeTheSilence.dropLast(2)) + timed([("5", 4.56), (".", 5.76)])
        _ = committer.apply(retained: 0, stable: 15, newTokens: sentence, terminal: false)
        let next = timed([(" We", 5.60), (" have", 5.84), (" not", 6.08), (" de", 6.32), ("cided", 6.48)])
        let delta = committer.apply(retained: 19, stable: 22, newTokens: next, terminal: false)
        XCTAssertEqual(delta.committed.map(\.w), ["March", "15.", "We", "have"])
        XCTAssertEqual(delta.provisional.map(\.w), ["not", "decided"])
    }

    /// The period is the last retained token. The next revision holds only two words, so it reaches 1 frame
    /// past the period, and its first word starts before the period.
    func testTheFirstWordsOfASentenceAfterALatePeriodStayInAShortRevision() {
        var committer = WordCommitter()
        let sentence = timed([(" Mar", 4.08), ("ch", 4.24), (" ", 4.40), ("1", 4.48), ("5", 4.56), (".", 5.76)])
        var committed = committer.apply(retained: 0, stable: 2, newTokens: sentence, terminal: false).committed
        let start = timed([(" We", 5.60), (" have", 5.84)])
        committed += committer.apply(retained: 6, stable: 6, newTokens: start, terminal: false).committed
        let rest = timed([(" not", 6.08), (" de", 6.32), ("cided", 6.48)])
        committed += committer.apply(retained: 8, stable: 8, newTokens: rest, terminal: false).committed
        committed += committer.apply(retained: 11, stable: 11, newTokens: [], terminal: true).committed
        XCTAssertEqual(committed.map(\.w), ["March", "15.", "We", "have", "not", "decided"])
    }

    func testAnotherWordOnTheFrameOfTheLastWordStays() {
        var committer = WordCommitter()
        let before = timed([(" go", 3.76), (" to", 3.92)])
        var committed = committer.apply(retained: 0, stable: 1, newTokens: before, terminal: false).committed
        let after = timed([(" a", 3.92), (" bar", 4.16)])
        committed += committer.apply(retained: 2, stable: 2, newTokens: after, terminal: false).committed
        committed += committer.apply(retained: 4, stable: 4, newTokens: [], terminal: true).committed
        XCTAssertEqual(committed.map(\.w), ["go", "to", "a", "bar"])
    }

    func testEventEncodesToTheProtocolShape() throws {
        let delta = WordDelta(committed: [Word(w: "Hi", s: 1.23456, e: 1.5, c: 0.912)], provisional: [])
        let json = String(data: try JSONEncoder().encode(Events.Words(track: "mic", delta: delta)), encoding: .utf8)!
        XCTAssertTrue(json.contains("\"type\":\"words\""), json)
        XCTAssertTrue(json.contains("\"s\":1.235"), json)
        XCTAssertTrue(json.contains("\"c\":0.91"), json)
    }
}
