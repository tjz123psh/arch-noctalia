#!/usr/bin/env bash
# lib/common.sh — 公共工具：输出、守卫、确认、清单读取辅助。
# 说明：输出刻意保持英文与确定性（无时间戳、无随机），保证裸 TTY 可读、预览输出可复现。
# shellcheck disable=SC1091

[[ -n "${_AN_COMMON_LOADED:-}" ]] && return 0
_AN_COMMON_LOADED=1

AN_ROOT_DIR="${AN_ROOT_DIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
# shellcheck disable=SC2034  # AN_STATE_DIR 供 install.sh（source 本文件）使用
# 状态目录（续装记录 steps.done + 覆盖备份 overwritten/）：**不放仓库里**——否则删掉/重克隆仓库，
# 备份和续装记录就一起没了。旧布局（clone 内 .state）若已存在则沿用，避免打断进行中的安装；
# 需要时可用 AN_STATE_DIR 显式覆盖。
if [[ -n "${AN_STATE_DIR:-}" ]]; then
  :
elif [[ -d "${AN_ROOT_DIR}/.state" ]]; then
  AN_STATE_DIR="${AN_ROOT_DIR}/.state"
else
  AN_STATE_DIR="${XDG_STATE_HOME:-${HOME}/.local/state}/arch-noctalia"
fi

# --- 输出 ---
# install.sh 跑步骤时会导出 AN_QUIET=1：步骤内部只留 warn/error（外加阶段进度那几行），
# 免得 520 行的 "deployed: ..." 把屏幕刷没。单独跑某个步骤时默认照旧全量输出，便于排错。
info()    { [[ "${AN_QUIET:-0}" == "1" ]] && return 0; printf '[info]  %s\n' "$*"; }
ok()      { [[ "${AN_QUIET:-0}" == "1" ]] && return 0; printf '[ok]    %s\n' "$*"; }
summary() { [[ "${AN_QUIET:-0}" == "1" ]] && return 0; printf '[info]  %s\n' "$*"; }
warn()    { printf '[warn]  %s\n' "$*" >&2; }
error()   { printf '[error] %s\n' "$*" >&2; }
die()     { error "$@"; exit 1; }

have() { command -v "$1" >/dev/null 2>&1; }

# 包管理器（pacman/paru）的输出很长：默认 quiet 下只留 stderr（下载/构建的逐行日志不再刷屏，
# 进度与错误照旧可见）；--verbose 时原样透传。用法：pkg_run as_root pacman -S ... / pkg_run paru -S ...
pkg_run() {
  if [[ "${AN_QUIET:-0}" == "1" ]]; then
    "$@" >/dev/null
  else
    "$@"
  fi
}

# --- root 操作（目标机已按 §9.1 装好 sudo） ---
as_root() { sudo "$@"; }

# --- 步骤守卫：步骤脚本只允许经 install.sh 运行（防手滑直跑） ---
require_orchestrator() {
  if [[ "${AN_RUN:-0}" != "1" ]]; then
    error "This step must run via install.sh (safety guard)."
    error "Standalone execution requires: AN_RUN=1"
    exit 64
  fi
}

# --- 清单读取：去掉注释与空行 ---
manifest_rows() {
  local f="$1"
  [[ -f "$f" ]] || return 0
  grep -vE '^[[:space:]]*(#|$)' "$f" || true
}

# --- 清单数据行计数（用于预览输出；确定性） ---
count_rows() {
  local f="$1"
  if [[ -f "$f" ]]; then
    manifest_rows "$f" | wc -l | tr -d ' '
  else
    echo 0
  fi
}

