#!/usr/bin/env bash
# 多目标 rclone bisync 双向同步（Google Drive）
#
# 用法: cloud-sync.sh [选项] [目标...]
#   不带参数且运行在终端里 -> fzf 多选菜单
#   不带参数且非终端（systemd） -> 同步全部目标
#
# 选项:
#   --list            列出已注册目标后退出
#   --all             同步全部目标
#   --group <组>      只同步某组目标（obsidian|projects）
#   --resync          重建双向基线（首次启用或基线损坏时使用）
#   --dry-run         只演练，不写入云端或本地
#   --menu            fuzzel 图形菜单（桌面快捷键调用）
#   -h, --help        显示本帮助
set -uo pipefail

# systemd 不继承 shell 代理，显式注入
export HTTP_PROXY="http://127.0.0.1:7890"
export HTTPS_PROXY="http://127.0.0.1:7890"
export ALL_PROXY="socks5://127.0.0.1:7890"
export NO_PROXY="localhost,127.0.0.1,::1"

LOG_DIR="$HOME/.local/share"
RCLONE_BIN="/usr/bin/rclone"
LOG_MAX_BYTES=5242880
LOG_KEEP_BYTES=1048576

# 目标注册表: 组|名称|本地路径|远端路径|过滤器文件|日志文件
# 新增目录时在此追加一行，然后执行: cloud-sync.sh --resync <名称>
TARGETS=(
  "obsidian|obsidian|$HOME/obsidian/学习笔记|gdrive:Obsidian/学习笔记|$HOME/.config/cloud-sync/obsidian.filter|rclone-obsidian.log"
  "projects|pi-ui|$HOME/Projects/pi-ui|gdrive:Projects/pi-ui|$HOME/.config/cloud-sync/projects.filter|rclone-projects.log"
  "projects|rjsupplicant-gui|$HOME/Projects/rjsupplicant-gui|gdrive:Projects/rjsupplicant-gui|$HOME/.config/cloud-sync/projects.filter|rclone-projects.log"
  "projects|study|$HOME/Projects/study|gdrive:Projects/study|$HOME/.config/cloud-sync/projects.filter|rclone-projects.log"
  "projects|workbuddy-gateway|$HOME/Projects/workbuddy-gateway|gdrive:Projects/workbuddy-gateway|$HOME/.config/cloud-sync/projects.filter|rclone-projects.log"
  "projects|截图|$HOME/Projects/截图|gdrive:Projects/截图|$HOME/.config/cloud-sync/projects.filter|rclone-projects.log"
  "config|agents|$HOME/.agents|gdrive:Config/agents|$HOME/.config/cloud-sync/agents.filter|rclone-config.log"
  "docs|md|$HOME/md|gdrive:Markdown|$HOME/.config/cloud-sync/md.filter|rclone-docs.log"
)

