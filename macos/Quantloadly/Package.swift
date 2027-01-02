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
        .executableTarget(
            name: "QuantloadlyDesktop",
            dependencies: ["QuantloadlyIPC"],
            path: "Sources",
            exclude: ["IPCClient"]
        ),
        .executableTarget(name: "QuantloadlyHelper", dependencies: ["QuantloadlyIPC"], path: "DaemonSources"),
        .testTarget(
            name: "QuantloadlyIPCTests",
            dependencies: ["QuantloadlyIPC", "QuantloadlyDesktop", "QuantloadlyHelper"],
            path: "Tests/IPCClientTests"
        )
    ],
    swiftLanguageModes: [.v6]
)
