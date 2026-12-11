// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Quantloadly",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .library(
            name: "QuantloadlyIPC",
            targets: ["QuantloadlyIPC"]
        )
    ],
    targets: [
        .target(
            name: "QuantloadlyIPC",
            path: "Sources/IPCClient"
        ),
        .testTarget(
            name: "QuantloadlyIPCTests",
            dependencies: ["QuantloadlyIPC"],
            path: "Tests/IPCClientTests"
        )
    ],
    swiftLanguageModes: [.v6]
)
