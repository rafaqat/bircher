import Foundation
import Testing
@testable import KokoroANE

/// Plural initialisms: `LLMs`, `PDFs`, `GPUs`. The trailing lowercase `s`
/// fails the all-caps candidate check, so before the plural rule the whole
/// token reached BART G2P, which sounded it out as a word (`LLMs` → "elms").
/// The stem must be spelled as letter names with the `-s` clitic attached by
/// the same phonology as the possessive rule.
@Suite(.serialized, .timeLimit(.minutes(10)))
struct PluralInitialismTests {
    @Test func pluralInitialismsAreSpelledAsLetterNamesPlusClitic() async throws {
        let manager = try await SharedManager.shared.get()

        let frontend = try await manager.resolveFrontend(for: "LLMs rewrite PDFs on GPUs.")

        // Voiced after a letter name ending in a vowel or voiced consonant
        // (`LLMs` → …ɛmz, `GPUs` → …juz), voiceless after `F` (`PDFs` → …ɛfs).
        #expect(frontend.phonemes.contains("ˈɛl ˈɛl ˈɛmz"))
        #expect(frontend.phonemes.contains("pˈi dˈi ˈɛfs"))
        #expect(frontend.phonemes.contains("ʤˈi pˈi jˈuz"))
    }

    /// The letter-name overrides (`AI`, `US`) spell their plurals too; the
    /// bundled blended entry must not win just because the stem is in the
    /// lexicon.
    @Test func overriddenInitialismsSpellTheirPluralsToo() async throws {
        let manager = try await SharedManager.shared.get()

        let frontend = try await manager.resolveFrontend(for: "Two AIs met.")

        #expect(frontend.phonemes.contains("ˈA ˈIz"))
    }

    /// A possessive initialism already worked through the possessive stem
    /// rule; it must keep working alongside the plural rule.
    @Test func possessiveInitialismsKeepTheirSpelling() async throws {
        let manager = try await SharedManager.shared.get()

        let frontend = try await manager.resolveFrontend(for: "The LLM's answer.")

        #expect(frontend.phonemes.contains("ˈɛl ˈɛl ˈɛmz"))
    }

    /// Ordinary plurals of real words must not be touched by the rule: a
    /// lexicon word like `cats` still resolves as a word, not letters.
    @Test func ordinaryPluralsAreNotSpelled() async throws {
        let manager = try await SharedManager.shared.get()

        let frontend = try await manager.resolveFrontend(for: "Cats sleep.")

        #expect(!frontend.phonemes.contains("ˈɛs"))  // no letter-name "C" spelling
        #expect(frontend.phonemes.contains("kˈæts"))
    }
}