usage() {
  sed -n '2,14p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

# 日志自轮转：超过 5MB 时只保留最后 1MB
rotate_log() {
  local log="$1"
  [ -f "$log" ] || return 0
  if [ "$(stat -c%s "$log")" -gt "$LOG_MAX_BYTES" ]; then
    tail -c "$LOG_KEEP_BYTES" "$log" > "$log.tmp" && mv "$log.tmp" "$log"
  fi
}

target_names() {
  local spec
  for spec in "${TARGETS[@]}"; do
    IFS='|' read -r _ name _ <<< "$spec"
    printf '%s\n' "$name"
  done
}

target_groups() {
  local spec
  for spec in "${TARGETS[@]}"; do
    IFS='|' read -r group _ <<< "$spec"
    printf '%s\n' "$group"
  done | sort -u
}

# 按名称取一条注册表记录，找不到返回 1
get_target() {
  local want="$1" spec
  for spec in "${TARGETS[@]}"; do
    local group name
    IFS='|' read -r group name _ <<< "$spec"
    if [ "$name" = "$want" ]; then
      printf '%s\n' "$spec"
      return 0
    fi
  done
  return 1
}

print_list() {
  local spec group name local_dir remote filter log
  printf '%-8s %-22s %-38s %s\n' "组" "名称" "本地路径" "远端路径"
  for spec in "${TARGETS[@]}"; do
    IFS='|' read -r group name local_dir remote filter log <<< "$spec"
    printf '%-8s %-22s %-38s %s\n' "$group" "$name" "$local_dir" "$remote"
  done
}

pick_interactively() {
  local spec group name local_dir remote filter log picked
  local output
  output=$(
    {
      printf 'all\t[全部] 同步所有目标\n'
      for spec in "${TARGETS[@]}"; do
        IFS='|' read -r group name local_dir remote filter log <<< "$spec"
        printf '%s\t%s ←→ %s\n' "$name" "$local_dir" "$remote"
      done
    } | fzf --multi \
        --delimiter='\t' \
        --with-nth=2 \
        --accept-nth=1 \
        --prompt='选择要同步的目标（Tab 多选，Enter 确认）> ' \
        --header='Esc 取消' \
        --height=100%
  ) || return 1

  [ -n "$output" ] || return 1
  while IFS= read -r picked; do
    [ -z "$picked" ] && continue
    if [ "$picked" = "all" ]; then
      printf 'all\n'
      return 0
    fi
    printf '%s\n' "${picked%%$'\t'*}"
  done <<< "$output"
}

resolve_selection() {
  local -a requested=() group_filter=()
  local do_all=0 name group spec match

  while [ $# -gt 0 ]; do
    case "$1" in
      --all) do_all=1 ;;
      --group)
        shift
        [ -n "${1:-}" ] || { echo "错误: --group 需要一个组名" >&2; exit 2; }
        group_filter+=("$1")
        ;;
      *) requested+=("$1") ;;
    esac
    shift
  done

  if [ "$do_all" -eq 1 ]; then
    target_names
    return 0
  fi

  for name in "${requested[@]}"; do
    get_target "$name" > /dev/null || { echo "错误: 未注册的目标 '$name'（运行 --list 查看）" >&2; exit 2; }
    printf '%s\n' "$name"
  done

  if [ "${#group_filter[@]}" -gt 0 ]; then
    for group in "${group_filter[@]}"; do
      match=0
      for spec in "${TARGETS[@]}"; do
        IFS='|' read -r spec_group name _ <<< "$spec"
        if [ "$spec_group" = "$group" ]; then
          printf '%s\n' "$name"
          match=1
        fi
      done
      [ "$match" -eq 1 ] || { echo "错误: 未知组 '$group'（可用: $(target_groups | tr '\n' ' ')）" >&2; exit 2; }
    done
  fi
}

