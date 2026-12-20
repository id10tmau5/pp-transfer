// swift-tools-version:5.9
// =============================================================================
// File        : Package.swift
// Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
// Description : Swift Package manifest. One shared engine (PPTransferCore)
//               used by the SwiftUI app (PPTransferApp) and the command-line
//               tool (pptransfer). No third-party dependencies on purpose:
//               nothing to audit beyond this repository.
// Author      : Rocky Cooper (id10tmau5)
// Version     : 3.0.0
// Created     : 2026-12-20
// License     : MIT
// =============================================================================

import PackageDescription

let package = Package(
    name: "PPTransfer",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "PPTransferApp", targets: ["PPTransferApp"]),
        .executable(name: "pptransfer", targets: ["pptransfer"]),
        .library(name: "PPTransferCore", targets: ["PPTransferCore"])
    ],
    targets: [
        .target(name: "PPTransferCore"),
        .executableTarget(name: "pptransfer", dependencies: ["PPTransferCore"]),
        .executableTarget(name: "PPTransferApp", dependencies: ["PPTransferCore"]),
        .testTarget(name: "PPTransferCoreTests", dependencies: ["PPTransferCore"])
    ]
)
