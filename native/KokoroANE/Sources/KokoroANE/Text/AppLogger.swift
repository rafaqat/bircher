import os

/// Minimal stand-in for FluidAudio's `AppLogger`, backed by `os.Logger`.
struct AppLogger: Sendable {
    private let logger: Logger

    init(subsystem: String = "com.readaloud.kokoroane", category: String) {
        logger = Logger(subsystem: subsystem, category: category)
    }

    func debug(_ message: String) { logger.debug("\(message, privacy: .public)") }
    func info(_ message: String) { logger.info("\(message, privacy: .public)") }
    func warning(_ message: String) { logger.warning("\(message, privacy: .public)") }
    func error(_ message: String) { logger.error("\(message, privacy: .public)") }
}