sync_one() {
  local name="$1" resync="$2" dry_run="$3"
  local spec group local_dir remote filter log lock_file rc start end

  spec="$(get_target "$name")" || { echo "错误: 未注册的目标 '$name'" >&2; return 1; }
  IFS='|' read -r group name local_dir remote filter log <<< "$spec"
  log="$LOG_DIR/$log"

  if [ ! -d "$local_dir" ]; then
    echo "跳过 $name: 本地目录不存在 ($local_dir)" >&2
    return 1
  fi
  if [ -z "$(ls -A "$local_dir" 2>/dev/null)" ]; then
    # 本地为空时 bisync 可能把云端清空，直接拒绝
    echo "跳过 $name: 本地目录为空 ($local_dir)，为避免清空云端已中止" >&2
    return 1
  fi
  if [ ! -f "$filter" ]; then
    echo "跳过 $name: 过滤器文件不存在 ($filter)" >&2
    return 1
  fi

  mkdir -p "$LOG_DIR"
  rotate_log "$log"

  # 每个目标独立锁，互不阻塞；同一目标不并发
  lock_file="/tmp/cloud-sync-$(printf '%s' "$name" | tr -c 'A-Za-z0-9._-' '_').lock"
  exec 200>"$lock_file"
  if ! flock -n 200; then
    echo "[$(date '+%Y-%m-%d %H:%M:%S')] $name: 上一次同步仍在进行，跳过本次" >> "$log"
    echo "跳过 $name: 上一次同步仍在进行"
    return 0
  fi

  local log_offset
  log_offset=$(stat -c%s "$log" 2>/dev/null || echo 0)

  local -a args=(bisync "$local_dir" "$remote"
    --modify-window 2s
    --resilient
    --recover
    --filters-file "$filter"
    --log-file "$log"
    --log-level NOTICE)
  if [ "$resync" -eq 1 ]; then
    # 重建基线时以本地为准（path1）。云端独有文件会被删除，执行前请核对。
    args+=(--resync)
  fi
  if [ "$dry_run" -eq 1 ]; then
    args+=(--dry-run)
  fi
  [ -t 1 ] && args+=(--progress)

  # Google Drive 后端在父目录不存在时会报 directory not found，先确保远端目录存在
  if [ "$dry_run" -eq 0 ]; then
    if ! "$RCLONE_BIN" mkdir "$remote" --log-file "$log" --log-level NOTICE; then
      echo "[$(date '+%Y-%m-%d %H:%M:%S')] $name: 创建远端目录失败（$remote）" >> "$log"
      echo "<== $name: 失败（无法创建远端目录 $remote）" >&2
      exec 200>&-
      return 1
    fi
  fi

  local mode_suffix=""
  if [ "$resync" -eq 1 ]; then
    mode_suffix="（重建基线）"
  fi
  if [ "$dry_run" -eq 1 ]; then
    mode_suffix="$mode_suffix（dry-run）"
  fi
  echo "==> $name: $local_dir ←→ $remote$mode_suffix"
  start=$(date +%s)
  "$RCLONE_BIN" "${args[@]}"
  rc=$?
  end=$(date +%s)

  if [ "$rc" -eq 0 ]; then
    echo "[$(date '+%Y-%m-%d %H:%M:%S')] $name: 同步完成（$((end - start))s）" >> "$log"
    echo "<== $name: 完成（$((end - start))s）"
  elif [ "$resync" -eq 0 ] && [ "$rc" -eq 7 ] && tail -c +$((log_offset + 1)) "$log" 2>/dev/null | grep -qiE "cannot find prior Path1 or Path2|must run --resync"; then
    # 首次使用或上次异常中断导致无基线：给出明确指引并按“跳过”处理，避免定时器反复告警
    echo "[$(date '+%Y-%m-%d %H:%M:%S')] $name: 缺少双向同步基线，已跳过；请执行 cloud-sync.sh --resync $name" >> "$log"
    echo "<== $name: 跳过（尚未建立基线，先执行 --resync $name）" >&2
    rc=0
  else
    echo "[$(date '+%Y-%m-%d %H:%M:%S')] $name: 同步失败，退出码 $rc（日志: $log）" >> "$log"
    echo "<== $name: 失败（退出码 $rc，日志: $log）；可尝试 --resync $name 重建基线" >&2
  fi
  exec 200>&-
  return "$rc"
}

# 把日志时间戳转成「几分钟前」，用于菜单里的状态列
rel_time() {
  local stamp="$1" ts now diff
  ts=$(date -d "$stamp" +%s 2>/dev/null) || { printf '%s' "$stamp"; return; }
  now=$(date +%s)
  diff=$((now - ts))
  if [ "$diff" -lt 60 ]; then
    printf '刚刚'
  elif [ "$diff" -lt 3600 ]; then
    printf '%d 分钟前' $((diff / 60))
  elif [ "$diff" -lt 86400 ]; then
    printf '%d 小时前' $((diff / 3600))
  elif [ "$diff" -lt 172800 ]; then
    printf '昨天 %s' "$(date -d "$stamp" +%H:%M)"
  else
    printf '%s' "$(date -d "$stamp" +'%m-%d %H:%M')"
  fi
}

