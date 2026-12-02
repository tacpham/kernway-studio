// swift-tools-version:6.0
import PackageDescription

let package = Package(
    name: "CoverageShop",
    platforms: [.macOS(.v13)],
    targets: [
        .target(name: "Shop"),
        .executableTarget(name: "ShopApp", dependencies: ["Shop"]),
        .testTarget(name: "ShopTests", dependencies: ["Shop"]),
    ]
)
