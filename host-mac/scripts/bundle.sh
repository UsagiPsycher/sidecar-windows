#!/bin/sh
# Builds HostApp and wraps it into "Sidecar Windows Host.app" (macOS only).
#
#   scripts/bundle.sh                 # release build for this Mac's architecture
#   UNIVERSAL=1 scripts/bundle.sh     # arm64 + x86_64
#   SIGN_IDENTITY="Apple Development: …" scripts/bundle.sh
#
# Screen Recording and Accessibility permissions are tied to the code signature. With the
# default ad-hoc signature ("-") macOS asks again after every rebuild; a stable identity
# (any Apple Development certificate) avoids that.
set -eu
cd "$(dirname "$0")/.."

ARCH_FLAGS=""
if [ "${UNIVERSAL:-0}" = "1" ]; then ARCH_FLAGS="--arch arm64 --arch x86_64"; fi
# shellcheck disable=SC2086
swift build -c release $ARCH_FLAGS
BIN_DIR=$(swift build -c release $ARCH_FLAGS --show-bin-path)

APP="build/Sidecar Windows Host.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN_DIR/HostApp" "$APP/Contents/MacOS/HostApp"
cp Resources/Info.plist "$APP/Contents/Info.plist"
codesign --force --options runtime --sign "${SIGN_IDENTITY:--}" "$APP"
echo "Built: $APP"
