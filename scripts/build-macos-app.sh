#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

TRIPLE="$(rustc -vV | awk '/^host:/ { print $2 }')"
echo "Building heed-core (${TRIPLE})..."
cargo build --release --locked -p heed-core

mkdir -p desktop/src-tauri/binaries
cp target/release/heed-core "desktop/src-tauri/binaries/heed-core-${TRIPLE}"

echo "Building Heed.app..."
npm --prefix desktop run tauri -- build --bundles app

APP_MACOS="target/release/bundle/macos/Heed.app/Contents/MacOS"
if command -v swiftc >/dev/null 2>&1 && [ -f core/apple_afm/heed-afm.swift ]; then
  echo "Compiling and bundling heed-afm (Apple Foundation Models helper)..."
  swiftc -O -parse-as-library core/apple_afm/heed-afm.swift -o "${APP_MACOS}/heed-afm"
  chmod +x "${APP_MACOS}/heed-afm"
  if command -v codesign >/dev/null 2>&1; then
    codesign --force --sign - "${APP_MACOS}/heed-afm"
  fi
fi

echo "Done: ${ROOT}/target/release/bundle/macos/Heed.app"
