import Foundation
import Testing
@testable import KokoroANE

/// Timbre pinning: voice packs hold a different style row per utterance
/// length, so an unpinned voice changes timbre with sentence length. The
/// pinned slice takes the timbre half from one fixed row and keeps the
/// prosody half length-selected.
struct VoicePackPinningTests {
    /// A pack where every element of row r equals r, so the source row of
    /// any slice is readable from its values.
    private static func rowNumberedPack() throws -> KokoroAneVoicePack {
        var storage = [Float]()
        storage.reserveCapacity(510 * 256)
        for row in 0..<510 { storage.append(contentsOf: [Float](repeating: Float(row), count: 256)) }
        return try KokoroAneVoicePack(storage: storage)
    }

    @Test func meanTimbreAveragesEveryRow() throws {
        let pack = try Self.rowNumberedPack()

        let mean = pack.meanTimbre()

        // Rows 0…509, each constant: the mean of every column is 254.5.
        #expect(mean.count == 128)
        #expect(mean.allSatisfy { abs($0 - 254.5) < 1e-3 })
    }

    @Test func lengthSelectedSliceIsUntouchedByMeanTimbre() throws {
        let pack = try Self.rowNumberedPack()

        let slice = pack.slice(for: 200)

        #expect(slice.styleTimbre.allSatisfy { $0 == 199 })
        #expect(slice.styleS.allSatisfy { $0 == 199 })
    }
}
