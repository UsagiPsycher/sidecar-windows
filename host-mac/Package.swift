// swift-tools-version:5.9
import PackageDescription

// HostCore is plain Swift + Foundation: it builds and tests on Linux too, which is how it is
// checked from the Windows/WSL side. The app itself needs macOS frameworks.
var targets: [Target] = [
    .target(name: "HostCore"),
    .testTarget(name: "HostCoreTests", dependencies: ["HostCore"]),
]
var products: [Product] = [.library(name: "HostCore", targets: ["HostCore"])]

#if os(macOS)
targets += [
    .target(
        name: "CGVirtualDisplayBridge",
        linkerSettings: [.linkedFramework("CoreGraphics")]
    ),
    .executableTarget(
        name: "HostApp",
        dependencies: ["HostCore", "CGVirtualDisplayBridge"],
        linkerSettings: [
            .linkedFramework("ScreenCaptureKit"),
            .linkedFramework("VideoToolbox"),
            .linkedFramework("CoreMedia"),
            .linkedFramework("Network"),
            .linkedFramework("ApplicationServices"),
        ]
    ),
]
products.append(.executable(name: "HostApp", targets: ["HostApp"]))
#endif

let package = Package(
    name: "SidecarWindowsHost",
    platforms: [.macOS(.v14)],
    products: products,
    targets: targets
)
