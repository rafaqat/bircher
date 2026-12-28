import Accelerate

/// Removes the linear part of the speaker echo from the mic track, before the echo model sees it.
///
/// From real laptop speakers, LocalVQE alone can leave speech that Parakeet still reads. The path from the
/// system audio to the microphone is close to a fixed filter, so a filter fitted by least squares takes 10 to
/// 15 dB off the echo, and LocalVQE removes the rest.
///
/// Every `refitFrames` the filter is fitted again on the last `windowFrames`, at the lag where the reference
/// matches the mic best. A sample is cleaned with the newest filter, so the output is not delayed once a filter
/// exists. Before the first filter, audio with system audio in it waits one time, for at most `maxHoldFrames`,
/// so the first fit also cleans the start. The output has one sample for each input sample, in order.
public struct LinearEchoCanceller {
    public struct Config: Sendable {
        /// Filter length. The speaker-to-mic response of a laptop is shorter than 64 ms.
        public var taps = 1_024
        /// The echo can come this long after its reference sample. The reference already leads the mic by
        /// `ReferenceAligner.defaultLeadFrames`.
        public var maxLagFrames = 16_000
        /// The filter starts this long before the strongest lag.
        public var preEchoFrames = 160
        public var windowFrames = 16 * 16_000
        public var refitFrames = 16_000
        /// A fit needs this much system audio in its window. With less, the filter would also fit the user's voice.
        public var minFitFrames = 2 * 16_000
        public var maxHoldFrames = 4 * 16_000
        /// Mean square above which a 10 ms frame of the reference counts as system audio, about -60 dBFS.
        public var floor: Float = 1e-6
        /// Added to the zero-lag autocorrelation, as a share of it. Speech leaves some frequencies almost empty.
        public var loading = 1e-5

        public init() {}
    }

    private struct Filter {
        /// The taps in reverse order, as `vDSP_conv` correlates.
        var reversedTaps: [Float]
        /// The reference sample `first` positions before a mic sample meets tap 0.
        var first: Int
        var lag: Int
    }

    private let config: Config
    private let correlator: Correlator
    /// Samples at positions `base ..< base + mic.count`.
    private var mic: [Float] = []
    private var reference: [Float] = []
    private var base = 0
    private var released = 0
    private var lastFit = 0
    private var filter: Filter?
    private var holds = true

    public init(config: Config = Config()) {
        self.config = config
        correlator = Correlator(
            frames: config.windowFrames, lags: config.maxLagFrames + config.taps)
    }

    private var received: Int { base + mic.count }

    public mutating func process(_ audio: AlignedAudio) -> AlignedAudio {
        mic.append(contentsOf: audio.mic)
        reference.append(contentsOf: audio.reference)
        refit()
        if filter == nil, received - released >= config.maxHoldFrames { holds = false }
        let waits = filter == nil && holds && systemFrames(in: window) > 0
        let out = waits ? AlignedAudio(mic: [], reference: []) : release(upTo: received)
        forget()
        return out
    }

    /// The samples that still wait.
    public mutating func finish() -> AlignedAudio {
        release(upTo: received)
    }

    private var window: Range<Int> { max(base, received - config.windowFrames)..<received }

    private func systemFrames(in positions: Range<Int>) -> Int {
        var count = 0
        reference.withUnsafeBufferPointer { samples in
            var start = positions.lowerBound - base
            let end = positions.upperBound - base
            while start + 160 <= end {
                var meanSquare: Float = 0
                vDSP_measqv(samples.baseAddress! + start, 1, &meanSquare, 160)
                if meanSquare > config.floor { count += 160 }
                start += 160
            }
        }
        return count
    }

    private mutating func refit() {
        let due = filter == nil ? received > released : received - lastFit >= config.refitFrames
        guard due, systemFrames(in: window) >= config.minFitFrames else { return }
        let positions = (window.lowerBound - base)..<(window.upperBound - base)
        let (auto, cross) = correlator.correlate(mic: mic[positions], reference: reference[positions])
        var lag = 0
        for candidate in 1..<config.maxLagFrames where abs(cross[candidate]) > abs(cross[lag]) {
            lag = candidate
        }
        // One window of music or of the user's speech can put the peak anywhere, so the lag changes only for
        // a clearly stronger peak.
        if let kept = filter?.lag, abs(cross[lag]) < 1.5 * abs(cross[kept]) { lag = kept }
        let first = max(0, lag - config.preEchoFrames)
        var loaded = Array(auto[..<config.taps])
        loaded[0] *= 1 + config.loading
        let taps = solveToeplitz(loaded, Array(cross[first..<first + config.taps]))
        filter = Filter(reversedTaps: taps.reversed().map(Float.init), first: first, lag: lag)
        lastFit = received
    }

    private mutating func release(upTo end: Int) -> AlignedAudio {
        let positions = (released - base)..<(end - base)
        var out = AlignedAudio(mic: Array(mic[positions]), reference: Array(reference[positions]))
        defer { released = end }
        guard let filter, !positions.isEmpty else { return out }
        // Echo sample j is the sum of taps[k] * reference[released + j - first - k].
        let start = released - filter.first - (config.taps - 1)
        var segment = [Float](repeating: 0, count: positions.count + config.taps - 1)
        let known = (lower: max(start, base), upper: end - filter.first)
        if known.lower < known.upper {
            segment.replaceSubrange(
                (known.lower - start)..<(known.upper - start),
                with: reference[(known.lower - base)..<(known.upper - base)])
        }
        var echo = [Float](repeating: 0, count: positions.count)
        vDSP_conv(segment, 1, filter.reversedTaps, 1, &echo, 1, vDSP_Length(positions.count), vDSP_Length(config.taps))
        vDSP_vsub(echo, 1, out.mic, 1, &out.mic, 1, vDSP_Length(positions.count))
        return out
    }

