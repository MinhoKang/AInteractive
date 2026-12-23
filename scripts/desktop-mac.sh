#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../desktop"
export CARGO_TARGET_DIR="$(cd .. && pwd)/target"
export RUSTUP_TOOLCHAIN=1.100.1 CARGO_BUILD_JOBS=1 RAYON_NUM_THREADS=1
nice -n 12 cargo build --locked -j1
pnpm --package=@tauri-apps/cli@2.13.0 dlx tauri bundle --debug --bundles app --no-sign --ci
app="$CARGO_TARGET_DIR/debug/bundle/macos/AInteractive.app"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "$app"
