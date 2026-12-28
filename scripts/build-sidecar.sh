#!/bin/sh
# Builds the Swift capture sidecar and places it where Tauri's externalBin expects it.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
swift build -c release --package-path "$root/native/BircherCapture"
mkdir -p "$root/src-tauri/binaries"
cp "$root/native/BircherCapture/.build/release/bircher-capture" "$root/src-tauri/binaries/bircher-capture-$(rustc -vV | sed -n 's/^host: //p')"
echo "sidecar: src-tauri/binaries/bircher-capture-$(rustc -vV | sed -n 's/^host: //p')"
