#!/usr/bin/env bash
# =============================================================================
# Script Name : build-app.sh
# Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
# Description : Builds a universal (Apple Silicon + Intel) "PP Transfer.app"
#               with the pptransfer CLI inside it, ad-hoc signs it, and
#               writes a zip plus SHA256SUMS.txt into dist/.
# Author      : Rocky Cooper (id10tmau5)
# Version     : 3.0.0
# Created     : 2026-12-20
# Usage       : scripts/build-app.sh [version]
# =============================================================================

set -euo pipefail

VERSION="${1:-$(cat VERSION)}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="$ROOT/dist"
APP="$DIST/PP Transfer.app"

# build_products: compiles both executables for arm64 and x86_64
build_products() {
    swift build -c release --arch arm64 --arch x86_64 --product PPTransferApp
    swift build -c release --arch arm64 --arch x86_64 --product pptransfer
    BIN="$(swift build -c release --arch arm64 --arch x86_64 --show-bin-path)"
}

# assemble_bundle: lays out the .app bundle and fills in Info.plist
assemble_bundle() {
    rm -rf "$DIST"
    mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
    cp "$BIN/PPTransferApp" "$APP/Contents/MacOS/PP Transfer"
    cp "$BIN/pptransfer" "$APP/Contents/Resources/pptransfer"
    sed "s/__VERSION__/${VERSION}/g" "$ROOT/packaging/Info.plist" > "$APP/Contents/Info.plist"
    plutil -lint "$APP/Contents/Info.plist"
    cp "$ROOT/LICENSE" "$APP/Contents/Resources/LICENSE.txt"
    cp "$BIN/pptransfer" "$DIST/pptransfer"
}

# sign_and_zip: ad-hoc signature (no Apple account needed), zip and checksums
sign_and_zip() {
    codesign --force --deep --sign - "$APP"
    codesign --verify --deep --strict "$APP"
    codesign --force --sign - "$DIST/pptransfer"
    lipo -info "$APP/Contents/MacOS/PP Transfer"
    ditto -c -k --keepParent "$APP" "$DIST/PP-Transfer-${VERSION}.zip"
    (cd "$DIST" && shasum -a 256 "PP-Transfer-${VERSION}.zip" pptransfer > SHA256SUMS.txt && cat SHA256SUMS.txt)
}

build_products
assemble_bundle
sign_and_zip
echo "Built $APP (version ${VERSION})"
