#!/usr/bin/env bash
# steps/07-config.sh — Stage 07: 部署配置与资产（dotfiles / 字体 / greeter 等）。
# 按 manifests/files.tsv（repo_path<TAB>target_path<TAB>mode<TAB>md5）逐行部署：
#   1) 预检：payload 文件存在且 md5 与清单一致，否则 die（仓库拷贝不完整）；
#   2) 部署：install -D -m <mode> —— $HOME 内用当前用户，其余（/etc、/usr/share、/var/lib）走 sudo；
#   3) 每行部署后立即复核 md5（+ 权限位）；不一致 → warn + 计数，继续后续行，不中断；
#   4) 幂等：常规文件且 md5（+ 权限位）一致 → 跳过（unchanged）；
#   5) seed（manifests/seed.tsv，个人数据种子如便签/模板）与 runtime（manifests/runtime-regenerated.tsv，
#      装完由桌面自行改写的主题产物/登录背景/supergfxd mode 等）：已存在一律保持现状，只在缺失时初始化；
#      另有 machine-local（manifests/machine-local.tsv，机器本地 /etc）：首次安装照常整份部署，
#      但 07 已在本机跑完过（AN_STAGE07_DONE=1）时已存在的内容一律保留（仓库基线更新需手工合并）；
#   6) 覆盖"内容不同"的文件前，先把旧内容备份到 .state/overwritten/<时间戳>/；
#   7) 两种环境适配（不改挂载设置）：FAT 系（vfat/exfat，如 ESP）没有 Unix 权限位——权限由挂载选项
#      决定，这类文件系统跳过权限位校验；系统文件普通用户读不到时，校验改用 root 读；
#   8) 目标路径护栏：清单第 2 列必须是绝对路径且落在 AN_TARGET_ALLOW 的顶层目录内；
#      AN_TARGET_ROOT 非空时整棵目标树重写到该前缀下（测试/演练用，真实安装留空）。
#   9) 部署后收尾：建标准用户目录、locale-gen、登录 shell（fish）、GRUB 菜单重建、
#      GSettings vendor override 重编译（*.gschema.override → glib-compile-schemas）、
#      终端效率工具（terminal-tools）的 Git 半边补齐。
set -Eeuo pipefail
AN_ROOT_DIR="${AN_ROOT_DIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
# shellcheck source=lib/common.sh
source "${AN_ROOT_DIR}/lib/common.sh"

require_orchestrator

MANIFEST="${AN_ROOT_DIR}/manifests/files.tsv"
[[ -f "$MANIFEST" ]] || die "missing manifest: ${MANIFEST}"

md5_of() { local f="$1"; md5sum "$f" 2>/dev/null | awk '{print $1}'; }

# --- 1) 预检：payload 完整性（存在 + md5）+ 目标路径合法性（绝对路径 & 顶层白名单） ---
rows=0
payload_bad=0
target_bad=0
while IFS=$'\t' read -r repo_path raw_target _mode md5 || [[ -n "$repo_path" ]]; do
  if [[ -z "$repo_path" || "$repo_path" == "#"* ]]; then
    continue
  fi
  rows=$((rows + 1))
  if ! an_resolve_target "$raw_target" >/dev/null; then
    target_bad=$((target_bad + 1))
  fi
  src="${AN_ROOT_DIR}/${repo_path}"
  if [[ ! -f "$src" ]]; then
    payload_bad=$((payload_bad + 1))
    warn "payload missing: ${repo_path}"
    continue
  fi
  actual="$(md5_of "$src")" || actual=""
  if [[ "$actual" != "$md5" ]]; then
    payload_bad=$((payload_bad + 1))
    warn "payload md5 mismatch: ${repo_path}"
  fi
done < "$MANIFEST"

if (( payload_bad > 0 )); then
  die "payload incomplete - the repository copy is broken; re-clone it"
fi
if (( target_bad > 0 )); then
  die "${target_bad} manifest target(s) rejected - they must be absolute and under AN_TARGET_ALLOW"
