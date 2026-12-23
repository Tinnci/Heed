#!/usr/bin/env bash
set -euo pipefail

HEED_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
HEED_TARGET="${1:-$(rustc --print host-tuple)}"
cargo build -p heed-core --release --target "$HEED_TARGET" --manifest-path "$HEED_ROOT/Cargo.toml"
mkdir -p "$HEED_ROOT/desktop/src-tauri/binaries"
if [[ "$HEED_TARGET" == *windows* ]]; then
  cp "$HEED_ROOT/target/$HEED_TARGET/release/heed-core.exe" \
    "$HEED_ROOT/desktop/src-tauri/binaries/heed-core-$HEED_TARGET.exe"
else
  cp "$HEED_ROOT/target/$HEED_TARGET/release/heed-core" \
    "$HEED_ROOT/desktop/src-tauri/binaries/heed-core-$HEED_TARGET"
fi
