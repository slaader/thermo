// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Thermo",
    platforms: [.macOS(.v15)],
    products: [
        .executable(name: "Thermo", targets: ["ThermoApp"]),
        .executable(name: "thermo-probe", targets: ["ThermoProbe"]),
        .executable(name: "thermo-trace", targets: ["ThermoTrace"]),
        .executable(name: "thermo-load", targets: ["ThermoLoad"])
    ],
    targets: [
        .target(name: "CThermo", publicHeadersPath: "include", linkerSettings: [.linkedFramework("IOKit"), .linkedFramework("CoreFoundation")]),
        .executableTarget(name: "ThermoApp", dependencies: ["CThermo"], swiftSettings: [.swiftLanguageMode(.v5)]),
        .executableTarget(name: "ThermoProbe", dependencies: ["CThermo"]),
        .executableTarget(name: "ThermoLoad", dependencies: ["CThermo"]),
        .executableTarget(name: "ThermoTrace", dependencies: ["CThermo"],
            cSettings: [.unsafeFlags(["-fblocks"])], linkerSettings: [.linkedLibrary("ktrace")])
    ]
)
