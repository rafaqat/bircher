import Accelerate

/// Silences the cleaned mic where the echo stages took almost everything off the raw mic.
///
/// What the stages leave of pure echo is 25 dB or more below the raw mic, and Parakeet sometimes reads words
/// in it. A user who speaks over the echo stays far above that level, also 24 dB below the echo. A frame
/// passes when the cleaned level is within `dropDecibels` of the raw level, and frames near a passing frame
/// stay, so the quiet start and end of a word are kept. The output has one sample for each input sample, in
/// order, `hangFrames + smoothFrames` frames late.
public struct ResidualGate {
    public struct Config: Sendable {
        public var frame = 320
        public var dropDecibels: Float = 20
        /// The levels of a frame are sums over this many frames on each side.
        public var smoothFrames = 2
        /// A frame stays when a frame this near passes.
        public var hangFrames = 10

        public init() {}
    }

    private let config: Config
    private let ratio: Float
    /// Samples from frame `next` on.
    private var clean: [Float] = []
    private var raw: [Float] = []
    /// Energies of the whole frames from frame `origin` on.
    private var cleanEnergy: [Float] = []
    private var rawEnergy: [Float] = []
    private var origin = 0
    private var next = 0

    public init(config: Config = Config()) {
        self.config = config
        ratio = pow(10, -config.dropDecibels / 10)
    }

    /// `raw` is the mic audio at the positions of `clean`.
    public mutating func process(clean: [Float], raw: [Float]) -> [Float] {
        precondition(clean.count == raw.count)
        self.clean.append(contentsOf: clean)
        self.raw.append(contentsOf: raw)
        measure(partial: false)
        let reach = config.hangFrames + config.smoothFrames
        let decided = max(next, known - reach)
        return release(frames: decided - next)
    }

    public mutating func finish() -> [Float] {
        measure(partial: true)
        return release(frames: known - next)
    }

    private var known: Int { origin + cleanEnergy.count }

    private mutating func measure(partial: Bool) {
        var start = (known - next) * config.frame
        while start + config.frame <= clean.count || (partial && start < clean.count) {
            let count = min(config.frame, clean.count - start)
            cleanEnergy.append(energy(clean, start, count))
            rawEnergy.append(energy(raw, start, count))
            start += count
        }
    }

    private func energy(_ samples: [Float], _ start: Int, _ count: Int) -> Float {
        var sum: Float = 0
        samples.withUnsafeBufferPointer { vDSP_svesq($0.baseAddress! + start, 1, &sum, vDSP_Length(count)) }
        return sum
    }

    private func passes(_ frame: Int) -> Bool {
        let near = max(origin, frame - config.smoothFrames)...min(known - 1, frame + config.smoothFrames)
        let cleanLevel = near.reduce(Float(0)) { $0 + cleanEnergy[$1 - origin] }
        let rawLevel = near.reduce(Float(0)) { $0 + rawEnergy[$1 - origin] }
        return cleanLevel > ratio * rawLevel
    }

    private mutating func release(frames: Int) -> [Float] {
        guard frames > 0 else { return [] }
        let count = min(frames * config.frame, clean.count)
        var out = Array(clean[..<count])
        for index in 0..<frames {
            let frame = next + index
            let near = max(origin, frame - config.hangFrames)...min(known - 1, frame + config.hangFrames)
            if !near.contains(where: passes) {
                let start = index * config.frame
                for position in start..<min(start + config.frame, count) { out[position] = 0 }
            }
        }
        clean.removeFirst(count)
        raw.removeFirst(count)
        next += frames
        let unused = next - config.hangFrames - config.smoothFrames - origin
        if unused > 0 {
            cleanEnergy.removeFirst(unused)
            rawEnergy.removeFirst(unused)
            origin += unused
        }
        return out
    }
}
