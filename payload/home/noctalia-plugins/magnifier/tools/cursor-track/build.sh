#!/usr/bin/env bash
# cursor-track — 原生 Wayland 光标追踪器 + 零闪屏放大镜引擎（pang/magnifier）
#   构建：./build.sh            → build/cursor-track
#   安装：./build.sh install    → ~/bin/cursor-track
# 依赖：gcc、wayland（含 wayland-scanner）、wayland-protocols、pkg-config、cairo、pango、libxkbcommon
set -e
cd "$(dirname "$0")"
OUT=build
LAYER_XML=protocols/wlr-layer-shell-unstable-v1.xml
SC_XML=protocols/wlr-screencopy-unstable-v1.xml
XDG_SHELL_XML=/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml
XDG_OUT_XML=/usr/share/wayland-protocols/unstable/xdg-output/xdg-output-unstable-v1.xml
CURSOR_SHAPE_XML=/usr/share/wayland-protocols/staging/cursor-shape/cursor-shape-v1.xml
BG_EFFECT_XML=/usr/share/wayland-protocols/staging/ext-background-effect/ext-background-effect-v1.xml
TABLET_XML=/usr/share/wayland-protocols/unstable/tablet/tablet-unstable-v2.xml

# 协议随仓库或 wayland-protocols 提供，build/ 仅放可再生的构建产物；不在构建时联网下载。
for f in "$LAYER_XML" "$SC_XML" "$XDG_SHELL_XML" "$XDG_OUT_XML" "$CURSOR_SHAPE_XML" "$BG_EFFECT_XML"; do
  if [ ! -r "$f" ]; then
    printf '缺少协议源码：%s；请恢复 protocols/ 或安装 wayland-protocols。\n' "$f" >&2
    exit 1
  fi
done

mkdir -p "$OUT"
wayland-scanner client-header "$LAYER_XML" "$OUT/wlr-layer-shell-unstable-v1.h"
wayland-scanner private-code  "$LAYER_XML" "$OUT/wlr-layer-shell-unstable-v1.c"
wayland-scanner client-header "$SC_XML" "$OUT/wlr-screencopy-unstable-v1.h"
wayland-scanner private-code  "$SC_XML" "$OUT/wlr-screencopy-unstable-v1.c"
wayland-scanner client-header "$XDG_SHELL_XML" "$OUT/xdg-shell.h"
wayland-scanner private-code  "$XDG_SHELL_XML" "$OUT/xdg-shell.c"
wayland-scanner client-header "$XDG_OUT_XML" "$OUT/xdg-output-unstable-v1.h"
wayland-scanner private-code  "$XDG_OUT_XML" "$OUT/xdg-output-unstable-v1.c"
wayland-scanner client-header "$CURSOR_SHAPE_XML" "$OUT/cursor-shape-v1.h"
wayland-scanner private-code  "$CURSOR_SHAPE_XML" "$OUT/cursor-shape-v1.c"
wayland-scanner client-header "$BG_EFFECT_XML" "$OUT/ext-background-effect-v1.h"
wayland-scanner private-code  "$BG_EFFECT_XML" "$OUT/ext-background-effect-v1.c"

EXTRA_SRCS=""
if [ -r "$TABLET_XML" ]; then
  wayland-scanner client-header "$TABLET_XML" "$OUT/tablet-unstable-v2.h"
  wayland-scanner private-code  "$TABLET_XML" "$OUT/tablet-unstable-v2.c"
  EXTRA_SRCS="$OUT/tablet-unstable-v2.c"
fi

# shellcheck disable=SC2046
gcc -O2 -Wall -Wextra -Werror -I"$OUT" -o "$OUT/cursor-track" \
    cursor-track.c lens.c \
    "$OUT/wlr-layer-shell-unstable-v1.c" \
    "$OUT/wlr-screencopy-unstable-v1.c" \
    "$OUT/xdg-shell.c" \
    "$OUT/xdg-output-unstable-v1.c" \
    "$OUT/cursor-shape-v1.c" \
    "$OUT/ext-background-effect-v1.c" \
    $EXTRA_SRCS \
    $(pkg-config --cflags --libs wayland-client cairo pangocairo xkbcommon) -lm

echo "构建完成: $(pwd)/$OUT/cursor-track"
if [ "${1:-}" = "install" ]; then
  install -m755 "$OUT/cursor-track" "$HOME/bin/cursor-track"
  echo "已安装: ~/bin/cursor-track"
fi