menu_fuzzel() {
  command -v fuzzel >/dev/null 2>&1 || { echo "错误: 未安装 fuzzel" >&2; return 1; }

  local -a entries=() names=()
  entries+=("⇄  全部同步（所有目标）")
  names+=("all")

  local spec group name local_dir remote filter log line stamp status
  for spec in "${TARGETS[@]}"; do
    IFS='|' read -r group name local_dir remote filter log <<< "$spec"
    log="$LOG_DIR/$log"
    line=$(grep -F "] $name: " "$log" 2>/dev/null | tail -1)
    if [ -n "$line" ]; then
      stamp=$(printf '%s' "$line" | sed -E 's/^\[([0-9-]+ [0-9:]+)\].*/\1/')
      rel=$(rel_time "$stamp")
      case "$line" in
        *同步完成*) status="$rel" ;;
        *跳过*)     status="$rel · 跳过" ;;
        *失败*)     status="$rel · 失败" ;;
        *)          status="$rel" ;;
      esac
      icon="✓"
    else
      status="未同步"
      icon="·"
    fi
    entries+=("$(printf '%s  %s  ·  %s' "$icon" "$name" "$status")")
    names+=("$name")
  done

  local pick target label
  # --no-sort 保证下标与输入顺序一致
  pick=$(printf '%s\n' "${entries[@]}" | fuzzel --dmenu --index --no-sort \
    --config="$HOME/.config/fuzzel/cloud-sync.ini" \
    --mesg='Enter 同步 · Esc 取消' 2>/dev/null) || return 0
  [ -n "${pick:-}" ] || return 0
  target="${names[$pick]:-}"
  [ -n "$target" ] || return 0

  if [ "$target" = "all" ]; then label="全部目标"; else label="$target"; fi
  notify-send -a "云同步" "开始同步 $label" "完成后会再通知" 2>/dev/null || true

  local out done_n=0 skip_n=0 fail_list="" t
  if [ "$target" = "all" ]; then
    for t in "${names[@]}"; do
      [ "$t" = "all" ] && continue
      out=$(sync_one "$t" 0 0 2>&1)
      if printf '%s\n' "$out" | grep -qF "<== $t: 完成"; then
        done_n=$((done_n + 1))
      elif printf '%s\n' "$out" | grep -q "跳过"; then
        skip_n=$((skip_n + 1))
      else
        fail_list="$fail_list $t"
      fi
    done
  else
    out=$(sync_one "$target" 0 0 2>&1)
    if printf '%s\n' "$out" | grep -qF "<== $target: 完成"; then
      done_n=1
    elif printf '%s\n' "$out" | grep -q "跳过"; then
      skip_n=1
    else
      fail_list="$target"
    fi
  fi

  if [ -z "$fail_list" ]; then
    notify-send -a "云同步" "同步完成 $label" "完成 $done_n 个，跳过 $skip_n 个" 2>/dev/null || true
  else
    notify-send -a "云同步" -u critical "同步未完成 $label" "失败:$fail_list；跳过 $skip_n 个；详见 ~/.local/share/rclone-projects.log" 2>/dev/null || true
  fi
  return 0
}

main() {
  local -a names=()
  local list_only=0 resync=0 dry_run=0 name rc=0 failed=()

  while [ $# -gt 0 ]; do
    case "$1" in
      --list) list_only=1; shift ;;
      --menu) menu_fuzzel; exit $? ;;
      --resync) resync=1; shift ;;
      --dry-run) dry_run=1; shift ;;
      -h|--help) usage; exit 0 ;;
      --all|--group)
        # 交给 resolve_selection 统一处理
        names+=("$1")
        if [ "$1" = "--group" ]; then
          shift
          names+=("${1:-}")
        fi
        shift
        ;;
      -*) echo "错误: 未知选项 '$1'" >&2; usage >&2; exit 2 ;;
      *) names+=("$1"); shift ;;
    esac
  done

  if [ "$list_only" -eq 1 ]; then
    print_list
    exit 0
  fi

  local -a selection=()
  if [ "${#names[@]}" -eq 0 ]; then
    if [ -t 0 ] && [ -t 1 ]; then
      local picked_text
      picked_text="$(pick_interactively)" || { echo "已取消"; exit 130; }
      mapfile -t selection <<< "$picked_text"
    else
      mapfile -t selection < <(target_names)
    fi
  else
    local resolved
    # 命令替换保留 resolve_selection 的退出码，未知目标/组时直接退出 2
    resolved="$(resolve_selection "${names[@]}")" || exit 2
    mapfile -t selection <<< "$resolved"
  fi

  # 去重
  local -A seen=()
  local -a uniq=()
  for name in "${selection[@]}"; do
    [ -n "$name" ] || continue
    [ -n "${seen[$name]:-}" ] && continue
    seen[$name]=1
    uniq+=("$name")
  done
  selection=("${uniq[@]}")

  if [ "${#selection[@]}" -eq 0 ]; then
    echo "没有可同步的目标" >&2
    exit 2
  fi

  # 菜单里选择「全部」时展开为完整目标列表
  if printf '%s\n' "${selection[@]}" | grep -qx 'all'; then
    mapfile -t selection < <(target_names)
  fi

  for name in "${selection[@]}"; do
    sync_one "$name" "$resync" "$dry_run" || { rc=1; failed+=("$name"); }
  done

  if [ "$rc" -ne 0 ]; then
    echo "失败目标: ${failed[*]}" >&2
  fi
  exit "$rc"
}

main "$@"
