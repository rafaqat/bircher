import Foundation


public struct Token: Equatable, Sendable {
    public let piece: String
    public let start: Double
    public let end: Double
    public let confidence: Float

    public init(piece: String, start: Double, end: Double, confidence: Float) {
        self.piece = piece
        self.start = start
        self.end = end
        self.confidence = confidence
    }
}

public struct Word: Codable, Equatable, Sendable {
    public let w: String
    public let s: Double
    public let e: Double
    public let c: Float

    public init(w: String, s: Double, e: Double, c: Float) {
        self.w = w
        self.s = s
        self.e = e
        self.c = c
    }
}

public struct WordDelta: Equatable, Sendable {
    public let committed: [Word]
    public let provisional: [Word]

    public init(committed: [Word], provisional: [Word]) {
        self.committed = committed
        self.provisional = provisional
    }
}

/// Turns FluidAudio's strict token revisions into append-only committed words plus a replaceable tail.
///
/// A token below `stableTokenCount` never changes, but a stable token can be the first piece of a word whose
/// next piece is still provisional. So a word commits only when the token after it is stable and starts a
/// new word. The terminal revision commits everything.
public struct WordCommitter: Sendable {
    private var tokens: [Token] = []
    public private(set) var committedTokenCount = 0

    public init() {}

    public mutating func apply(retained: Int, stable: Int, newTokens: [Token], terminal: Bool) -> WordDelta {
        let keep = max(retained, committedTokenCount)
        let skipped = keep - retained
        let added = Self.withoutSecondReading(newTokens, after: tokens.prefix(retained))
        tokens = Array(tokens.prefix(keep)) + added.dropFirst(skipped)

        let stableEnd = terminal ? tokens.count : min(max(stable, committedTokenCount), tokens.count)
        var boundary = committedTokenCount
        if terminal {
            boundary = tokens.count
        } else if stableEnd > committedTokenCount {
            for index in stride(from: stableEnd - 1, to: committedTokenCount, by: -1)
            where Self.startsWord(tokens[index].piece) {
                boundary = index
                break
            }
        }

        let committed = Self.words(tokens[committedTokenCount..<boundary])
        committedTokenCount = boundary
        return WordDelta(committed: committed, provisional: Self.words(tokens[boundary...]))
    }

    /// FluidAudio's encoder frame, the unit of its token times.
    static let frameSeconds = 0.08
    /// FluidAudio lets a window replace the last word only when a token of the window starts more than this
    /// many frames after the last token it holds (`redecodeEmissionJitterFrames`).
    static let reachFrames = 5

    /// The new tokens of a revision, with a second reading of the last retained word blanked.
    ///
    /// FluidAudio decodes the last word again in every window that still holds it. When the window has no
    /// later speech, FluidAudio keeps its copy of the word. If the model spelled the word differently this
    /// time ("15." then "15th."), FluidAudio appends the new reading too. That happens after a long silence.
    /// Such a reading is a word that starts before the end of the last retained word and begins the same way,
    /// in a revision that ends within `reachFrames` of the last retained token. Without the text
    /// rule, the first words of the next sentence go too when the model timed them on or before that word. A
    /// period that arrives alone is not a word and stays. The blanks keep the token counts equal to
    /// FluidAudio's, which every later revision uses.
    static func withoutSecondReading(_ newTokens: [Token], after retained: ArraySlice<Token>) -> [Token] {
        guard let last = retained.last, let newest = newTokens.last,
              ((newest.start - last.start) / frameSeconds).rounded() <= Double(reachFrames),
              let lastWord = lastWord(retained)
        else { return newTokens }
        var tokens = newTokens
        let starts = newTokens.indices.filter { startsWord(newTokens[$0].piece) }
        for (number, from) in starts.enumerated() {
            let to = number + 1 < starts.count ? starts[number + 1] : newTokens.count
            guard let word = words(newTokens[from..<to]).first, word.s < lastWord.e,
                  beginTheSameWay(word.w, lastWord.w)
            else { continue }
            for index in from..<to {
                let token = newTokens[index]
                tokens[index] = Token(piece: "", start: token.start, end: token.end, confidence: token.confidence)
            }
        }
        return tokens
    }

    /// "15." and "15th." begin the same way: of their letters and digits, one run starts the other.
    static func beginTheSameWay(_ a: String, _ b: String) -> Bool {
        let cores = [a, b].map { $0.lowercased().filter { $0.isLetter || $0.isNumber } }
        return !cores[0].isEmpty && !cores[1].isEmpty && (cores[0].hasPrefix(cores[1]) || cores[1].hasPrefix(cores[0]))
    }

    static func lastWord(_ tokens: ArraySlice<Token>) -> Word? {
        var end = tokens.endIndex
        while end > tokens.startIndex {
            let start = tokens[..<end].lastIndex(where: { startsWord($0.piece) }) ?? tokens.startIndex
            if let word = words(tokens[start..<end]).last { return word }
            end = start
        }
        return nil
    }

    static let ignoredPieces: Set<String> = ["", "<blank>", "<pad>", "<unk>"]

    static func startsWord(_ piece: String) -> Bool {
        piece.hasPrefix("\u{2581}") || piece.hasPrefix(" ")
    }

    static func words(_ slice: ArraySlice<Token>) -> [Word] {
        var words: [Word] = []
        var text = ""
        var start = 0.0
        var end = 0.0
        var confidence: Float = 1

        func flush() {
            let trimmed = text.trimmingCharacters(in: .whitespaces)
            if !trimmed.isEmpty {
                words.append(Word(w: trimmed, s: start, e: end, c: confidence))
            }
        }

        for token in slice where !ignoredPieces.contains(token.piece) {
            if startsWord(token.piece) || text.isEmpty {
                flush()
                text = String(token.piece.drop(while: { $0 == "\u{2581}" || $0 == " " }))
                start = token.start
                confidence = token.confidence
            } else {
                text += token.piece
                confidence = min(confidence, token.confidence)
            }
            end = token.end
        }
        flush()
        return words
    }
}
