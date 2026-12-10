#!/bin/sh
# Runs the HostCore tests. On a Mac this uses Xcode's swift. On Linux/WSL it looks for a toolchain
# in $SWIFT_HOME or ~/tools/swift-*/ (download: https://www.swift.org/install/linux/) and keeps
# the build folder out of the Windows drive, which is much faster.
set -eu
cd "$(dirname "$0")/../host-mac"
if ! command -v swift >/dev/null 2>&1; then
  for d in ${SWIFT_HOME:-} "$HOME"/tools/swift-*; do
    if [ -x "$d/usr/bin/swift" ]; then PATH="$d/usr/bin:$PATH"; break; fi
  done
fi
if [ "$(uname)" = "Darwin" ]; then
  exec swift test
fi
exec swift test --scratch-path "${TMPDIR:-/tmp}/scw-host-mac-build"