fi
# sudoers 这类"部署错了会锁死 sudo"的文件，先在预检里验语法（不合格直接中止，不冒险写 /etc）。
if have visudo && [[ -d "${AN_ROOT_DIR}/payload/system/etc/sudoers.d" ]]; then
  for f in "${AN_ROOT_DIR}"/payload/system/etc/sudoers.d/*; do
    [[ -e "$f" ]] || continue
    visudo -cf "$f" >/dev/null 2>&1 || die "invalid sudoers payload: $(basename "$f") — refusing to deploy (a broken sudoers locks out sudo)"
  done
  ok "sudoers payload: syntax verified"
fi

info "Stage 07 config: ${rows} files to deploy; payload verified"
if [[ -n "${AN_TARGET_ROOT:-}" ]]; then
  info "Stage 07 config: SANDBOX - all targets are rewritten under ${AN_TARGET_ROOT} (nothing touches the real system)"
fi

# --- 2) 部署 + 3) 逐行复核 ---
load_seed_targets
load_runtime_targets
load_machine_local_targets

# --keep-user-edits 保留过的文件记在这里（repo 路径 + 目标路径）：12-verify 读它，
# 否则「保留用户改动」之后跑自检，会立刻把保留的文件报成安装失败。
# 每次 07 都重写这份名单——不开开关时清空：普通重跑就是「恢复基线」，旧名单必须跟着失效。
KEPT_USER_FILE="${AN_STATE_DIR}/kept-user-edits.tsv"
mkdir -p "${AN_STATE_DIR}" 2>/dev/null || true
: > "$KEPT_USER_FILE" 2>/dev/null || true

# 覆盖前备份：把将被覆盖文件的旧内容存到 ${AN_STATE_DIR}/overwritten/<时间戳>/（用户可读、可恢复）。
# 备份是覆盖的**前置条件**：拿不到副本就返回 1，调用方计 failed 并跳过这个文件。
# 宁可这一次不更新某个文件，也不做「没有副本的覆盖」。
RUN_TS=""
backup_overwritten() { # $1=target  $2=ftype  → 0=有副本或无需副本，1=备份失败
  local t="$1" ftype="$2" rel base
  [[ "$ftype" == "regular file" ]] || return 0
  if [[ -z "$RUN_TS" ]]; then
    # 同一秒内跑两次要落到不同目录，否则第二次的 cp 会把第一次的备份覆盖掉。
    RUN_TS="$(an_unique_backup_run_ts "$AN_STATE_DIR")"
  fi
  rel="${t#/}"
  base="${AN_STATE_DIR}/overwritten/${RUN_TS}/${rel}"
  if ! mkdir -p -- "$(dirname -- "$base")"; then
    warn "backup dir not writable: $(dirname -- "$base")"
    return 1
  fi
  if [[ "$t" == "$HOME"/* ]]; then
    if ! cp -- "$t" "$base" 2>/dev/null; then
      warn "backup failed: ${t}"
      return 1
    fi
  else
    # 系统文件由 root 读、重定向由当前用户执行（备份文件归用户所有，可自行恢复）。
    if ! as_root cat -- "$t" > "$base" 2>/dev/null; then
      rm -f -- "$base"
      warn "backup failed: ${t}"
      return 1
    fi
  fi
  {
    # MANIFEST.tsv：出事后按它还原（路径 / 原权限与属主 / 备份文件在哪）。
    printf '%s\t%s\t%s\t%s\n' "$(date -Is)" "$t" "$(stat -c '%a %U:%G' -- "$t" 2>/dev/null || printf '? ?:?')" "$base"
  } >> "${AN_STATE_DIR}/overwritten/${RUN_TS}/MANIFEST.tsv" 2>/dev/null || true
  info "backed up: ${t} -> ${base}"
}

# 软链被替换前，把「它原本指向哪」记下来——cp 只能存内容，存不了链接本身。
checked=0
deployed=0
unchanged=0
kept=0
kept_user=0
failed=0
mode_skipped=0
while IFS=$'\t' read -r repo_path raw_target mode md5 || [[ -n "$repo_path" ]]; do
  if [[ -z "$repo_path" || "$repo_path" == "#"* ]]; then
    continue
  fi
  checked=$((checked + 1))
  # 清单目标 → 实际路径（白名单校验 + 可选的 AN_TARGET_ROOT 沙箱重写）。
  # 注意 an_resolve_target 用 realpath -m 解析软链：目标若是用户软链，写入落在真实文件上、
  # 链接本身保留（见 docs/DETAILS.md）；因此下面的 target 不会再是软链。
  if ! target="$(an_resolve_target "$raw_target")"; then
    failed=$((failed + 1))
    continue
  fi
  src="${AN_ROOT_DIR}/${repo_path}"

  # 现状读取（读不到且为系统目标时自动回退 root 读，见 lib/common.sh 的 _target_probe）。
  ftype="$(t_type "$target")"          # 空 = 不存在（或 root 也判定不了）
  exists=0
  if [[ -n "$ftype" ]]; then
    exists=1
  fi
  # 目标已存在但不是常规文件（目录/设备/FIFO/…）：不能交给 install——它会把 payload 文件塞进
  # 目录（或写进设备），拿到的不是清单里的那个文件，最终只在复核阶段才报一句 md5 不符。
  # 软链已在 an_resolve_target 里解析到真实文件，不会走到这里。也不进备份流程（没有文件可备份）。
  if (( exists == 1 )) && [[ "$ftype" != "regular file" ]]; then
    warn "skipping ${target}: exists as a ${ftype}, not a regular file (move it aside to deploy)"
    failed=$((failed + 1))
    continue
  fi
  # supergfxd 的机器派生状态（见下面 runtime 例外）：每行重置一次，避免串行。
  sgfx_restore_mode=0
  sgfx_saved_mode=""

  # seed（个人数据种子）：已存在就保持现状，绝不覆盖；缺失才初始化。
  if (( exists == 1 )) && [[ -n "${AN_SEED[$repo_path]:-}" ]]; then
    info "kept (seed - initialized only when missing): ${target}"
    kept=$((kept + 1))
    continue
  fi

  # runtime（装完由桌面/程序自行改写）：同样「存在即保持」。
  # 否则 --redo 07 会把 Noctalia 主题产物、登录背景打回仓库快照，还会连带丢掉 11 步加在
  # /etc/nwg-hello/background.png 上的 u:pang:rw ACL（install 会重建 inode），此后换壁纸就写不进去。
  if (( exists == 1 )) && [[ -n "${AN_RUNTIME[$repo_path]:-}" ]]; then
    # 例外：/etc/supergfxd.conf 里的 hotplug_type=Asus 是安装器必须保证的值（README 的「切集显重启又回混合」坑）。
    # 但整份覆盖会连用户选的 mode（iGPU/Hybrid）一起打回仓库快照——那是同一个坑的另一半。
    # 所以这里记下原 mode，照常部署后再回填（md5 复核在回填之前，不受影响；12 步对 runtime 名单只核存在性）。
    if [[ "$raw_target" != "/etc/supergfxd.conf" ]] || grep -q '"hotplug_type": "Asus"' "$target" 2>/dev/null; then
      info "kept (runtime - rewritten by the desktop): ${target}"
      kept=$((kept + 1))
      continue
    fi
    sgfx_saved_mode="$(sed -n 's/.*"mode"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$target" 2>/dev/null | head -1)"
    sgfx_restore_mode=1
    info "supergfxd: hotplug_type missing - redeploying, local mode will be kept (${sgfx_saved_mode:-none})"
  fi

  # machine-local（机器本地 /etc）：首次安装照常部署；07 已跑完过一次之后，已存在的内容不再覆盖
  # （否则 --redo 07 会把本机改过的内核参数/locale/登录 shell 静默打回仓库基线）。
  if (( exists == 1 )) && [[ "${AN_STAGE07_DONE:-0}" == "1" ]] && [[ -n "${AN_MACHINE_LOCAL[$repo_path]:-}" ]]; then
    info "kept (machine-local - stage 07 already completed once): ${target}"
    kept=$((kept + 1))
    continue
  fi

  actual_md5=""
  if (( exists == 1 )); then
    actual_md5="$(t_md5 "$target")"
  fi
  # 存在但读不出内容（$HOME 内 root 属主/权限 000 等）：不再走"覆盖 + 备份失败"的弯路，
  # 直接说清楚是权限问题。t_md5 对 0 字节文件也会返回 md5，空值只表示读不到。
  if (( exists == 1 )) && [[ "$ftype" == "regular file" && -z "$actual_md5" ]]; then
    warn "cannot read ${target} (root-owned or permission denied); fix it first, e.g. sudo chown $(id -un) -- \"${target}\" - the installer never reads or overwrites it as root by design"
    failed=$((failed + 1))
    continue
  fi

  # --keep-user-edits：内容与清单不同 = 你改过这份文件 → 保留你的版本、不覆盖也不备份（没覆盖就不需要副本）。
  # 只影响内容；只差权限位时仍按清单收敛（那是清单的 mode 语义，和这个开关无关）。
  if (( exists == 1 )) && [[ "${AN_KEEP_USER_EDITS:-0}" == "1" ]] && [[ "$actual_md5" != "$md5" ]]; then
    info "kept (user edit): ${target}"
    kept_user=$((kept_user + 1))
    if ! printf "%s\t%s\n" "$repo_path" "$target" >> "$KEPT_USER_FILE"; then
      warn "could not record the kept file for stage 12: ${KEPT_USER_FILE}"
    fi
    continue
  fi
  target_fs="$(fs_of_target "$target")"
  mode_enforced=1
  if ! fs_has_unix_perms "$target_fs"; then
    mode_enforced=0
    mode_skipped=$((mode_skipped + 1))
  fi

  # 清单 mode 是「最松的允许值」：目标已经被用户收得更紧（600/700）就保留，别在重跑时放宽回去。
  # 反过来（磁盘比清单松）仍然照清单收紧——权限只会往严的方向走。
  install_mode="$mode"
  if (( exists == 1 )) && (( mode_enforced == 1 )) && an_mode_not_looser "$(t_perms "$target")" "$mode"; then
    install_mode="$(t_perms "$target")"
  fi

  # 幂等跳过：常规文件且内容一致；支持权限位的文件系统上还要求权限位一致。
  if [[ "$ftype" == "regular file" && -n "$actual_md5" && "$actual_md5" == "$md5" ]]; then
    if (( mode_enforced == 0 )) || [[ "$(t_perms "$target")" == "$install_mode" ]]; then
      unchanged=$((unchanged + 1))
      continue
    fi
  fi

  if (( exists == 1 )); then
    if [[ "$actual_md5" == "$md5" ]]; then
      # 只改权限位也是一次改动：内容相同也不能省备份——旧权限位只留在 MANIFEST.tsv 里。
      if ! backup_overwritten "$target" "$ftype"; then
        warn "skipping ${target}: refusing to change permissions without a backup copy"
        failed=$((failed + 1))
        continue
      fi
      info "re-installing (mode or type differs): ${target}"
    else
      info "overwriting changed file: ${target}"
      if ! backup_overwritten "$target" "$ftype"; then
        warn "skipping ${target}: refusing to overwrite without a backup copy"
        failed=$((failed + 1))
        continue
      fi
    fi
  fi

  if [[ "$target" == "$HOME"/* ]]; then
    if ! install -D -m "$install_mode" "$src" "$target"; then
      warn "install failed: ${target}"
      failed=$((failed + 1))
      continue
    fi
  else
    if ! as_root install -D -m "$install_mode" "$src" "$target"; then
      warn "install failed (sudo): ${target}"
      failed=$((failed + 1))
      continue
    fi
  fi

  actual_md5="$(t_md5 "$target")"
  if [[ "$actual_md5" != "$md5" ]]; then
    warn "post-install verify failed (md5): ${target}"
    failed=$((failed + 1))
    continue
  fi
  if (( mode_enforced == 1 )); then
    actual_mode="$(t_perms "$target")"
    if [[ "$actual_mode" != "$install_mode" ]]; then
      warn "post-install verify failed (mode): ${target}"
      failed=$((failed + 1))
      continue
    fi
  fi

  # supergfxd：把覆盖前用户选的 mode 回填（整份覆盖只是为了拿到 hotplug_type=Asus）。
  if (( sgfx_restore_mode == 1 )); then
    if [[ -n "$sgfx_saved_mode" ]]; then
      if ! as_root sed -i "s/\"mode\"[[:space:]]*:[[:space:]]*\"[^\"]*\"/\"mode\": \"${sgfx_saved_mode}\"/" "$target"; then
        warn "supergfxd: could not restore mode ${sgfx_saved_mode} - check ${target} manually"
        failed=$((failed + 1))
        continue
      fi
      ok "supergfxd: hotplug_type=Asus restored, local mode kept (${sgfx_saved_mode})"
    else
      ok "supergfxd: hotplug_type=Asus restored (no previous mode found)"
    fi
    # 回填之后再确认一次：整份部署拿到的 hotplug_type 真的落上了（否则 iGPU 仍会回弹 Hybrid）。
    if ! grep -q '"hotplug_type": "Asus"' "$target" 2>/dev/null; then
      warn "supergfxd: hotplug_type missing after deploy - check ${target} manually"
      failed=$((failed + 1))
      continue
    fi
  fi
  deployed=$((deployed + 1))
done < "$MANIFEST"

kept_user_note=""
if (( kept_user > 0 )); then
  kept_user_note=", ${kept_user} kept (user edits)"
fi
summary "$(printf 'files: %d checked, %d deployed, %d unchanged, %d kept (seed/runtime)%s, %d failed' "$checked" "$deployed" "$unchanged" "$kept" "$kept_user_note" "$failed")"
if (( mode_skipped > 0 )); then
  info "note: ${mode_skipped} file(s) on a filesystem without Unix permission bits (vfat/msdos/exfat) - permission is governed by the mount options; mode checks skipped"
fi
if (( failed > 0 )); then
  die "Stage 07 config: ${failed} file(s) failed"
fi

# --- 4) 部署后收尾（幂等；对应样本中"配置文件之外"的形态面） ---
# a) 用户目录：user-dirs.dirs 只是映射，目录本体要建（样本另有截图目录）。
for d in Desktop Documents Downloads Music Videos Public Projects Templates Pictures/Screenshots; do
  if [[ ! -d "$HOME/$d" ]]; then
    mkdir -p "$HOME/$d"
    info "created user dir: ~/${d}"
  fi
done

# b) locale：locale.gen / locale.conf 已随文件部署，重建 locale 归档使其对后续会话生效。
if have locale-gen; then
  as_root locale-gen >/dev/null || die "locale-gen failed"
  ok "locale archives regenerated"
fi

# c) 登录 shell：与样本/物理机一致（fish；/etc/shells 已随文件部署）。
#    重跑（07 已跑完过）不动它：用户可能自己换过 shell，那是机器本地选择。
me="$(id -un)"
if [[ "${AN_STAGE07_DONE:-0}" == "1" ]]; then
  info "login shell left unchanged (stage 07 already completed; change it manually if needed)"
elif [[ -x /usr/bin/fish ]]; then
  if [[ "$(getent passwd "$me" | cut -d: -f7)" != "/usr/bin/fish" ]]; then
    as_root usermod -s /usr/bin/fish "$me" || die "failed to set login shell to fish"
    ok "login shell set to /usr/bin/fish for ${me}"
  fi
else
  warn "fish not installed - login shell left unchanged"
fi

# d) GRUB：/etc/default/grub 与主题已部署，重建菜单让主题生效（BIOS/UEFI 同一配置路径）。
# /boot 通常是 drwx------ root：普通用户 [[ -d /boot/grub ]] 恒为假，原先这条会被静默跳过，
# 于是 07/12 都报成功而主题从未生效。改用 root 探测，并在探测失败时明确告警。
if have grub-mkconfig; then
  # payload 的 GRUB_CMDLINE_LINUX 是按目标机（btrfs）写的：换到别的根文件系统上会生成起不来的菜单。
  # 非 btrfs 的机器上先把 rootfstype=btrfs 摘掉，再重建菜单。
  if [[ -z "${AN_TARGET_ROOT:-}" ]]; then
    rootfs="$(findmnt -no FSTYPE / 2>/dev/null || true)"
    if [[ -n "$rootfs" && "$rootfs" != "btrfs" ]] && grep -q 'rootfstype=btrfs' /etc/default/grub 2>/dev/null; then
      as_root sed -i 's/ *rootfstype=btrfs//' /etc/default/grub
      warn "root filesystem is ${rootfs}, not btrfs - removed rootfstype=btrfs from /etc/default/grub before regenerating the menu"
    fi
  fi
  if as_root test -d /boot/grub; then
    as_root grub-mkconfig -o /boot/grub/grub.cfg >/dev/null || die "grub-mkconfig failed"
    ok "GRUB menu regenerated (theme applied)"
  else
    warn "/boot/grub not found or not readable - GRUB menu NOT regenerated; the boot theme will not apply"
  fi
fi

# e) GSettings vendor override：/usr/share/glib-2.0/schemas/*.gschema.override 已随文件部署，
#    重编译 schema 归档让"系统默认值"生效（如 Mission Center 的外观默认值）。
#    需要该 schema 已安装（包由 03/06 步装入），否则跳过——不因一个可选程序中断安装。
if [[ -f /usr/share/glib-2.0/schemas/io.missioncenter.MissionCenter.gschema.xml ]]; then
  if have glib-compile-schemas; then
    as_root glib-compile-schemas /usr/share/glib-2.0/schemas || die "glib-compile-schemas failed"
    ok "GSettings schemas recompiled (vendor overrides applied)"
  else
    warn "glib-compile-schemas not available - gschema overrides not applied"
  fi
else
  warn "mission-center schema not installed - skipped GSettings override compile"
fi

# f) 登录背景的 ACL：11 步会加一次，但 install 覆盖会重建 inode、把 ACL 丢掉（改过壁纸后重跑 07 就会触发）。
#    这里再补一次，保证 rice-login-bg 下一次仍写得进去。
#    沙箱演练默认跳过（不碰真实 /etc）；要覆盖这条路径就把 AN_ACL_TARGET 指到沙箱里的文件。
acl_target="${AN_ACL_TARGET:-/etc/nwg-hello/background.png}"
if [[ -n "${AN_ACL_TARGET:-}" || -z "${AN_TARGET_ROOT:-}" ]] && [[ -e "$acl_target" ]] && have setfacl; then
  if grep -q "^user:${me}:rw-" < <(getfacl -p "$acl_target" 2>/dev/null); then
    info "ACL already present: u:${me}:rw on $(basename "$acl_target")"
  elif as_root setfacl -m "u:${me}:rw" "$acl_target"; then
    ok "ACL re-applied: u:${me}:rw on $(basename "$acl_target")"
  else
    warn "failed to re-apply the ACL on ${acl_target} - rice-login-bg will not be able to rewrite it"
  fi
fi

# g) 索引刷新：payload 带了三套字体和三个 .desktop，装完要重建缓存，否则首登可能落回默认字体、
#    yazi 也不出现在「打开方式」候选里（失败只 warn，不影响安装结果）。
if have fc-cache; then
  if as_root fc-cache -f >/dev/null 2>&1; then
    ok "font cache refreshed"
  else
    warn "fc-cache failed - the bundled fonts may not be picked up until the next login"
  fi
else
  warn "fc-cache not found - the bundled fonts may not be picked up until the next login"
fi
if have update-desktop-database; then
  if update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1; then
    ok "desktop database updated (~/.local/share/applications)"
  else
    warn "update-desktop-database failed - yazi may not show up in \"Open with\""
  fi
else
  warn "update-desktop-database not found - .desktop entries may not be picked up"
fi

# h) 终端效率工具（terminal-tools）的两半边必须同源：payload 的 config.fish 自带它的管理块，
#    Fish 半边（zoxide / 增强 cat）随文件部署就生效；但 Git 半边（delta pager、zdiff3 冲突标记、
#    colorMoved 等 6 个全局键）只有 `terminal-tools --enable` 才会写进 ~/.gitconfig。
#    只部署文件不补 Git 半边 → 重装后状态页报 6 条「尚未由本工具配置」，git diff/log 也没走 delta。
#    幂等：6 个键已全部到位就什么都不做；工具自己只在首次启用时记旧值，回退仍走 --disable。
#    GIT_KEYS / GIT_VALUES 必须与 payload 里 terminal-tools 的同名数组一致（tests/test-manifest-schema.sh 锁住）。
fish_conf="${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"
term_tools="$HOME/scripts/maintenance/terminal-tools"
tt_keys=(
  core.pager
  interactive.diffFilter
  delta.navigate
  delta.side-by-side
  merge.conflictstyle
  diff.colorMoved
)
tt_values=(
  delta
  'delta --color-only'
  true
  true
  zdiff3
  default
)
if have git && [[ -x "$term_tools" && -f "$fish_conf" ]] && grep -Fxq '# >>> maintenance terminal-tools >>>' "$fish_conf"; then
  tt_pending=0
  for i in "${!tt_keys[@]}"; do
    tt_now="$(git config --global --get-all "${tt_keys[$i]}" 2>/dev/null || true)"
    if [[ "$tt_now" != "${tt_values[$i]}" ]]; then
      tt_pending=$((tt_pending + 1))
    fi
  done
  if (( tt_pending == 0 )); then
    info "terminal-tools: git integration already applied"
  elif tt_log="$("$term_tools" --enable 2>&1)"; then
    ok "terminal-tools: git integration enabled (delta pager, zdiff3, colorMoved)"
  else
    # 与 12 步保持一致：12 把「管理块在、6 个键一个没设」当失败。只 warn 的话会出现
    # 「12 红、--redo 12 又修不了」的死局；这里当场停下，重跑 07 即可重试。
    printf '%s\n' "$tt_log" | sed 's/^/    /' >&2 || true
    die "terminal-tools --enable failed - git diff/log would not use delta; fix it and re-run: ./install.sh --redo 07"
  fi
elif [[ -f "$fish_conf" ]] && grep -Fxq '# >>> maintenance terminal-tools >>>' "$fish_conf"; then
  info "terminal-tools: not deployed or git missing - git integration skipped"
fi

ok "Stage 07 config: done"
