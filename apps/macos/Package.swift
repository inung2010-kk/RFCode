// swift-tools-version: 6.0
import PackageDescription

// RF Code macOS app. No external Swift packages (see apps/macos/README.md).
let package = Package(
    name: "RFCode",
    platforms: [.macOS("27.0")],
    products: [
        .executable(name: "RFCode", targets: ["RFCodeApp"]),
    ],
    targets: [
        // Engine transport (S2). Foundation/Darwin only — no SwiftUI or AppKit.
        .target(name: "RFEngineKit"),
        .target(name: "RFCodeUI", dependencies: ["RFEngineKit"]),
        .executableTarget(name: "RFCodeApp", dependencies: ["RFCodeUI", "RFEngineKit"]),
        .testTarget(name: "RFCodeUITests", dependencies: ["RFCodeUI", "RFEngineKit"]),
        .testTarget(name: "RFEngineKitTests", dependencies: ["RFEngineKit"]),
        // Test-only engine stand-in (never shipped in release); package-app.sh --allow-stub.
        .executableTarget(name: "rf-stub-engine", path: "TestSupport/rf-stub-engine"),
        .testTarget(name: "PackagingTests"),
    ],
    swiftLanguageModes: [.v6]
)
