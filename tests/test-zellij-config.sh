#!/usr/bin/env bash
# test-zellij-config.sh — guard Zellij plugin aliases and the Noctalia-matched theme.
set -Eeuo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CONFIG="${ZELLIJ_CONFIG_TEST_FILE:-$ROOT/payload/home/.config/zellij/config.kdl}"

if grep -Eq 'zellij:(link|compact-bar|status-bar|tab-bar)([[:space:]" ]|$)' "$CONFIG"; then
  echo "[FAIL] stale bundled plugin IDs remain"
  exit 1
fi
for role in compact-bar status-bar tab-bar; do
  grep -Fq "$role location=\"zellij:bars\" {" "$CONFIG" || { echo "[FAIL] $role must use zellij:bars"; exit 1; }
  grep -Fq "role \"$role\"" "$CONFIG" || { echo "[FAIL] missing $role plugin role"; exit 1; }
done
grep -Fq '"zellij:bars"' "$CONFIG" || { echo "[FAIL] load_plugins must use zellij:bars"; exit 1; }
grep -Fq 'role "link"' "$CONFIG" || { echo "[FAIL] bars plugin must load the link role"; exit 1; }

# 窗格背景必须与终端主题同色，否则 Zellij 会给 pane 铺上不透明黑底。
grep -Fq 'theme "noctalia"' "$CONFIG" || { echo "[FAIL] theme must pin the noctalia theme"; exit 1; }
pane_theme="$(grep -A3 'text_unselected {' "$CONFIG")"
grep -Fq 'background 26 17 17' <<<"$pane_theme" || { echo "[FAIL] pane background must match the terminal (#1a1111)"; exit 1; }

# zellij terminal 的窗口不透明时，窗格永远是一块死黑。
terminal_block="$(grep -A8 '^terminal {' "$CONFIG")"
grep -Fq 'opacity 0.78' <<<"$terminal_block" || { echo "[FAIL] zellij terminal window must stay translucent"; exit 1; }
grep -Fq 'font "Maple Mono NF CN"' <<<"$terminal_block" || { echo "[FAIL] zellij terminal must use the desktop font"; exit 1; }
grep -Fq 'padding 16' <<<"$terminal_block" || { echo "[FAIL] zellij terminal padding must match Alacritty"; exit 1; }

if command -v zellij >/dev/null 2>&1; then
  output="$(zellij --config "$CONFIG" setup --check 2>&1)" || { printf "%s\n" "$output"; exit 1; }
  grep -Fq "[CONFIG FILE]: Well defined." <<<"$output" || { printf "%s\n" "$output"; echo "[FAIL] zellij did not accept config"; exit 1; }
else
  echo "[skip] zellij not installed — static checks passed"
fi
echo "ok: Zellij bars roles + noctalia theme (glass-compatible pane background) configured"