# --- 部署校验：目标属性读取（普通用户 → root 回退） ---
# 系统文件（$HOME 之外）归 root：普通用户读不到时用 root 重试一次。
# 场景：ESP 以 fmask/dmask=0077 挂载时 /boot 对普通用户不可进入（见 README 要点）。
# 用法：t_type FILE（-L 跟随软链的文件类型）/ t_perms FILE（权限位）/ t_md5 FILE（内容 md5）。
_target_probe() { # $1=type|perms|md5  $2=target
  local kind="$1" t="$2" asroot=0 out=""
  while :; do
    case "$kind" in
      type)
        # %F 输出是本地化文本（zh_CN 下为"普通文件"）——强制 C locale，纯用户侧/root 侧一致。
        # root 侧用 env 显式传 LC_ALL，不依赖 sudo 的 env_keep 配置。
        if (( asroot == 0 )); then
          out="$(LC_ALL=C stat -L -c '%F' -- "$t" 2>/dev/null)"
        else
          out="$(as_root env LC_ALL=C stat -L -c '%F' -- "$t" 2>/dev/null)"
        fi
        # coreutils 把空文件报为 "regular empty file"——归一为 "regular file"（调用方只关心是否常规文件）。
        if [[ "$out" == "regular empty file" ]]; then
          out="regular file"
        fi
        ;;
      perms)
        if (( asroot == 0 )); then
          out="$(stat -c '%a' -- "$t" 2>/dev/null)"
        else
          out="$(as_root stat -c '%a' -- "$t" 2>/dev/null)"
        fi
        ;;
      md5)
        if (( asroot == 0 )); then
          out="$(md5sum -- "$t" 2>/dev/null | awk '{print $1}')"
        else
          out="$(as_root md5sum -- "$t" 2>/dev/null | awk '{print $1}')"
        fi
        ;;
    esac
    if [[ -n "$out" ]]; then
      break
    fi
    if (( asroot == 1 )); then
      break
    fi
    if [[ "$t" == "${HOME}"/* ]]; then
      break
    fi
    asroot=1
  done
  printf '%s' "$out"
}
t_type()  { _target_probe type "$1"; }
t_perms() { _target_probe perms "$1"; }
t_md5()   { _target_probe md5 "$1"; }

# --- 目标路径解析：沙箱重写 + 顶层目录白名单 ---
# AN_TARGET_ROOT：非空时把清单里的目标重写到该前缀之下（测试/演练用；真实安装留空 = 原样写系统）。
# 白名单 AN_TARGET_ALLOW：目标必须落在这些顶层目录之一，防止清单笔误（相对路径、/tmp/…、漏前导斜杠）
# 把文件丢到意外位置。两者都只作用于「清单 → 实际路径」这一步。
# 用法：an_resolve_target "/home/pang/.bash_profile" → stdout 实际路径；非绝对/不在白名单 → rc=1
an_resolve_target() {
  local t="$1" allow p norm
  if [[ "$t" != /* ]]; then
    warn "manifest target is not an absolute path: ${t}"
    return 1
  fi
  # 归一化：realpath -m 会解析已存在路径上的软链（含末段），但不要求路径存在，
  # 同时消掉 ".."：/opt/../tmp/x → /tmp/x（少了这一步，前缀白名单可被 ".." 绕过）。
  # 注意：AN_TARGET_ROOT 前缀是在解析之后才拼上的，所以沙箱里的软链不会被跟随，
  # 沙箱演练不能仿真软链目标（真实安装里 $target 恒为解析后的普通文件）。
  if ! norm="$(realpath -m -- "$t" 2>/dev/null)"; then
    warn "cannot normalise manifest target: ${t}"
    return 1
  fi
  t="$norm"
  allow="${AN_TARGET_ALLOW:-/home/ /etc/ /usr/share/ /usr/local/ /var/lib/ /var/cache/ /boot/ /opt/}"
  # shellcheck disable=SC2086  # allow 是空格分隔的前缀列表，这里就是要按词展开
  for p in $allow; do
    if [[ "$t" == "$p"* ]]; then
      printf '%s%s' "${AN_TARGET_ROOT:-}" "$t"
      return 0
    fi
  done
  # 目标是软链时 realpath 会先解析到真实文件（链接本身原样保留，写入落在真实文件上）。
  # 解析结果不在白名单里时报错要能看出这是「链接指到外面去了」，否则现场只看到一串无语的路径。
  if [[ -L "${1}" ]]; then
    warn "manifest target is a symlink to ${t}, which is outside the allowed prefixes (AN_TARGET_ALLOW='${allow}'): check where ${1} points"
  else
    warn "manifest target outside the allowed prefixes (AN_TARGET_ALLOW='${allow}'): ${t}"
  fi
  return 1
}
# 目标所在文件系统的类型（沿路径向上找到第一个对当前用户可见的位置）。
fs_of_target() {
  local p="$1"
  while [[ ! -e "$p" && "$p" != "/" ]]; do
    p="$(dirname -- "$p")"
  done
  stat -f -c '%T' -- "$p" 2>/dev/null || printf ''
}

# /etc/default/grub 的受管内容允许一处机器相关派生：07 在非 btrfs 根上会摘掉 rootfstype=<fs>
# （不摘的话生成的菜单起不来，见 steps/07-config.sh 的 GRUB 段）。12 比对内容时用本函数把两侧的
# rootfstype=<值> 归一到同一形态；除此之外的任何差异仍然照常报错。
grub_defaults_canonical() { # $1=文件路径
  sed -E 's/[[:space:]]*rootfstype=[^[:space:]"]+//g' -- "${1:?grub_defaults_canonical needs a file}"
}

# FAT 系文件系统没有 Unix 权限位——权限由挂载选项（fmask/dmask）统一决定，不能逐文件校验/设置。
fs_has_unix_perms() { # $1=fs type（如 vfat/exfat/btrfs）
  case "${1:-}" in
    vfat|msdos|exfat) return 1 ;;
    *) return 0 ;;
  esac
}

# --- seed 清单（个人数据种子：只在缺失时初始化，绝不覆盖已有内容；见 manifests/seed.tsv） ---
# shellcheck disable=SC2034  # AN_SEED 供 source 本文件的步骤脚本消费；此处只负责填充
load_seed_targets() { # 填充全局关联数组 AN_SEED[]（键 = files.tsv 的 repo 路径列）
  declare -gA AN_SEED=()
  local p _note
  [[ -f "${AN_ROOT_DIR}/manifests/seed.tsv" ]] || return 0
  # 末行没有换行时 read 仍返回非零但已读到数据——用 || [[ -n $p ]] 兜住。
  while IFS=$'\t' read -r p _note || [[ -n "$p" ]]; do
    if [[ -z "$p" || "$p" == "#"* ]]; then
      continue
    fi
    AN_SEED["$p"]=1
  done < "${AN_ROOT_DIR}/manifests/seed.tsv"
}

# 机器本地 /etc 名单（见 manifests/machine-local.tsv）：只要 07 在这台机器上已经跑完过一次
# （AN_STAGE07_DONE=1），已存在的目标就保持现状——重跑不该把机器本地的调整打回仓库基线。
# 键 = files.tsv 的 repo 路径列。
# shellcheck disable=SC2034  # AN_MACHINE_LOCAL 由 steps/07-config.sh 消费
load_machine_local_targets() {
  declare -gA AN_MACHINE_LOCAL=()
  local p _note
  [[ -f "${AN_ROOT_DIR}/manifests/machine-local.tsv" ]] || return 0
  # 末行没有换行时 read 仍返回非零但已读到数据——用 || [[ -n $p ]] 兜住。
  while IFS=$'\t' read -r p _note || [[ -n "$p" ]]; do
    if [[ -z "$p" || "$p" == "#"* ]]; then
      continue
    fi
    AN_MACHINE_LOCAL["$p"]=1
  done < "${AN_ROOT_DIR}/manifests/machine-local.tsv"
}


# 07 用 --keep-user-edits 保留的文件（<state>/kept-user-edits.tsv，两列：repo 路径、目标路径）。
# 12-verify 用同一份名单，把「用户明确保留的改动」从安装失败里摘出来（否则保留完一跑自检就红）。
# 键 = files.tsv 的 repo 路径列。
# shellcheck disable=SC2034  # AN_KEPT_USER 由 steps/12-verify.sh 消费
load_kept_user_targets() {
  declare -gA AN_KEPT_USER=()
  local p _target
  [[ -f "${AN_STATE_DIR}/kept-user-edits.tsv" ]] || return 0
  while IFS=$'\t' read -r p _target || [[ -n "$p" ]]; do
    if [[ -z "$p" || "$p" == "#"* ]]; then
      continue
    fi
    AN_KEPT_USER["$p"]=1
  done < "${AN_STATE_DIR}/kept-user-edits.tsv"
}

# 运行时重写名单：这些文件由桌面/程序在安装后自行改写（Noctalia 主题产物、登录背景同步 hook 等），
# 12-verify 对它们只核对「存在」、不核对内容（否则机器用过一段时间后自检必然报失败）。
# 键 = files.tsv 的 repo 路径列。
# shellcheck disable=SC2034  # AN_RUNTIME 由 steps/12-verify.sh 消费
load_runtime_targets() {
  declare -gA AN_RUNTIME=()
  local p _note
  [[ -f "${AN_ROOT_DIR}/manifests/runtime-regenerated.tsv" ]] || return 0
  while IFS=$'\t' read -r p _note || [[ -n "$p" ]]; do
    if [[ -z "$p" || "$p" == "#"* ]]; then
      continue
    fi
    AN_RUNTIME["$p"]=1
  done < "${AN_ROOT_DIR}/manifests/runtime-regenerated.tsv"
}

# 权限位比较：$1 是否不比 $2 松（$1 没有 $2 缺少的位）。
# 清单 mode 是「最松的允许值」：用户把受管文件收紧到 600/700 时，重跑要保留原样，不能放宽回 644/755。
# 用法：an_mode_not_looser 600 644 → 0（更严）；an_mode_not_looser 666 644 → 1（更松）。
an_mode_not_looser() {
  local disk="$1" want="$2"
  (( (8#$disk & ~8#$want & 07777) == 0 ))
}

# --- 覆盖备份目录名 ---
# 同一秒内跑两次（07 重跑、07/08 连跑）要落到不同目录，否则第二次的 cp 会把第一次的备份覆盖掉。
# 参数 1 = state 目录，参数 2 = 基准时间戳（默认 date +%Y%m%d-%H%M%S）。
# 输出 <state>/overwritten/ 下尚不存在的 RUN_TS；冲突时依次追加 -2 / -3 …
# 用法：RUN_TS="$(an_unique_backup_run_ts "$AN_STATE_DIR")"
an_unique_backup_run_ts() {
  local state="$1" base="${2:-$(date +%Y%m%d-%H%M%S)}" ts suffix=1
  ts="$base"
  while [[ -e "${state}/overwritten/${ts}" ]]; do
    suffix=$((suffix + 1))
    ts="${base}-${suffix}"
  done
  printf '%s' "$ts"
}
