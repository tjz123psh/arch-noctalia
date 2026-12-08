#!/usr/bin/env bash
# test-preview.sh — 预览回归（驱动真实入口 install.sh --preview）：
#   rc=0；输出含全部 12 阶段 + machine 行 + "preview OK"；两次输出一致；不产生 .state。
#   --no-aur 预览：05 行标注 [skipped: --no-aur]；默认预览不得带该标注。
set -Eeuo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out1="$(mktemp)"
out2="$(mktemp)"
out3="$(mktemp)"
out4="$(mktemp)"
out5="$(mktemp)"
out6="$(mktemp)"
out7="$(mktemp)"
out8="$(mktemp)"
out9="$(mktemp)"
out10="$(mktemp)"
sandbox="$(mktemp -d)"
trap 'rm -f "$out1" "$out2" "$out3" "$out4" "$out5" "$out6" "$out7" "$out8" "$out9" "$out10"; rm -rf "$sandbox"' EXIT
# 状态目录现在落在用户 XDG state 下，所以给沙箱 HOME，顺便把「预览不写状态」断言精确到位置上。
export HOME="$sandbox/home"
mkdir -p "$HOME"

if ! bash "$ROOT/install.sh" --preview > "$out1" 2>&1; then
  echo "preview exited non-zero:"
  cat "$out1"
  exit 1
fi
bash "$ROOT/install.sh" --preview > "$out2" 2>&1
if ! diff -u "$out1" "$out2" >/dev/null; then
  echo "preview output is not deterministic:"
  diff -u "$out1" "$out2"
  exit 1
fi

grep -q '^preview OK' "$out1" || { echo "missing 'preview OK' footer"; exit 1; }
grep -qE '^machine: (physical|vm|unknown) ' "$out1" || { echo "missing or odd machine line"; exit 1; }
for s in sources system packages drivers aur desktop config scripts noctalia services greeter verify; do
  grep -qE "^  \[[0-9]{2}\] $s " "$out1" || { echo "missing stage in plan: $s"; exit 1; }
done
if [ -e "$ROOT/.state" ]; then
  echo ".state was created by a preview run"
  exit 1
fi
if [ -e "$HOME/.local/state/arch-noctalia" ]; then
  echo "preview created the state directory under HOME"
  exit 1
fi

# 默认模式：`./install.sh` 不带参数就是安装（预览要显式 --preview）。
grep -q '^MODE="run"' "$ROOT/install.sh" || { echo "default mode must be run (./install.sh installs)"; exit 1; }
grep -q 'install (resumable)' < <(bash "$ROOT/install.sh" --help) || { echo "--help must advertise install as the default"; exit 1; }

# --no-aur 预览：05 行必须带标注；默认预览不得出现标注。
if ! bash "$ROOT/install.sh" --preview --no-aur > "$out3" 2>&1; then
  echo "preview --no-aur exited non-zero:"
  cat "$out3"
  exit 1
fi
grep -qE '^  \[05\] aur .*\[skipped: --no-aur\]$' "$out3" || { echo "no-aur annotation missing in 'preview --no-aur'"; exit 1; }
if grep -q 'skipped: --no-aur' "$out1"; then
  echo "default preview must not carry the --no-aur annotation"
  exit 1
fi

# --redo 预览：注明将清记录重跑；默认预览不得出现。
if ! bash "$ROOT/install.sh" --preview --redo 07 > "$out4" 2>&1; then
  echo "preview --redo exited non-zero:"
  cat "$out4"
  exit 1
fi
grep -q 'note: --redo 07' "$out4" || { echo "redo note missing in 'preview --redo 07'"; exit 1; }
if grep -q 'note: --redo' "$out1"; then
  echo "default preview must not carry the --redo note"
  exit 1
fi

# --machine 取值校验：大小写/拼错必须当场拒绝，不能被当成 unknown 继续往下跑。
rc=0
bash "$ROOT/install.sh" --preview --machine Physical > "$out5" 2>&1 || rc=$?
[[ "$rc" != 0 ]] || { echo "--machine with an invalid value must exit non-zero"; exit 1; }
grep -q 'must be physical or vm' "$out5" || { echo "missing --machine error message"; exit 1; }

