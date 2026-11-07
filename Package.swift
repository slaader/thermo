// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Thermo",
    platforms: [.macOS(.v15)],
    products: [
        .library(name: "ThermoCore", type: .static, targets: ["ThermoCore"]),
        .library(name: "CThermo", type: .static, targets: ["CThermo"]),
        .executable(name: "Thermo", targets: ["ThermoApp"]),
        .executable(name:"thermo-agent",targets:["ThermoAgent"]),
        .executable(name:"thermo-askpass",targets:["ThermoAskpass"]),
        .executable(name: "thermo-probe", targets: ["ThermoProbe"]),
        .executable(name: "thermo-trace", targets: ["ThermoTrace"]),
        .executable(name: "thermo-load", targets: ["ThermoLoad"]),
        .executable(name: "thermo-update-root", targets: ["ThermoUpdateRoot"])
    ],
    targets: [
        .target(name: "ThermoCore"),
        .executableTarget(name:"ThermoAgent"),
        .executableTarget(name:"ThermoAskpass"),
        .executableTarget(name:"ThermoUpdateRoot",dependencies:["ThermoCore"],swiftSettings:[.swiftLanguageMode(.v5)]),
        .testTarget(name: "ThermoCoreTests", dependencies: ["ThermoCore"], path: "Tests/ThermoCoreTests"),
        .target(name: "CThermo", publicHeadersPath: "include", linkerSettings: [.linkedFramework("IOKit"), .linkedFramework("CoreFoundation")]),
        .executableTarget(name: "ThermoApp", dependencies: ["CThermo","ThermoCore"], swiftSettings: [.swiftLanguageMode(.v5)]),
        .executableTarget(name: "ThermoProbe", dependencies: ["CThermo"]),
        .executableTarget(name: "ThermoLoad", dependencies: ["CThermo"]),
        .executableTarget(name: "ThermoTrace", dependencies: ["CThermo"],
            cSettings: [.unsafeFlags(["-fblocks"])], linkerSettings: [.linkedLibrary("ktrace")])
    ]
)
