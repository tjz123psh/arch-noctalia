#!/usr/bin/env bash
# steps/10-services.sh — Stage 10: enable services.
# 系统级：docker、bluetooth（enable --now）；btrfs（root 是 btrfs 时）：snapper 配置缺则按默认模板创建、
#   snapper-timeline.timer（每周一次——drop-in 由 07 部署）/ snapper-cleanup.timer / grub-btrfsd.service /
#   btrfs-scrub@-.timer 启用；
#   物理机驱动配套 asusd / supergfxd 若存在则启用；另把当前用户加入 docker 组（下次登录生效）。
# 用户级：rice-dnd.timer（单元文件由 07 部署；无用户总线时退化为手工 enable 软链）。
# 幂等与重跑修复：已启用的单元额外核对"当前是否在跑"——没在跑的会补一次启动尝试，
#   并区分"内核升级后待重启延期"、"systemd 条件不满足（如无硬件）"与"真故障"（只报告，不误判为成功）。
# 缺失（应由 03/06 的包提供）的单元/包在结尾汇总为失败；grub-btrfsd / asusd / supergfxd 为显式可选。
# 注：greetd 的启用归 11；本步骤不碰 tty1。
set -Eeuo pipefail
AN_ROOT_DIR="${AN_ROOT_DIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
# shellcheck source=lib/common.sh
source "${AN_ROOT_DIR}/lib/common.sh"

require_orchestrator

missing_units=()
inactive_units=()

# 单元是否为"条件跳过"（如无硬件时 ConditionPathIsDirectory 不满足）。
unit_condition_skipped() { # $1=unit
  [[ "$(systemctl show -p ConditionResult --value "$1" 2>/dev/null || true)" == "no" ]]
}

# 内核升级未重启的延期判定：运行中内核的模块已不在磁盘上（如 docker 需要 nf_tables）。
kernel_defer() {
  # 默认看真实的 /usr/lib/modules；AN_MODULES_DIR 只是测试缝隙，让回归能确定性地覆盖
  # "升级后待重启"分支（否则机器上刚换过内核、还没重启时，这条分支会把测试变红）。
  [[ ! -d "${AN_MODULES_DIR:-/usr/lib/modules}/$(uname -r)" ]]
}

enable_system_unit() { # $1=unit  $2=optional（可选单元失败只告警，不中止整步）
  local u="$1" optional="${2:-}"
  if ! systemctl cat "$u" >/dev/null 2>&1; then
    warn "unit not found: ${u} (package missing?)"
    missing_units+=("$u")
    return 0
  fi
  if systemctl is-enabled "$u" >/dev/null 2>&1; then
    if systemctl is-active "$u" >/dev/null 2>&1; then
      info "already enabled and active: ${u}"
      return 0
    fi
    # 已启用但当前没在跑：补一次启动尝试（重跑修复场景），并区分三种结果。
    as_root systemctl start "$u" >/dev/null 2>&1 || true
    if systemctl is-active "$u" >/dev/null 2>&1; then
      ok "was enabled but not running - started now: ${u}"
    elif kernel_defer; then
      warn "${u}: enabled; start deferred - the running kernel's modules were replaced by the upgrade; it will start after reboot"
    elif unit_condition_skipped "$u"; then
      warn "${u}: enabled; condition not met (no matching hardware?) - systemd skips it"
    else
      warn "${u}: enabled but still not running (see: systemctl status ${u})"
      inactive_units+=("$u")
    fi
    return 0
  fi
  if as_root systemctl enable --now "$u"; then
    ok "enabled: ${u}"
  elif kernel_defer; then
    # 刚升级过内核但尚未重启：单元保持 enabled，启动自动延期到重启之后。
    warn "${u}: start deferred - the running kernel's modules were replaced by the upgrade; it will start after reboot"
    systemctl is-enabled "$u" >/dev/null 2>&1 || missing_units+=("$u")
  elif unit_condition_skipped "$u"; then
    # 条件不满足（如无蓝牙控制器）：enable 已生效，启动被 systemd 跳过——硬件就绪后会自动启动。
    warn "${u}: enabled; condition not met (no matching hardware?) - systemd skips it"
  else
    if [[ "$optional" == "optional" ]]; then
      warn "${u}: failed to start (optional unit - continuing; check: systemctl status ${u})"
    else
      die "failed to start ${u} (see: systemctl status ${u})"
    fi
  fi
}

# 07 可能刚部署/更新了 systemd 单元与 drop-in（如 snapper-timeline.timer 的"每周一次"覆盖）：
# 先让 systemd 重读磁盘上的定义——幂等；已装机的重跑靠它把新 drop-in 立即生效（否则要等重启）。
as_root systemctl daemon-reload

# --- 基础服务 ---
enable_system_unit docker.service
enable_system_unit bluetooth.service

# --- sshd：远程维护用（重装/排错时尤其需要）。装了就启用，没装就跳过，不当硬要求。 ---
if systemctl cat sshd.service >/dev/null 2>&1; then
  if systemctl is-enabled sshd.service >/dev/null 2>&1 && systemctl is-active sshd.service >/dev/null 2>&1; then
    info "already enabled: sshd.service"
  else
    # 首次装 openssh 时机器上可能还没有 host key（Arch 的 sshdgenkeys.service 没跑成），
    # sshd 会以 "no hostkeys available" 直接退出——所以先补 key 再启用。
    if ! compgen -G '/etc/ssh/ssh_host_*_key' >/dev/null; then
      info "sshd: no host keys yet - running ssh-keygen -A"
      as_root ssh-keygen -A >/dev/null 2>&1 || warn "ssh-keygen -A failed (check /etc/ssh permissions)"
    fi
    if as_root systemctl enable --now sshd.service >/dev/null 2>&1 && systemctl is-active sshd.service >/dev/null 2>&1; then
      ok "enabled: sshd.service"
    else
      warn "could not start sshd.service - check: journalctl -xeu sshd"
    fi
  fi