# --from/--redo 的取值在预览阶段就要校验（预览是最先跑的，错参数不该等到 run 才发现）。
rc=0
bash "$ROOT/install.sh" --preview --from 7 > "$out5" 2>&1 || rc=$?
[[ "$rc" != 0 ]] || { echo "--from 7 must be rejected in preview (want two-digit stage ids)"; exit 1; }
grep -q 'no such stage' "$out5" || { echo "missing --from error message"; exit 1; }

# ---- 预览必须反映状态（审计 F3：以前不读 steps.done，12/12 完成时仍把 12 步全列成待做）----
done_dir="$HOME/.local/state/arch-noctalia"
mkdir -p "$done_dir"
printf '01\n02\n03\n04\n05\n06\n' > "$done_dir/steps.done"
before_md5="$(md5sum "$done_dir/steps.done" | awk '{print $1}')"
if ! bash "$ROOT/install.sh" --preview > "$out6" 2>&1; then
  echo "preview with an existing steps.done exited non-zero:"
  cat "$out6"
  exit 1
fi
grep -qE '^  \[01\] sources .*\[already done\]$' "$out6" || { echo "[01] not marked 'already done' in preview"; exit 1; }
grep -q 'already done' < <(grep -E '^  \[07\] config ' "$out6") && { echo "[07] must not be marked done (no record)"; exit 1; }
after_md5="$(md5sum "$done_dir/steps.done" | awk '{print $1}')"
[[ "$before_md5" == "$after_md5" ]] || { echo "preview modified steps.done"; exit 1; }

# --redo NN：>= NN 会被重新打开（不标 already done），< NN 标 skipped。
if ! bash "$ROOT/install.sh" --preview --redo 06 > "$out7" 2>&1; then
  echo "preview --redo 06 exited non-zero:"
  cat "$out7"
  exit 1
fi
grep -qE '^  \[01\] sources .*\[skipped: --redo 06\]$' "$out7" || { echo "--redo preview asked to clear 06 but did not mark 01 as skipped"; exit 1; }
grep -q 'already done' < <(grep -E '^  \[06\] desktop ' "$out7") && { echo "[06] must not be 'already done' under --redo 06 (its record gets cleared)"; exit 1; }

# vm 上的驱动跳过必须在计划里看得见（04 仍会执行，只是不装驱动包）。
if ! bash "$ROOT/install.sh" --preview --machine vm > "$out8" 2>&1; then
  echo "preview --machine vm exited non-zero:"
  cat "$out8"
  exit 1
fi
grep -qE '^  \[04\] drivers .*\[drivers skipped: vm\]$' "$out8" || { echo "04 not annotated as driver-skipped on a vm"; exit 1; }

# P1-10：--machine 与 systemd-detect-virt 矛盾时必须告警（KVM 上写 physical 不能静默按物理机装驱动）。
stub="$sandbox/stub-bin"; mkdir -p "$stub"
printf '#!/bin/sh\necho kvm\n' > "$stub/systemd-detect-virt"; chmod +x "$stub/systemd-detect-virt"
rc=0
PATH="$stub:$PATH" bash "$ROOT/install.sh" --preview --machine physical > "$out9" 2>&1 || rc=$?
(( rc == 0 )) || { echo "preview with a forced physical machine on KVM exited non-zero"; cat "$out9"; exit 1; }
grep -q 'machine type forced to physical, but systemd-detect-virt says kvm' "$out9" \
  || { echo "missing machine/virt contradiction warning"; exit 1; }

# P2-21：$USER 未设置（env -u USER / systemd-run）时预览仍必须能跑——运行时只用 id -un。
rc=0
env -u USER bash "$ROOT/install.sh" --preview > "$out10" 2>&1 || rc=$?
(( rc == 0 )) || { echo "preview with USER unset exited non-zero"; cat "$out10"; exit 1; }
grep -q '^preview OK' "$out10" || { echo "preview with USER unset did not finish"; exit 1; }

echo "ok: deterministic preview, full stage plan, environment line present, no state written, --no-aur and --redo annotated, --machine/--from validated, virt contradiction warned, USER unset tolerated, state-aware annotations"
