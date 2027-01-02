#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PLUGIN_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
OUT_DIR="$PLUGIN_DIR/native/bin"
OFFLINE_FLAG=()
if [[ "${TIDE_CARGO_ONLINE:-0}" != "1" ]]; then
  OFFLINE_FLAG+=(--offline)
fi
cargo build --manifest-path "$SCRIPT_DIR/Cargo.toml" --release "${OFFLINE_FLAG[@]}"
mkdir -p "$OUT_DIR"
install -m 0755 "$SCRIPT_DIR/target/release/tide-sidebar-cpui" "$OUT_DIR/tide-sidebar-ui.tmp"
mv -f "$OUT_DIR/tide-sidebar-ui.tmp" "$OUT_DIR/tide-sidebar-ui"
printf 'Built %s\n' "$OUT_DIR/tide-sidebar-ui"
