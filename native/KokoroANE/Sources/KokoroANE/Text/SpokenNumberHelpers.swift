// Derived from FluidAudio (Apache-2.0), commit 0b1f46289fe2; modified for ReadAloud. See NOTICE.
import Foundation

// Helpers SayAsInterpreter needs, from FluidAudio TTS/SSML/SSMLTypes.swift.

let spellOutFormatter: NumberFormatter = {
    let formatter = NumberFormatter()
    formatter.numberStyle = .spellOut
    formatter.locale = Locale(identifier: "en_US_POSIX")
    formatter.maximumFractionDigits = 0
    formatter.roundingMode = .down
    return formatter
}()

let digitWords = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine"]

/// Convert a digit character to its word representation
func digitToWord(_ char: Character) -> String? {
    guard let digit = Int(String(char)), digit >= 0, digit <= 9 else { return nil }
    return digitWords[digit]
}
