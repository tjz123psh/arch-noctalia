#!/usr/bin/env bash
# test-12-verify-sandbox.sh — 12-verify 的 runtime 分支此前没有回归测试。这里在沙箱里直跑
# steps/12-verify.sh，锁四件事：
#   1) 正常的 runtime 文件 + supergfxd(hotplug_type=Asus) → 全绿，且 runtime 计数为 2；
#   2) runtime 目标被换成目录 → FAIL（"存在"不等于"对"）；
#   3) /etc/supergfxd.conf 的 hotplug_type 被改掉 → FAIL（这是安装器保证值，不是机器派生）；
#   4) runtime 目标缺失 → FAIL（原有的 missing 口径不变）；
#   5) machine-local 目标内容被用户改过 → 只核存在性，不报 md5（否则 --redo 07 保留后会误报）；
#      目标缺失 → FAIL，类型不对 → FAIL；
#   6) mode 漂移、cursor-track 不可执行、AUR explicit 包缺失都必须报 FAIL（P2-17）。
# 所有写入都在 mktemp 沙箱内（AN_TARGET_ROOT / HOME / AN_STATE_DIR），不碰真实系统。
set -Eeuo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
repo="$tmp/repo"; root="$tmp/root"; home="$root/home/pang"; stub="$tmp/stub"; state="$tmp/state"
mkdir -p "$repo/lib" "$repo/manifests" "$stub" "$state" \
  "$home/Desktop" "$home/Documents" "$home/Downloads" "$home/Music" "$home/Videos" \
  "$home/Public" "$home/Projects" "$home/Templates" "$home/Pictures/Screenshots" "$home/bin" \
  "$root/etc"
cp "$ROOT/lib/common.sh" "$repo/lib/common.sh"

normal="$home/an-test-normal.conf"
runtime="$home/an-test-runtime.conf"
sgfx="$root/etc/supergfxd.conf"
mlocal="$root/etc/an-test-machine-local.conf"

# --- stubs：12 只做只读查询，这里全部给固定回答 ---
cat > "$stub/pacman" <<'SH'
#!/usr/bin/env bash
# P2-17 用例：PACMAN_MISSING_FILE 里列出的包视为未安装，其余一律已装。
if [[ "$1" == "-Q" && -n "${PACMAN_MISSING_FILE:-}" && -f "$PACMAN_MISSING_FILE" ]] && grep -qx -- "$2" "$PACMAN_MISSING_FILE"; then
  exit 1
fi
exit 0
SH
cat > "$stub/systemctl" <<'SH'
#!/usr/bin/env bash
# docker/bluetooth 是 12 的必备服务；其余单元（snapper/asusd/supergfxd）一律视为不存在。
case "$1" in
  cat) case "$2" in docker.service|bluetooth.service) exit 0 ;; *) exit 1 ;; esac ;;
  is-enabled|is-active) exit 0 ;;
  show) echo "OnCalendar=Mon *-*-* 00:00:00" ;;
  *) exit 0 ;;
