#!/usr/bin/env bash
# test-no-aur.sh — --no-aur 沙箱闭环（全 stub、零系统副作用）：
#   1) install.sh --run --yes --no-aur：05 被跳过且不写入 steps.done；其余阶段全完成；结尾给出补装命令
#   2) 随后一次普通 --run --yes：只补跑 05（其余 "already done (resume)"），完成后 05 入账、结尾不再提 except AUR
# 沙箱构成：install.sh 副本 + steps/（全替换为 stub）+ 指向真实 lib/manifests/payload 的软链；
# PATH 前置 stub（sudo/pacman/git），一切只发生在 mktemp 目录内。
set -Eeuo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

sandbox="$(mktemp -d)"
trap 'rm -rf "$sandbox"' EXIT
mkdir -p "$sandbox/repo/steps" "$sandbox/stub-bin"

cp "$ROOT/install.sh" "$sandbox/repo/install.sh"
ln -s "$ROOT/lib" "$sandbox/repo/lib"
ln -s "$ROOT/manifests" "$sandbox/repo/manifests"
ln -s "$ROOT/payload" "$sandbox/repo/payload"

# steps 全替换为只回显的 stub（不再触碰系统）；文件名沿用真实阶段名。
for f in "$ROOT"/steps/*.sh; do
  b="$(basename "$f")"
  printf '#!/usr/bin/env bash\necho "STUB %s"\n' "$b" > "$sandbox/repo/steps/$b"
done

# 前置 PATH stub：install.sh 的前置检查（sudo/pacman/git、sudo -n true）全部通过且无副作用。
for c in sudo pacman git; do
  printf '#!/bin/sh\nexit 0\n' > "$sandbox/stub-bin/$c"
  chmod +x "$sandbox/stub-bin/$c"
done

# 状态目录自 2026-10-10 起放在用户 XDG state 下（不再落在 clone 里），所以这里必须给沙箱 HOME，
# 否则会把 steps.done 写到真机的 ~/.local/state/arch-noctalia。
export HOME="$sandbox/home"
mkdir -p "$HOME"
DONE="$HOME/.local/state/arch-noctalia/steps.done"
run() { PATH="$sandbox/stub-bin:$PATH" bash "$sandbox/repo/install.sh" --run --yes --machine vm "$@" 2>&1; }

# ---- 第一轮：--no-aur ----
if ! out1="$(run --no-aur)"; then
  printf '%s\n' "$out1"
  echo "[FAIL] first run (--no-aur) exited non-zero"
  exit 1
fi
printf '%s\n' "$out1"
grep -q -- '-  05 aur (skipped: --no-aur' <<<"$out1" || { echo "[FAIL] 05 skip line missing"; exit 1; }
if grep -qx '05' "$DONE"; then
  echo "[FAIL] stage 05 was wrongly marked done"
  exit 1
fi
for id in 01 02 03 04 06 07 08 09 10 11 12; do
  grep -qx "$id" "$DONE" || { echo "[FAIL] stage ${id} not marked done"; exit 1; }
done
grep -q 'all stages complete except AUR' <<<"$out1" || { echo "[FAIL] 'except AUR' footer missing"; exit 1; }
grep -q 'finish the AUR packages with: .*install.sh' <<<"$out1" || { echo "[FAIL] deferred-finish hint missing"; exit 1; }
if grep -q 'STUB 05-aur.sh' <<<"$out1"; then
  echo "[FAIL] stage 05 ran despite --no-aur"
  exit 1
fi

# ---- 第一轮补测：05 仍未装时 --redo 07 → 结尾必须如实报告（不能误报全量完成）----
if ! out2b="$(run --redo 07)"; then
  printf '%s\n' "$out2b"
  echo "[FAIL] --redo 07 (before 05) exited non-zero"
  exit 1
fi
grep -q -- '-  01 sources (skipped: --redo 07)' <<<"$out2b" || { echo "[FAIL] skip label should say '--redo 07'"; exit 1; }
grep -q 'all stages complete except AUR (not installed yet)' <<<"$out2b" || { echo "[FAIL] footer must report AUR as outstanding"; exit 1; }
if grep -q 'all stages complete\.$' <<<"$out2b"; then
  echo "[FAIL] footer must not claim everything complete while 05 is pending"
  exit 1
fi

# ---- 第二轮：普通 --run --yes → 只补 05 ----
if ! out2="$(run)"; then
  printf '%s\n' "$out2"
  echo "[FAIL] second run exited non-zero"
  exit 1
fi
printf '%s\n' "$out2"
grep -q 'STUB 05-aur.sh' <<<"$out2" || { echo "[FAIL] stage 05 did not run on the second pass"; exit 1; }
grep -q -- '-  01 sources (already done)' <<<"$out2" || { echo "[FAIL] resume line for stage 01 missing"; exit 1; }
if grep -q 'STUB 01-sources.sh' <<<"$out2"; then
  echo "[FAIL] stage 01 re-ran on the second pass"
  exit 1
fi
grep -qx '05' "$DONE" || { echo "[FAIL] stage 05 not marked done after the second pass"; exit 1; }
grep -q 'all stages complete\.' <<<"$out2" || { echo "[FAIL] final 'all stages complete.' missing"; exit 1; }
if grep -q 'except AUR' <<<"$out2"; then
  echo "[FAIL] second pass still reports 'except AUR'"
  exit 1
fi
if grep -q 'skipped: --no-aur' <<<"$out2"; then
  echo "[FAIL] second pass still carries the --no-aur annotation"
  exit 1
fi

# ---- 第三轮：--redo 07（此时 05 已装）→ 强制重跑 07..12 ----
if ! out3="$(run --redo 07)"; then
  printf '%s\n' "$out3"
  echo "[FAIL] --redo 07 run exited non-zero"
  exit 1
fi
printf '%s\n' "$out3"
grep -q 'redo: clearing done-records for stages >= 07' <<<"$out3" || { echo "[FAIL] redo clearing notice missing"; exit 1; }
for id in 07-config 08-scripts 09-noctalia 10-services 11-greeter 12-verify; do
  grep -q "STUB ${id}.sh" <<<"$out3" || { echo "[FAIL] ${id} did not re-run under --redo 07"; exit 1; }
done
if grep -q 'STUB 06-desktop.sh' <<<"$out3"; then
  echo "[FAIL] stage 06 must not re-run under --redo 07"
  exit 1
fi
if grep -q 'STUB 05-aur.sh' <<<"$out3"; then
  echo "[FAIL] stage 05 must not re-run under --redo 07"
  exit 1
fi
[ "$(wc -l < "$DONE")" = "12" ] || { echo "[FAIL] done-file line count != 12 after --redo"; exit 1; }
grep -q 'all stages complete\.$' <<<"$out3" || { echo "[FAIL] footer after --redo (05 done) should be plain 'all stages complete.'"; exit 1; }
if grep -q 'except AUR' <<<"$out3"; then
  echo "[FAIL] footer after --redo (05 done) must not mention AUR"
  exit 1
fi

# ---- 参数校验：--from 与 --redo 互斥；无效阶段号 ----
set +e
out4="$(run --from 05 --redo 07 2>&1)"
rc4=$?
out5="$(run --redo 99 2>&1)"
rc5=$?
set -e
[ "$rc4" -ne 0 ] || { echo "[FAIL] --from + --redo should die"; exit 1; }
grep -q 'not both' <<<"$out4" || { echo "[FAIL] missing 'not both' error"; exit 1; }
[ "$rc5" -ne 0 ] || { echo "[FAIL] --redo 99 should die (no such stage)"; exit 1; }
grep -q 'no such stage' <<<"$out5" || { echo "[FAIL] missing 'no such stage' error"; exit 1; }

echo "ok: --no-aur skips+defers stage 05; a later plain run finishes exactly that stage; --redo re-runs forced stages"
