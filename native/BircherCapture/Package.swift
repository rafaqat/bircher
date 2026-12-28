// swift-tools-version:6.0
import PackageDescription

let v5: [SwiftSetting] = [.swiftLanguageMode(.v5)]

let package = Package(
    name: "BircherCapture",
    platforms: [.macOS("14.2")],
    dependencies: [
        .package(url: "https://github.com/FluidInference/FluidAudio.git", from: "0.18.4"),
    ],
    targets: [
        .target(name: "BircherCaptureCore", swiftSettings: v5),
        .executableTarget(
            name: "bircher-capture",
            dependencies: [
                "BircherCaptureCore",
                .product(name: "FluidAudio", package: "FluidAudio"),
            ],
            exclude: ["Info.plist"],
            swiftSettings: v5,
            linkerSettings: [
                .unsafeFlags(["-Xlinker", "-sectcreate", "-Xlinker", "__TEXT", "-Xlinker", "__info_plist", "-Xlinker", "Sources/bircher-capture/Info.plist"]),
            ]
        ),
        .testTarget(name: "BircherCaptureCoreTests", dependencies: ["BircherCaptureCore"], swiftSettings: v5),
    ]
)
