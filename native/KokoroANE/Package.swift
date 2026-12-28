// swift-tools-version: 6.0
import PackageDescription

// Kokoro-82M on Core ML with Neural Engine placement, English only.
// Derived from FluidAudio's KokoroAne (Apache-2.0); see NOTICE.
let package = Package(
    name: "KokoroANE",
    platforms: [.macOS(.v15), .iOS(.v18)],
    products: [
        .library(name: "KokoroANE", targets: ["KokoroANE"]),
    ],
    targets: [
        .target(name: "KokoroANE"),
        .testTarget(
            name: "KokoroANETests",
            dependencies: ["KokoroANE"],
            resources: [.copy("Fixtures")]
        ),
    ]
)