else
  info "sshd.service not present - skipping (openssh is not installed)"
fi

# --- NetworkManager：archinstall 的基础系统默认已启用，这里只做幂等兜底（热点、侧边栏网络页签都依赖它）。
#     不当作硬要求：没有这个单元说明网络由别的方式管理，跳过即可。 ---
if systemctl cat NetworkManager.service >/dev/null 2>&1; then
  if systemctl is-enabled NetworkManager.service >/dev/null 2>&1; then
    info "already enabled: NetworkManager.service"
  elif as_root systemctl enable --now NetworkManager.service; then
    ok "enabled: NetworkManager.service"
  else
    warn "could not enable NetworkManager.service - the network may not come up after reboot"
  fi
else
  info "NetworkManager.service not present - network is managed some other way, skipping"
fi

# --- 物理机驱动配套（由 04 的包提供；本机不存在则跳过） ---
for u in asusd.service supergfxd.service; do
  if systemctl cat "$u" >/dev/null 2>&1; then
    enable_system_unit "$u" optional
  fi
done

# --- btrfs：snapper 配置 + 快照/巡检单元 ---
if [[ "$(findmnt -no FSTYPE / 2>/dev/null || true)" == "btrfs" ]]; then
  home_ok=0
  if [[ "$(findmnt -no TARGET /home 2>/dev/null || true)" == "/home" && "$(findmnt -no FSTYPE /home 2>/dev/null || true)" == "btrfs" ]]; then
    home_ok=1
  fi
  if have snapper; then
    for pair in "root:/" "home:/home"; do
      c="${pair%%:*}"
      m="${pair##*:}"
      if [[ -f "/etc/snapper/configs/${c}" ]]; then
        info "snapper config '${c}': present"
      elif [[ "$c" == "home" && "$home_ok" != "1" ]]; then
        warn "snapper: /home is not a separate btrfs mount - skipping the 'home' config"
      else
        as_root snapper -c "$c" create-config "$m"
        ok "snapper config '${c}': created"
      fi
    done
  else
    warn "snapper not installed - snapshot configs cannot be created"
    missing_units+=("snapper")
  fi
  enable_system_unit snapper-timeline.timer
  enable_system_unit snapper-cleanup.timer
  if have grub-btrfsd; then
    enable_system_unit grub-btrfsd.service
  else
    warn "grub-btrfsd not found - skipping snapshot boot menu daemon"
  fi
  enable_system_unit 'btrfs-scrub@-.timer'
else
  warn "root filesystem is not btrfs - skipping snapper / grub-btrfsd / btrfs-scrub setup"
fi

# --- docker 组 ---
if getent group docker >/dev/null 2>&1; then
  me="$(id -un)"
  my_groups="$(id -nG "$me")"
  if [[ " ${my_groups} " == *" docker "* ]]; then
    info "docker: user ${me} already in the docker group"
  else
    as_root usermod -aG docker "$me"
    ok "docker: user ${me} added to the docker group (takes effect at next login)"
  fi
else
  warn "docker group not found (docker not installed?)"
  missing_units+=("docker(group)")
fi

# --- 热点转发自动补：挂到 docker.service（Docker 每次启动会重建 FORWARD 链、清掉 DOCKER-USER，
#     正在跑的热点会突然"连上没网"）。oneshot，跑完即退，所以这里只 enable、不看 active。 ---
hotspot_sync="rice-hotspot-net-sync.service"
if systemctl cat docker.service >/dev/null 2>&1 && systemctl cat "$hotspot_sync" >/dev/null 2>&1; then
  if systemctl is-enabled "$hotspot_sync" >/dev/null 2>&1; then
    info "already enabled: ${hotspot_sync}"
  else
    if as_root systemctl enable "$hotspot_sync" >/dev/null; then
      ok "enabled: ${hotspot_sync} (follows docker.service)"
    else
      warn "enable failed: ${hotspot_sync}"
      missing_units+=("${hotspot_sync}(enable)")
    fi
  fi
else
  warn "${hotspot_sync} or docker.service is missing - skipping the hotspot forward rule"
fi

# --- 用户级：rice-dnd.timer ---
TIMER_FILE="${HOME}/.config/systemd/user/rice-dnd.timer"
if [[ ! -f "$TIMER_FILE" ]]; then
  warn "rice-dnd.timer is not deployed (stage 07/08 must run first)"
elif systemctl --user enable --now rice-dnd.timer >/dev/null 2>&1; then
  ok "user unit enabled: rice-dnd.timer"
else
  WANTS_DIR="${HOME}/.config/systemd/user/timers.target.wants"
  mkdir -p "$WANTS_DIR"
  ln -sfn "$TIMER_FILE" "${WANTS_DIR}/rice-dnd.timer"
  warn "user session bus not reachable - created the enable symlink directly (the timer starts at login)"
fi

if (( ${#missing_units[@]} > 0 )); then
  die "required units/packages missing: ${missing_units[*]} - stages 03/06 should provide them"
fi
if (( ${#inactive_units[@]} > 0 )); then
  warn "services enabled but not running: ${inactive_units[*]}"
  warn "fix the cause, then re-run: ./install.sh --run --redo 10 (or reboot and verify)"
fi
ok "Stage 10 services: done"