    /// Drops the history that no fit and no filter can reach.
    private mutating func forget() {
        let needed = min(received - config.windowFrames, released - config.maxLagFrames - config.taps)
        let excess = needed - base
        guard excess >= 16_000 else { return }
        mic.removeFirst(excess)
        reference.removeFirst(excess)
        base += excess
    }
}

/// Solves `T x = p`, where `T` is the symmetric Toeplitz matrix with the first row `r` (Levinson recursion).
func solveToeplitz(_ r: [Double], _ p: [Double]) -> [Double] {
    let n = p.count
    var x = [Double](repeating: 0, count: n)
    guard n > 0, r[0] > 0 else { return x }
    var predictor = [Double](repeating: 0, count: n)
    var next = predictor
    var error = r[0]
    x[0] = p[0] / r[0]
    for m in 1..<n {
        var acc = r[m]
        for i in 0..<(m - 1) { acc += predictor[i] * r[m - 1 - i] }
        let k = -acc / error
        for i in 0..<(m - 1) { next[i] = predictor[i] + k * predictor[m - 2 - i] }
        next[m - 1] = k
        swap(&predictor, &next)
        error *= 1 - k * k
        guard error > 0 else { break }
        var dot = 0.0
        for i in 0..<m { dot += x[i] * r[m - i] }
        let delta = (p[m] - dot) / error
        for i in 0..<m { x[i] += delta * predictor[m - 1 - i] }
        x[m] = delta
    }
    return x
}

/// The autocorrelation of the reference and its cross-correlation with the mic, through one FFT size that
/// holds the longest window. `cross[l]` is the sum of `reference[n] * mic[n + l]`.
private final class Correlator {
    private let size: Int
    private let lags: Int
    private let forward: vDSP_DFT_Setup
    private let inverse: vDSP_DFT_Setup

    init(frames: Int, lags: Int) {
        var size = 16
        while size < frames + lags { size *= 2 }
        self.size = size
        self.lags = lags
        forward = vDSP_DFT_zop_CreateSetupD(nil, vDSP_Length(size), .FORWARD)!
        inverse = vDSP_DFT_zop_CreateSetupD(nil, vDSP_Length(size), .INVERSE)!
    }

    deinit {
        vDSP_DFT_DestroySetupD(forward)
        vDSP_DFT_DestroySetupD(inverse)
    }

    func correlate(mic: ArraySlice<Float>, reference: ArraySlice<Float>) -> (auto: [Double], cross: [Double]) {
        let zeros = [Double](repeating: 0, count: size)
        let (referenceReal, referenceImaginary) = transform(forward, padded(reference), zeros)
        let (micReal, micImaginary) = transform(forward, padded(mic), zeros)
        let (power, _) = conjugateProduct(referenceReal, referenceImaginary, referenceReal, referenceImaginary)
        let (crossReal, crossImaginary) = conjugateProduct(referenceReal, referenceImaginary, micReal, micImaginary)
        let auto = transform(inverse, power, zeros).real
        let cross = transform(inverse, crossReal, crossImaginary).real
        return (Array(auto[..<lags]), Array(cross[..<lags]))
    }

    /// `conj(a) * b` for each bin.
    private func conjugateProduct(
        _ aReal: [Double], _ aImaginary: [Double], _ bReal: [Double], _ bImaginary: [Double]
    ) -> (real: [Double], imaginary: [Double]) {
        var real = [Double](repeating: 0, count: size)
        var imaginary = real
        var aReal = aReal, aImaginary = aImaginary, bReal = bReal, bImaginary = bImaginary
        aReal.withUnsafeMutableBufferPointer { ar in
            aImaginary.withUnsafeMutableBufferPointer { ai in
                bReal.withUnsafeMutableBufferPointer { br in
                    bImaginary.withUnsafeMutableBufferPointer { bi in
                        real.withUnsafeMutableBufferPointer { cr in
                            imaginary.withUnsafeMutableBufferPointer { ci in
                                var a = DSPDoubleSplitComplex(realp: ar.baseAddress!, imagp: ai.baseAddress!)
                                var b = DSPDoubleSplitComplex(realp: br.baseAddress!, imagp: bi.baseAddress!)
                                var c = DSPDoubleSplitComplex(realp: cr.baseAddress!, imagp: ci.baseAddress!)
                                vDSP_zvmulD(&a, 1, &b, 1, &c, 1, vDSP_Length(size), -1)
                            }
                        }
                    }
                }
            }
        }
        return (real, imaginary)
    }

    private func padded(_ samples: ArraySlice<Float>) -> [Double] {
        var out = [Double](repeating: 0, count: size)
        samples.withUnsafeBufferPointer { source in
            vDSP_vspdp(source.baseAddress!, 1, &out, 1, vDSP_Length(source.count))
        }
        return out
    }

    private func transform(_ setup: vDSP_DFT_Setup, _ real: [Double], _ imaginary: [Double]) -> (real: [Double], imaginary: [Double]) {
        var outReal = [Double](repeating: 0, count: size)
        var outImaginary = outReal
        vDSP_DFT_ExecuteD(setup, real, imaginary, &outReal, &outImaginary)
        return (outReal, outImaginary)
    }
}
