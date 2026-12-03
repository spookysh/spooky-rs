// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "SpookyCore",
    platforms: [
        .iOS(.v17),
        .macOS(.v14),
    ],
    products: [
        .library(
            name: "SpookyCore",
            targets: ["SpookyCore"]
        ),
    ],
    targets: [
        .binaryTarget(
            name: "SpookyFFI",
            path: "SpookyCore.xcframework"
        ),
        .target(
            name: "SpookyCore",
            dependencies: ["SpookyFFI"],
            path: "Sources/SpookyCore",
            swiftSettings: [
                .swiftLanguageMode(.v6),
            ]
        ),
    ]
)
