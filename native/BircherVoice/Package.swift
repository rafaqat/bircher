// swift-tools-version: 6.0
import PackageDescription

// Speaks test sentences for the end-to-end checks. Not part of the app: it needs macOS 15, the capture
// sidecar supports 14.2. KokoroANE is ReadAloud's Kokoro package, copied unchanged into native/KokoroANE.
let package = Package(
    name: "BircherVoice",
    platforms: [.macOS(.v15)],
    dependencies: [
        .package(path: "../KokoroANE"),
    ],
    targets: [
        .executableTarget(
            name: "bircher-voice",
            dependencies: [.product(name: "KokoroANE", package: "KokoroANE")]
        ),
    ]
)
