#!/usr/bin/env bash
# tests/test-services-enable.sh — 10-services 的「启用语义」沙箱回归（不碰真系统）。
# 背景：10/11 的脚本体此前从未被任何测试执行（test-step-guards 只跑到守卫那一行），
# 所以「到底 enable 了哪些 unit」「有没有误碰 tty1/greetd」无人看守。
# 做法：PATH 前置一个会记账的 systemctl stub（cat/is-enabled/enable/is-active/show 全可控），
#       sudo/usermod/snapper/locale-gen 等为 no-op；HOME 与 AN_TARGET_ROOT 都在 mktemp 沙箱内。
#       内核状态同样固定（假 uname + AN_MODULES_DIR）：宿主机刚升级内核还没重启时，第 10 步会走
#       「start deferred」分支，测试结果不能因为宿主的重启状态而变红。
# 断言：docker.service 与 bluetooth.service 必须 enable --now；不得出现 greetd（那是 11 的职责）；
#       步骤必须 rc=0 且摘要行完整。
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fail=0
bad() { echo "[FAIL] $*"; fail=1; }

sandbox="$(mktemp -d)"
trap 'rm -rf "$sandbox"' EXIT
case "$sandbox" in /tmp/*|/var/tmp/*) ;; *) echo "[FAIL] sandbox is not under /tmp: $sandbox"; exit 1;; esac
# 步骤在沙箱目录里执行（相对路径目标也不会落到仓库 cwd）。
cd "$sandbox"

repo="$sandbox/repo"; root="$sandbox/root"; home="$root/home/pang"; stub="$sandbox/stub-bin"
log="$sandbox/systemctl.log"
mkdir -p "$repo/manifests" "$home" "$stub"
ln -sfn "$ROOT_DIR/lib" "$repo/lib"
ln -sfn "$ROOT_DIR/payload" "$repo/payload"
cp -a "$ROOT_DIR/steps" "$repo/steps"
for m in "$ROOT_DIR"/manifests/*.tsv; do cp -- "$m" "$repo/manifests/"; done

# 会记账的 systemctl：单元都存在、初始未启用；enable 成功即视为启用。
# 与真实行为一致：`enable --now` 里 enable 那半边先建好软链，start 失败才让命令返回非零，
# 单元仍然是 enabled——「升级内核待重启」分支正是靠这个前提区分「延期」与「缺失」。
failfile="$sandbox/fail-unit"
state="$sandbox/systemctl-state"
cat > "$stub/systemctl" <<STUB
#!/bin/sh
echo "systemctl \$*" >> "$log"
unit=""
for a in "\$@"; do
  case "\$a" in *.service|*.timer) unit="\$a" ;; esac
done
if [ -f "$failfile" ] && [ -n "\$unit" ] && [ "\$unit" = "\$(cat "$failfile")" ] && [ "\$1" = "enable" ]; then
  case "\$*" in *--now*) mkdir -p "$state"; : > "$state/\$unit" ;; esac
  exit 1
fi
case "\$1" in
  cat|show|daemon-reload|--user) exit 0 ;;
  is-enabled) [ -n "\$unit" ] && [ -f "$state/\$unit" ] && exit 0; exit 1 ;;
  is-active) exit 0 ;;
  enable) mkdir -p "$state"; [ -n "\$unit" ] && : > "$state/\$unit"; exit 0 ;;
esac
exit 0
STUB
chmod +x "$stub/systemctl"
# 假 uname + 模块目录：默认「内核与磁盘一致」；要模拟「升级后待重启」就把 AN_MODULES_DIR 指到空目录。
printf '#!/bin/sh\necho test-kernel\n' > "$stub/uname"; chmod +x "$stub/uname"
mkdir -p "$sandbox/modules/test-kernel" "$sandbox/modules-empty"
# 其余 no-op：系统写操作全部无效。
for c in pacman paru yay snapper usermod locale-gen grub-mkconfig glib-compile-schemas \
         setfacl getfacl mkinitcpio fc-cache gsettings btrfs; do
  printf '#!/bin/sh\nexit 0\n' > "$stub/$c"; chmod +x "$stub/$c"
done
printf '#!/bin/sh\necho ext4\n' > "$stub/findmnt"; chmod +x "$stub/findmnt"
# sandbox-sudo：只放行沙箱内路径（与 test-step-guards.sh 同款护栏）。
sed -e "s|@ROOT@|$root|" -e "s|@REPO@|$repo|" > "$stub/sudo" <<'STUB'
#!/bin/sh
root="@ROOT@"; repo="@REPO@"
case "$1" in
  install|cp|mv|tee|cat|rm|mkdir|ln|touch|chmod|chown|md5sum|stat)
    for a in "$@"; do
      case "$a" in */*) case "$a" in "$root"/*|"$repo"/*) ;; *) echo "sandbox-sudo: refuse $a" >&2; exit 1;; esac;; esac
    done ;;
esac
exec "$@"
STUB
chmod +x "$stub/sudo"

# 每次跑步骤前清空 systemctl 的「已启用」状态，避免上一轮把这一轮短路成 already enabled。
run10() { # 参数 1 = 模块目录（默认：内核与磁盘一致，不走「待重启」分支）
  local mods="${1:-$sandbox/modules}"
  rm -rf "$state"; mkdir -p "$state"
  rc=0
  out="$(env HOME="$home" PATH="$stub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$repo" \
          AN_TARGET_ROOT="$root" AN_TARGET_ALLOW=/ AN_MODULES_DIR="$mods" \
          bash "$repo/steps/10-services.sh" 2>&1)" || rc=$?
}
run10
printf '%s\n' "$out" | tail -3

(( rc == 0 )) || bad "10-services exited non-zero in the sandbox (rc=$rc)"
grep -q 'enable --now docker.service' "$log" || bad "docker.service was not enabled (--now)"
grep -q 'enable --now bluetooth.service' "$log" || bad "bluetooth.service was not enabled (--now)"
# P2-07：NetworkManager 是热点/侧栏网络页的运行时依赖，基础系统可能已启用，installer 必须幂等兜底。
grep -q 'enable --now NetworkManager.service' "$log" || bad "NetworkManager.service was not enabled (--now) as a fallback"
if grep -q 'greetd' "$log"; then bad "10-services must not touch greetd (that is stage 11's job)"; fi
grep -q 'services: ' <<<"$out" || bad "summary line missing"

# 可选单元（asusd/supergfxd）启动失败只告警；必需单元（docker）失败必须中止（审计 F13）。
printf 'supergfxd.service\n' > "$failfile"
run10
(( rc == 0 )) || bad "optional unit failure (supergfxd) must not abort stage 10 (rc=$rc)"
grep -q 'supergfxd.service: failed to start (optional unit' <<<"$out" || bad "optional-unit failure was not reported as a warning"

# 宿主机刚升级内核、还没重启（运行内核的模块已不在磁盘上）：同一个失败只能告警「等到重启」，
# 不能算缺失把整步打红——这条分支以前没有回归，宿主一换内核就会误报（2026-11-28 实际踩到）。
run10 "$sandbox/modules-empty"
(( rc == 0 )) || bad "pending-reboot deferral must not abort stage 10 (rc=$rc)"
grep -q 'supergfxd.service: start deferred' <<<"$out" || bad "pending-reboot deferral should be reported as a warning"

printf 'docker.service\n' > "$failfile"
run10
(( rc != 0 )) || bad "required unit failure (docker) must abort stage 10"
grep -q 'failed to start docker.service' <<<"$out" || bad "required-unit failure message missing"

# P1-09：热点转发单元 enable 失败过去被 set -e 放过（热点连上没网却全绿）。必须计为必需缺失并中止。
printf 'rice-hotspot-net-sync.service\n' > "$failfile"
run10
(( rc != 0 )) || bad "hotspot forward unit enable failure must abort stage 10"
grep -q 'enable failed: rice-hotspot-net-sync.service' <<<"$out" \
  || bad "hotspot enable failure was not reported"
grep -q 'required units/packages missing:.*rice-hotspot-net-sync.service(enable)' <<<"$out" \
  || bad "hotspot enable failure did not reach the required-units summary"
rm -f "$failfile"

if (( fail > 0 )); then
  echo "test-services-enable: FAIL"
  exit 1
fi
echo "ok: 10-services enables docker/bluetooth/NetworkManager (--now), keeps greetd out, warns on optional units and aborts on required/hotspot-enable failures"