esac
SH
cat > "$stub/findmnt" <<'SH'
#!/usr/bin/env bash
echo ext4
SH
cat > "$stub/getent" <<'SH'
#!/usr/bin/env bash
if [[ "$1" == "passwd" ]]; then echo "$2:x:1000:1000::/home/$2:/usr/bin/fish"; exit 0; fi
exec /usr/bin/getent "$@"
SH
cat > "$stub/getfacl" <<'SH'
#!/usr/bin/env bash
echo "user:$(id -un):rw-"
SH
chmod +x "$stub"/*
: > "$home/bin/cursor-track"; chmod +x "$home/bin/cursor-track"
: > "$home/bin/an-test-link"; chmod +x "$home/bin/an-test-link"

# --- 最小清单 ---
normal_md5="$(printf 'NORMAL\n' | md5sum | awk '{print $1}')"
{
  printf '# schema=1\npayload/test/normal.conf\t/home/pang/an-test-normal.conf\t644\t%s\n' "$normal_md5"
  printf 'payload/test/runtime.conf\t/home/pang/an-test-runtime.conf\t644\tdeadbeef\n'
  printf 'payload/system/etc/supergfxd.conf\t/etc/supergfxd.conf\t644\tdeadbeef\n'
  printf 'payload/system/etc/an-test-machine-local.conf\t/etc/an-test-machine-local.conf\t644\tdeadbeef\n'
} > "$repo/manifests/files.tsv"
printf '# schema=1\npayload/test/runtime.conf\ttest runtime file\npayload/system/etc/supergfxd.conf\ttest supergfxd\n' > "$repo/manifests/runtime-regenerated.tsv"
printf '# schema=1\npayload/system/etc/an-test-machine-local.conf\ttest machine-local\n' > "$repo/manifests/machine-local.tsv"
printf '# schema=1\n' > "$repo/manifests/packages.tsv"
printf '# schema=1\nan-test-link\tbin/an-test-link\n' > "$repo/manifests/bin-links.tsv"

reset_fixture() {
  rm -rf "$runtime" "$sgfx" "$mlocal"
  printf 'NORMAL\n' > "$normal"
  printf 'RUNTIME\n' > "$runtime"
  printf '{"mode": "Hybrid", "hotplug_type": "Asus"}\n' > "$sgfx"
  printf 'LOCAL EDIT\n' > "$mlocal"
  chmod 644 "$normal" "$runtime" "$sgfx" "$mlocal"
}

run12() {
  env -i PATH="$stub:/usr/bin:/bin" HOME="$home" TERM=dumb AN_RUN=1 AN_MACHINE=physical \
    AN_ROOT_DIR="$repo" AN_TARGET_ROOT="$root" AN_TARGET_ALLOW="/home/ /etc/" \
    AN_STATE_DIR="$state" PACMAN_MISSING_FILE="$tmp/pacman-missing" bash "$ROOT/steps/12-verify.sh"
}

fails=0
bad() { echo "[FAIL] $*"; fails=$((fails + 1)); }
reset_fixture

# 1) 全绿
if ! out="$(run12 2>&1)"; then bad "healthy sandbox run exited non-zero (unexpected FAIL)"; fi
grep -q 'files: 1 checked, 1 ok, 0 mismatched, 0 missing' <<<"$out" \
  || bad "file counters wrong: $(grep '^files:' <<<"$out" | tail -1)"
grep -q 'runtime-regenerated files (themed by the desktop): existence checked, content skipped: 2' <<<"$out" \
  || bad "runtime counter does not report both runtime rows"
grep -q 'links: 1 checked, 0 bad' <<<"$out" \
  || bad "healthy run did not actually verify the bin link"
grep -q 'all files, packages, links and service states verified' <<<"$out" \
  || bad "healthy run did not finish with the success summary"

# 2) runtime 目标是目录：存在也不算通过
reset_fixture; rm -f "$runtime"; mkdir "$runtime"
if out="$(run12 2>&1)"; then bad "runtime target as a directory was accepted"; fi
grep -q 'not a regular file (runtime-managed): .*an-test-runtime.conf' <<<"$out" \
  || bad "missing the not-a-regular-file warning for a runtime target"

# 3) supergfxd 的 hotplug_type 漂移：12 必须报出来（沙箱目标，不读真实 /etc）
reset_fixture
printf '{"mode": "Hybrid", "hotplug_type": "None"}\n' > "$sgfx"
if out="$(run12 2>&1)"; then bad "supergfxd hotplug_type drift was not reported"; fi
grep -q 'supergfxd.conf does not carry hotplug_type=Asus' <<<"$out" \
  || bad "missing the supergfxd hotplug_type warning"

# 4) runtime 缺失：原有的 missing 口径不变
reset_fixture; rm -f "$runtime"
if out="$(run12 2>&1)"; then bad "missing runtime target was accepted"; fi
grep -q 'missing (runtime-managed): .*an-test-runtime.conf' <<<"$out" \
  || bad "missing the missing-runtime warning"

# 5) machine-local：用户改过的 /etc 内容不该被 12 当成安装失败（内容 md5 故意写成 deadbeef）
reset_fixture
if ! out="$(run12 2>&1)"; then bad "machine-local user content was treated as an install failure"; fi
grep -q 'machine-local files (kept on re-run): existence checked, content skipped: 1' <<<"$out" \
  || bad "machine-local counter missing: $(grep 'machine-local' <<<"$out" | tail -1)"
grep -q 'files: 1 checked, 1 ok, 0 mismatched, 0 missing' <<<"$out" \
  || bad "machine-local row leaked into the content-checked counters"

# 6) machine-local 缺失仍要报出来
reset_fixture; rm -f "$mlocal"
if out="$(run12 2>&1)"; then bad "missing machine-local target was accepted"; fi
grep -q 'missing (machine-local): .*an-test-machine-local.conf' <<<"$out" \
  || bad "missing the missing-machine-local warning"

# 7) machine-local 类型不对（目录）仍要报出来
reset_fixture; rm -f "$mlocal"; mkdir "$mlocal"
if out="$(run12 2>&1)"; then bad "machine-local target as a directory was accepted"; fi
grep -q 'not a regular file (machine-local): .*an-test-machine-local.conf' <<<"$out" \
  || bad "missing the not-a-regular-file warning for machine-local"

# 6) mode 漂移：内容对了但权限比清单更松（666 vs 644），12 必须报出来
reset_fixture; chmod 666 "$normal"
if out="$(run12 2>&1)"; then bad "mode drift (looser than the manifest) was accepted"; fi
grep -q 'mode mismatch' <<<"$out" || bad "missing the mode-mismatch warning"

# 6b) 比清单更严的权限（600）：07 会保留、12 不能报错
reset_fixture; chmod 600 "$normal"
if ! out="$(run12 2>&1)"; then bad "a stricter user mode was reported as an install failure"; fi
grep -q 'stricter permissions than the manifest' <<<"$out" || bad "the stricter-permissions note is missing"

# 7) cursor-track 构建产物不可执行：09 的编译产物缺失不能被放过
reset_fixture; chmod -x "$home/bin/cursor-track"
if out="$(run12 2>&1)"; then bad "a missing executable cursor-track was accepted"; fi
grep -q 'cursor-track' <<<"$out" || bad "missing the cursor-track warning"
chmod +x "$home/bin/cursor-track"

# 8) AUR explicit 包缺失：只有 05 记录为 done 时才核（--no-aur 跳过不能被误报）
reset_fixture
printf '# schema=1\nan-test-aur\taur\texplicit\ttest aur package\n' > "$repo/manifests/aur.tsv"
printf '05\n' > "$state/steps.done"
printf 'an-test-aur\n' > "$tmp/pacman-missing"
if out="$(run12 2>&1)"; then bad "a missing explicit AUR package was accepted"; fi
grep -q 'aur package missing: an-test-aur' <<<"$out" || bad "missing the AUR-package warning"
rm -f "$repo/manifests/aur.tsv" "$state/steps.done" "$tmp/pacman-missing"

# 9) 07 --keep-user-edits 保留的文件：名单内的目标不许再被 12 当成 md5 不符（否则保留完一跑自检就红）
reset_fixture
printf 'EDITED\n' > "$normal"
printf 'payload/test/normal.conf\t/home/pang/an-test-normal.conf\n' > "$state/kept-user-edits.tsv"
if ! out="$(run12 2>&1)"; then bad "a kept user edit was reported as an install failure"; fi
grep -q 'files: 0 checked, 0 ok, 0 mismatched, 0 missing' <<<"$out" \
  || bad "the kept user edit leaked into the content-checked counters: $(grep '^files:' <<<"$out" | tail -1)"
grep -q 'kept from your own edits (--keep-user-edits)' <<<"$out" \
  || bad "the kept-user-edits note is missing from stage 12"
rm -f "$state/kept-user-edits.tsv"

reset_fixture
if (( fails > 0 )); then
  echo "test-12-verify-sandbox: FAIL (${fails} problem(s))"
  exit 1
fi
echo "ok: 12-verify accepts healthy runtime/machine-local files and flags type/drift/missing/mode/cursor-track/AUR and kept user edits (sandbox only)"
