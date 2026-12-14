// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "MrTrial",
    platforms: [
        .macOS(.v13)
    ],
    products: [
        .executable(
            name: "MrTrial",
            targets: ["MrTrial"]
        )
    ],
    targets: [
        .executableTarget(
            name: "MrTrial",
            path: "Sources"
        ),
        .testTarget(
            name: "MrTrialTests",
            dependencies: ["MrTrial"],
            path: "Tests/MrTrialTests"
        )
    ]
)
