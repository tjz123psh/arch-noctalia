#!/usr/bin/env bash
# tests/test-07-deploy-sandbox.sh — 07 的端到端沙箱回归（不碰真机）。
#   1) 全量部署：真实 manifests/files.tsv 的每一行全部落到 <沙箱 root> 之下，
#      逐个核对「存在 + 权限位 == 清单 mode + md5 == 清单 md5」（预置的 seed 目标只核存在性），
#      且部署循环零 warn；
#   2) seed：预置用户内容的种子文件必须保持原样（kept (seed)）；
#   3) 幂等：第二次运行全 unchanged；
#   4) 失败路径：目标目录不可写 → 必须 rc≠0 且摘要行体现 failed（守住「装坏了要报错」）；
#   5) 目标白名单：相对路径 / 白名单外（/tmp/…）目标必须在部署前被拒；
#   6) terminal-tools：部署完成后 Git 半边（6 个全局键 + 回退状态文件）必须到位，
#      且重跑 07 不得重写它们（首次启用前的旧值要能留到 --disable）。
# 安全：所有写入都发生在 mktemp 沙箱内（AN_TARGET_ROOT + HOME 都在沙箱里，
#       且 sandbox-sudo 只放行沙箱内的绝对路径）；脚本开头有自检，沙箱路径异常直接退出。
set -Eeuo pipefail
# 夹具权限必须确定：调用方 umask 可能是 077，会让"预置的 seed 文件"变成 600 而与清单的 644 冲突
# （seed 是用户数据，部署时保持原样，权限由用户/夹具决定，不该当成部署失败）。
umask 022
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
fail=0
bad() { echo "[FAIL] $*"; fail=1; }

sandbox="$(mktemp -d)"
trap 'rm -rf "$sandbox"' EXIT

# 安全自检：沙箱必须在 mktemp 目录内（防止变量写错导致真机被写）。
case "$sandbox" in /tmp/*|/var/tmp/*) ;; *) echo "[FAIL] sandbox is not under /tmp: $sandbox"; exit 1;; esac
# 所有步骤都在沙箱目录里执行：清单万一出现相对路径目标，落点也在沙箱内而不是仓库 cwd（2026-10-10 教训）。
cd "$sandbox"

make_stubs() { # $1=stubdir $2=root $3=repo
  local d="$1"
  mkdir -p "$d"
  local c
  for c in pacman paru yay systemctl snapper usermod locale-gen grub-mkconfig \
           glib-compile-schemas getfacl mkinitcpio gsettings \
           bat zoxide delta fish; do
    printf '#!/bin/sh\nexit 0\n' > "$d/$c"; chmod +x "$d/$c"
  done
  # 会记账的 no-op：用来证明收尾阶段真的调用了缓存重建/ACL（不是"代码里写了"就算数）。
  for c in setfacl fc-cache update-desktop-database; do
    cat > "$d/$c" <<'STUB'
#!/bin/sh
printf '%s %s\n' "${0##*/}" "$*" >> "$(dirname "$0")/calls.log"
exit 0
STUB
    chmod +x "$d/$c"
  done
  sed -e "s|@ROOT@|$2|" -e "s|@REPO@|$3|" > "$d/sudo" <<'STUB'
#!/bin/sh
root="@ROOT@"; repo="@REPO@"
case "$1" in
  install|cp|mv|tee|cat|rm|mkdir|ln|touch|chmod|chown|md5sum|stat)
    for a in "$@"; do
      # 含 "/" 的参数（绝对或相对）都必须落在沙箱/仓库副本内 → 相对路径不再能穿透。
      case "$a" in */*) case "$a" in "$root"/*|"$repo"/*) ;; *) echo "sandbox-sudo: refuse $a" >&2; exit 1;; esac;; esac
    done ;;
esac
exec "$@"
STUB
  chmod +x "$d/sudo"
}

make_repo() { # $1=repo 沙箱仓库目录（steps/lib/payload 就位）
  mkdir -p "$1/manifests"
  ln -sfn "$ROOT_DIR/lib" "$1/lib"
  ln -sfn "$ROOT_DIR/payload" "$1/payload"
  cp -a "$ROOT_DIR/steps" "$1/steps"
}

# ---------- A. 全量部署 ----------
A="$sandbox/a"; arepo="$A/repo"; aroot="$A/root"; ahome="$aroot/home/pang"; astub="$A/stub-bin"
mkdir -p "$ahome"; make_repo "$arepo"; make_stubs "$astub" "$aroot" "$arepo"
for m in "$ROOT_DIR"/manifests/*.tsv; do cp -- "$m" "$arepo/manifests/"; done

seed_row="$(grep -vE '^[[:space:]]*(#|$)' "$arepo/manifests/seed.tsv" | head -1)"
seed_repo="$(printf '%s' "$seed_row" | cut -f1)"
seed_target="$(awk -F'\t' -v p="$seed_repo" '$1==p {print $2; exit}' "$arepo/manifests/files.tsv")"
[[ -n "$seed_target" ]] || { echo "[FAIL] cannot resolve the first seed row"; exit 1; }
mkdir -p "$(dirname "$aroot$seed_target")"
printf 'USER EDIT\n' > "$aroot$seed_target"

run_a() { env HOME="$ahome" PATH="$astub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$arepo" \
             AN_TARGET_ROOT="$aroot" AN_TARGET_ALLOW=/ bash "$arepo/steps/07-config.sh"; }

if ! out1="$(run_a 2>&1)"; then
  printf '%s\n' "$out1" | tail -20
  bad "first full sandbox deploy exited non-zero"
fi
# 行数不再写死：清单增行时自动跟随（写死过一次，加脚本目录时全员变红）。
total_rows="$(awk -F'\t' '!/^#/ && NF>1' "$arepo/manifests/files.tsv" | wc -l)"
kept_total="$( { awk -F'\t' '!/^#/ && NF>1' "$arepo/manifests/seed.tsv"; awk -F'\t' '!/^#/ && NF>1' "$arepo/manifests/runtime-regenerated.tsv"; } | wc -l )"
exp1="files: ${total_rows} checked, $((total_rows - 1)) deployed, 0 unchanged, 1 kept (seed/runtime), 0 failed"
grep -qF -- "$exp1" <<<"$out1" \
  || bad "unexpected summary: $(grep 'files:' <<<"$out1" | tail -1) (want: $exp1)"

deploy_warn="$(grep -cE '^\[warn\].*(install failed|post-install verify failed|payload md5 mismatch|payload missing)' <<<"$out1" || true)"
(( deploy_warn == 0 )) || bad "${deploy_warn} deploy warning(s) during the sandbox run"

# P2-02/P2-03：字体与 .desktop 部署后必须真的刷新缓存（stub 记账，不用"代码里写了"当证据）。
grep -q '^fc-cache -f' "$astub/calls.log" || bad "fc-cache was not invoked after deploying fonts"
grep -q '^update-desktop-database ' "$astub/calls.log" || bad "update-desktop-database was not invoked after deploying .desktop files"

# 终端效率工具的两半边：config.fish 自带其管理块（Fish 半边），07 结尾要调 terminal-tools --enable
# 把 Git 半边（6 个全局键）补进 ~/.gitconfig。少了这一步，重装后状态页报 6 条 warn、git diff 不走 delta，
# 而 12 步与部署复核全绿——2026-10-26 真实重装就是这样静默半天初始化。
tt_state="$ahome/.local/state/maintenance/terminal-tools-git-before.tsv"
tt_conf="$ahome/.gitconfig"
[[ -f "$tt_conf" ]] || bad "terminal-tools: stage 07 did not write ~/.gitconfig (git half of the integration missing)"
tt_bad=""
for kv in 'core.pager=delta' 'interactive.diffFilter=delta --color-only' 'delta.navigate=true' \
          'delta.side-by-side=true' 'merge.conflictstyle=zdiff3' 'diff.colorMoved=default'; do
  k="${kv%%=*}"; v="${kv#*=}"
  # 逐键 --get：git config --list 会把变量名转成小写（interactive.difffilter），不能拿来比对。
  got="$(env HOME="$ahome" git config --global --get "$k" 2>/dev/null || true)"
  [[ "$got" == "$v" ]] || tt_bad="${tt_bad}${k}=[${got}] (want [${v}]) "
done
[[ -z "$tt_bad" ]] || bad "terminal-tools: git keys not applied: ${tt_bad}"
[[ -f "$tt_state" ]] || bad "terminal-tools: rollback state file was not created"
[[ "$(head -n 1 "$tt_state" 2>/dev/null)" == "# maintenance-terminal-tools-v1" ]] \
  || bad "terminal-tools: rollback state file has an unexpected header"
tt_state_md5="$(md5sum -- "$tt_state" 2>/dev/null | awk '{print $1}')"
tt_conf_md5="$(md5sum -- "$tt_conf" 2>/dev/null | awk '{print $1}')"

n=0; nbad=0
while IFS=$'\t' read -r rp tp mode md5; do
  if [[ -z "$rp" || "$rp" == "#"* ]]; then continue; fi
  n=$((n + 1))
  t="$aroot$tp"
  if [[ ! -f "$t" ]]; then bad "not deployed: $tp"; nbad=$((nbad + 1)); continue; fi
  if [[ "$tp" != "$seed_target" ]]; then
    # seed 目标是"存在即保持"的用户数据：权限与内容都由用户决定，不参与部署断言。
    am="$(stat -c '%a' -- "$t")"
    [[ "$am" == "$mode" ]] || { bad "mode mismatch (on disk $am, manifest $mode): $tp"; nbad=$((nbad + 1)); }
    amd5="$(md5sum -- "$t" | awk '{print $1}')"
    [[ "$amd5" == "$md5" ]] || { bad "md5 mismatch: $tp"; nbad=$((nbad + 1)); }
  fi
done < "$arepo/manifests/files.tsv"
[[ "$n" == "$total_rows" ]] || bad "iterated $n rows, expected $total_rows"

[[ "$(cat "$aroot$seed_target")" == "USER EDIT" ]] || bad "seed file was overwritten"
grep -q 'kept (seed' <<<"$out1" || bad "kept (seed) message missing"

# runtime（桌面/程序自行改写的文件，如 Noctalia 主题产物、登录背景）：内容被改过后重跑必须保持，
# 不许被打回仓库快照（否则 --redo 07 会静默回退主题与壁纸，并连带丢掉 11 步加的 ACL）。
rt_repo="$(awk -F'\t' '!/^#/ && NF>1 {print $1; exit}' "$arepo/manifests/runtime-regenerated.tsv")"
rt_target="$(awk -F'\t' -v r="$rt_repo" '!/^#/ && $1==r {print $2; exit}' "$arepo/manifests/files.tsv")"
[[ -n "$rt_target" ]] || bad "cannot resolve a runtime target for the keep-assertion"
printf 'RUNTIME EDIT\n' > "$aroot$rt_target"

if ! out2="$(run_a 2>&1)"; then bad "second (idempotent) run exited non-zero"; fi
# 第二次：34 个 seed + 26 个 runtime 目标都已存在 → 60 个 kept，其余 460 个 unchanged（幂等）。
exp2="files: ${total_rows} checked, 0 deployed, $((total_rows - kept_total)) unchanged, ${kept_total} kept (seed/runtime), 0 failed"
grep -qF -- "$exp2" <<<"$out2" \
  || bad "second run is not idempotent: $(grep 'files:' <<<"$out2" | tail -1) (want: $exp2)"
[[ "$(cat "$aroot$rt_target")" == "RUNTIME EDIT" ]] || bad "runtime-regenerated file was overwritten by a re-run"
grep -q 'kept (runtime' <<<"$out2" || bad "kept (runtime) message missing"

# terminal-tools：重跑 07 不得重现刷 git 配置，也不得覆盖首次启用时记下的回退值（否则 --disable 回错值）。
grep -q 'terminal-tools: git integration already applied' <<<"$out2" \
  || bad "second run did not report the terminal-tools git half as already applied"
[[ "$(md5sum -- "$tt_state" 2>/dev/null | awk '{print $1}')" == "$tt_state_md5" ]] \
  || bad "second run rewrote the terminal-tools rollback state (first-enable values must survive)"
[[ "$(md5sum -- "$tt_conf" 2>/dev/null | awk '{print $1}')" == "$tt_conf_md5" ]] \
  || bad "second run rewrote ~/.gitconfig (the git half should be a no-op when already applied)"

# runtime 的例外：/etc/supergfxd.conf 的 hotplug_type=Asus 是安装器保证值，写错了必须被修回来（
# 不能被「运行时文件保持现状」放过，否则 README 里那个「切集显重启又回混合」的坑会复发）。
printf '{"mode": "Hybrid", "hotplug_type": "None"}\n' > "$aroot/etc/supergfxd.conf"
if ! run_a >/dev/null 2>&1; then bad "third run (supergfxd repair) exited non-zero"; fi
grep -q '"hotplug_type": "Asus"' "$aroot/etc/supergfxd.conf" \
  || bad "supergfxd.conf hotplug_type was not repaired back to Asus"

# ---------- D. 软链：realpath 解析到真实文件（写穿、链接保留），白名单外拒绝 ----------
dstore="$sandbox/d-store"; mkdir -p "$dstore"
printf 'SAME\n' > "$dstore/target.conf"
ln -sfn "$dstore/target.conf" "$dstore/link"
resolved="$(AN_TARGET_ALLOW="$sandbox/" bash -c 'source "$1/lib/common.sh"; an_resolve_target "$2"' _ "$ROOT_DIR" "$dstore/link" 2>/dev/null || true)"
[[ "$resolved" == "$dstore/target.conf" ]]     || bad "symlink target was not resolved to its destination (got: ${resolved:-none})"
printf 'PAYLOAD\n' > "$dstore/target.conf"
[[ -L "$dstore/link" ]] || bad "writing to the resolved destination replaced the link itself"
ln -sfn /usr/share/zoneinfo/UTC "$dstore/escape"
if AN_TARGET_ALLOW="$sandbox/" bash -c 'source "$1/lib/common.sh"; an_resolve_target "$2"' _ "$ROOT_DIR" "$dstore/escape" >/dev/null 2>&1; then
    bad "a symlink pointing outside the allowed prefixes was accepted"
fi

# ---------- E. 备份失败 → 不覆盖（fail-closed） ----------
E="$sandbox/e"; erepo="$E/repo"; eroot="$E/root"; ehome="$eroot/home/pang"; estub="$E/stub-bin"; estate="$E/state-ro"
mkdir -p "$ehome" "$estate"; make_repo "$erepo"; make_stubs "$estub" "$eroot" "$erepo"
m="$(md5sum "$ROOT_DIR/payload/home/.bash_profile" | awk '{print $1}')"
printf 'payload/home/.bash_profile\t/home/pang/keep.conf\t644\t%s\n' "$m" > "$erepo/manifests/files.tsv"
printf 'USER DATA\n' > "$eroot/home/pang/keep.conf"
chmod 500 "$estate"
rc=0
oute="$(env HOME="$ehome" PATH="$estub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$erepo" \
        AN_TARGET_ROOT="$eroot" AN_TARGET_ALLOW=/ AN_STATE_DIR="$estate/state" \
        bash "$erepo/steps/07-config.sh" 2>&1)" || rc=$?
chmod 700 "$estate"
[[ "$rc" != 0 ]] || bad "a failed backup must make 07 exit non-zero (fail-closed)"
[[ "$(cat "$eroot/home/pang/keep.conf")" == "USER DATA" ]] || bad "the file was overwritten even though the backup failed"
grep -q 'refusing to overwrite without a backup copy' <<<"$oute" || bad "missing fail-closed message"

# ---------- B. 失败路径：目标目录不可写 ----------
if [[ "$EUID" == 0 ]]; then
  echo "[skip] failure-path case needs a non-root user (root ignores directory permissions)"
else
  B="$sandbox/b"; brepo="$B/repo"; broot="$B/root"; bhome="$broot/home/pang"; bstub="$B/stub-bin"
  mkdir -p "$bhome/blocked"; make_repo "$brepo"; make_stubs "$bstub" "$broot" "$brepo"
  m="$(md5sum "$ROOT_DIR/payload/home/.bash_profile" | awk '{print $1}')"
  printf 'payload/home/.bash_profile\t/home/pang/blocked/f.txt\t644\t%s\n' "$m" > "$brepo/manifests/files.tsv"
  chmod 500 "$bhome/blocked"
  rc=0
  outb="$(env HOME="$bhome" PATH="$bstub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$brepo" \
           AN_TARGET_ROOT="$broot" AN_TARGET_ALLOW=/ bash "$brepo/steps/07-config.sh" 2>&1)" || rc=$?
  chmod 700 "$bhome/blocked"
  [[ "$rc" != 0 ]] || bad "a failing install must make 07 exit non-zero"
  grep -q 'install failed' <<<"$outb" || bad "'install failed' warning missing on the failure path"
  grep -q 'files: 1 checked, 0 deployed, 0 unchanged, 0 kept (seed/runtime), 1 failed' <<<"$outb" \
    || bad "failure summary wrong: $(grep 'files:' <<<"$outb" | tail -1)"
fi

# ---------- C. 目标白名单：相对路径 / 白名单外目标 ----------
C="$sandbox/c"; crepo="$C/repo"; croot="$C/root"; chome="$croot/home/pang"; cstub="$C/stub-bin"
mkdir -p "$chome"; make_repo "$crepo"; make_stubs "$cstub" "$croot" "$crepo"
m="$(md5sum "$ROOT_DIR/payload/home/.bash_profile" | awk '{print $1}')"
{
  printf 'payload/home/.bash_profile\trelative/path\t644\t%s\n' "$m"
  printf 'payload/home/.bash_profile\t/tmp/arch-noctalia-should-not-be-written\t644\t%s\n' "$m"
  # "/opt/../tmp/x" 归一化后就是 /tmp/x：白名单必须按归一化后的路径判断，否则 ".." 能绕过。
  printf 'payload/home/.bash_profile\t/opt/../tmp/arch-noctalia-should-not-be-written\t644\t%s\n' "$m"
} > "$crepo/manifests/files.tsv"
rc=0
outc="$(env HOME="$chome" PATH="$cstub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$crepo" \
         AN_TARGET_ROOT="$croot" bash "$crepo/steps/07-config.sh" 2>&1)" || rc=$?
[[ "$rc" != 0 ]] || bad "unsafe manifest targets must be rejected before deploying"
grep -q 'manifest target(s) rejected' <<<"$outc" || bad "rejection message missing: $(tail -2 <<<"$outc")"
[[ ! -e /tmp/arch-noctalia-should-not-be-written ]] || bad "a target outside the sandbox was written"
[[ -z "$(find "$croot" -type f -print -quit)" ]] || bad "nothing may be deployed when the manifest is rejected"

# ---------- F. machine-local /etc：07 已跑完过（AN_STAGE07_DONE=1）时保留机器本地改动 ----------
# 场景：本机装完后用户按机器实际情况改了 /etc（内核参数、locale、shell…），再跑 --redo 07。
# 期望：machine-local 名单里的文件保持用户内容；其余普通文件照常按清单恢复（开关不扩大化）。
ml_repo="payload/system/etc/environment"
ml_target="$(awk -F'\t' -v r="$ml_repo" '!/^#/ && $1==r {print $2; exit}' "$arepo/manifests/files.tsv")"
grep -qxF "$ml_repo" <(awk -F'\t' '!/^#/ && NF>1 {print $1}' "$arepo/manifests/machine-local.tsv") \
  || bad "machine-local.tsv does not list ${ml_repo} (fixture assumption broken)"
[[ -n "$ml_target" ]] || bad "cannot resolve the machine-local target ${ml_repo}"
ctl_repo="payload/home/.bash_profile"
ctl_target="$(awk -F'\t' -v r="$ctl_repo" '!/^#/ && $1==r {print $2; exit}' "$arepo/manifests/files.tsv")"
ctl_md5="$(awk -F'\t' -v r="$ctl_repo" '!/^#/ && $1==r {print $4; exit}' "$arepo/manifests/files.tsv")"
[[ -n "$ctl_target" && -n "$ctl_md5" ]] || bad "cannot resolve the control target ${ctl_repo}"
printf 'USER EDIT\n' > "$aroot$ml_target"
printf 'LOCAL CONTROL EDIT\n' > "$aroot$ctl_target"
run_done07() { env HOME="$ahome" PATH="$astub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$arepo" \
                   AN_TARGET_ROOT="$aroot" AN_TARGET_ALLOW=/ AN_STAGE07_DONE=1 \
                   bash "$arepo/steps/07-config.sh"; }
if ! outml="$(run_done07 2>&1)"; then
  printf '%s\n' "$outml" | tail -20
  bad "the AN_STAGE07_DONE=1 re-run exited non-zero"
fi
grep -q 'kept (machine-local' <<<"$outml" || bad "kept (machine-local) message missing"
[[ "$(cat "$aroot$ml_target")" == "USER EDIT" ]] || bad "a machine-local file was rolled back to the repo baseline on a re-run"
[[ "$(md5sum -- "$aroot$ctl_target" | awk '{print $1}')" == "$ctl_md5" ]] \
  || bad "a non-machine-local file was not restored from the manifest on the AN_STAGE07_DONE=1 re-run"
grep -qE 'files: [0-9]+ checked, 1 deployed, ' <<<"$outml" \
  || bad "the machine-local switch skipped more than the machine-local rows: $(grep 'files:' <<<"$outml" | tail -1)"
grep -q 'login shell left unchanged (stage 07 already completed' <<<"$outml" \
  || bad "the login shell was not left alone on a completed-stage re-run"

# ---------- G. 目标是目录：不得把 payload 塞进目录（P2-12） ----------
G="$sandbox/g"; grepo="$G/repo"; groot="$G/root"; ghome="$groot/home/pang"; gstub="$G/stub-bin"; gstate="$G/state"
mkdir -p "$ghome"; make_repo "$grepo"; make_stubs "$gstub" "$groot" "$grepo"
m="$(md5sum "$ROOT_DIR/payload/home/.bash_profile" | awk '{print $1}')"
printf 'payload/home/.bash_profile\t/home/pang/dir-target\t644\t%s\n' "$m" > "$grepo/manifests/files.tsv"
mkdir -p "$groot/home/pang/dir-target"
rc=0
outg="$(env HOME="$ghome" PATH="$gstub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$grepo" \
        AN_TARGET_ROOT="$groot" AN_TARGET_ALLOW=/ AN_STATE_DIR="$gstate" \
        bash "$grepo/steps/07-config.sh" 2>&1)" || rc=$?
[[ "$rc" != 0 ]] || bad "a target that exists as a directory must make 07 exit non-zero"
grep -q 'exists as a directory, not a regular file' <<<"$outg" \
  || bad "directory-target warning missing: $(tail -2 <<<"$outg")"
[[ ! -e "$groot/home/pang/dir-target/.bash_profile" ]] || bad "the payload file was copied into the target directory"
[[ -z "$(find "$groot/home/pang/dir-target" -mindepth 1 -print -quit)" ]] || bad "the target directory was modified"
[[ ! -e "$gstate/overwritten" ]] || bad "a directory target went through the backup path"

# ---------- H. 目标存在但读不出（root 属主/000）：给出权限提示，不静默当"不存在" ----------
H="$sandbox/h"; hrepo="$H/repo"; hroot="$H/root"; hhome="$hroot/home/pang"; hstub="$H/stub-bin"; hstate="$H/state"
mkdir -p "$hhome" "$hstate"; make_repo "$hrepo"; make_stubs "$hstub" "$hroot" "$hrepo"
m="$(md5sum "$ROOT_DIR/payload/home/.bash_profile" | awk '{print $1}')"
printf 'payload/home/.bash_profile\t/home/pang/unreadable.conf\t644\t%s\n' "$m" > "$hrepo/manifests/files.tsv"
printf 'OLD\n' > "$hroot/home/pang/unreadable.conf"
chmod 000 "$hroot/home/pang/unreadable.conf"
rc=0
outh="$(env HOME="$hhome" PATH="$hstub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$hrepo" \
        AN_TARGET_ROOT="$hroot" AN_TARGET_ALLOW=/ AN_STATE_DIR="$hstate" \
        bash "$hrepo/steps/07-config.sh" 2>&1)" || rc=$?
[[ "$rc" != 0 ]] || bad "an unreadable target must make 07 exit non-zero"
grep -q 'cannot read .*unreadable.conf' <<<"$outh" \
  || bad "unreadable-target hint missing: $(grep -E 'unreadable|backup failed' <<<"$outh" | tail -2)"
[[ ! -e "$hstate/overwritten" ]] || bad "an unreadable target still went through the backup path"
chmod 644 "$hroot/home/pang/unreadable.conf"
[[ "$(cat "$hroot/home/pang/unreadable.conf")" == "OLD" ]] \
  || bad "an unreadable target was replaced despite having no backup"

# ---------- I. --keep-user-edits：内容被改过的受管文件保留、不备份，并把名单留给 12 ----------
I="$sandbox/i"; irepo="$I/repo"; iroot="$I/root"; ihome="$iroot/home/pang"; istub="$I/stub-bin"; istate="$I/state"
mkdir -p "$ihome" "$istate"; make_repo "$irepo"; make_stubs "$istub" "$iroot" "$irepo"
row="$(awk -F'\t' '$1=="payload/home/.bash_profile" {print; exit}' "$ROOT_DIR/manifests/files.tsv")"
[[ -n "$row" ]] || { echo "[FAIL] cannot resolve the .bash_profile manifest row"; exit 1; }
printf '%s\n' "$row" > "$irepo/manifests/files.tsv"
ikept="$ihome/.bash_profile"
run_i() { # $1=AN_KEEP_USER_EDITS（0/1）
  env HOME="$ihome" PATH="$istub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$irepo" \
      AN_TARGET_ROOT="$iroot" AN_TARGET_ALLOW=/ AN_STATE_DIR="$istate" \
      AN_KEEP_USER_EDITS="$1" bash "$irepo/steps/07-config.sh";
}
if ! run_i 0 >/dev/null 2>&1; then bad "--keep-user-edits fixture: the initial deploy exited non-zero"; fi
printf 'MY EDIT\n' > "$ikept"
if ! out_i2="$(run_i 1 2>&1)"; then bad "a --keep-user-edits run exited non-zero"; fi
grep -q 'kept (user edit): .*\.bash_profile' <<<"$out_i2" || bad "kept (user edit) message missing"
grep -q '1 kept (user edits)' <<<"$out_i2" || bad "kept-user counter missing from the summary: $(grep '^files:' <<<"$out_i2" | tail -1)"
[[ "$(cat "$ikept")" == "MY EDIT" ]] || bad "--keep-user-edits overwrote the edited file"
[[ ! -e "$istate/overwritten" ]] || bad "--keep-user-edits still backed up (and thus touched) the edited file"
grep -q 'payload/home/.bash_profile' "$istate/kept-user-edits.tsv" \
  || bad "the kept list for stage 12 was not written"
# 不开开关时同一份文件必须回到仓库基线，旧名单也要失效（否则 12 会永远放过它）。
if ! run_i 0 >/dev/null 2>&1; then bad "the baseline-restore run exited non-zero"; fi
[[ "$(cat "$ikept")" == "$(cat "$ROOT_DIR/payload/home/.bash_profile")" ]] \
  || bad "a plain re-run did not restore the repo baseline"
[[ ! -s "$istate/kept-user-edits.tsv" ]] || bad "the kept list survived a baseline restore run"

# ---------- J. 登录背景 ACL 重放：07 覆盖 inode 后必须补回 ACL，失败只告警（P1-02） ----------
J="$sandbox/j"; jrepo="$J/repo"; jroot="$J/root"; jhome="$jroot/home/pang"; jstub="$J/stub-bin"; jstate="$J/state"
mkdir -p "$jhome" "$jstate" "$jroot/etc/nwg-hello"; make_repo "$jrepo"; make_stubs "$jstub" "$jroot" "$jrepo"
awk -F'\t' '$1=="payload/home/.bash_profile"' "$ROOT_DIR/manifests/files.tsv" > "$jrepo/manifests/files.tsv"
printf 'PNG\n' > "$jroot/etc/nwg-hello/background.png"
run_j() { env HOME="$jhome" PATH="$jstub:$PATH" AN_RUN=1 AN_MACHINE=physical AN_ROOT_DIR="$jrepo" \
          AN_TARGET_ROOT="$jroot" AN_TARGET_ALLOW=/ AN_STATE_DIR="$jstate" \
          AN_ACL_TARGET="$jroot/etc/nwg-hello/background.png" bash "$jrepo/steps/07-config.sh"; }
if ! out_j="$(run_j 2>&1)"; then bad "the ACL-replay run exited non-zero"; fi
grep -q 'ACL re-applied: u:.*:rw on background.png' <<<"$out_j" \
  || bad "the login-background ACL was not re-applied after the deploy"
grep -q "setfacl -m u:$(id -un):rw" "$jstub/calls.log" || bad "setfacl was not actually invoked"
# 失败路径：11 步还会再补一次，所以这里只许告警、不许让整步失败。
printf '#!/bin/sh\nexit 1\n' > "$jstub/setfacl"; chmod +x "$jstub/setfacl"
if ! out_j2="$(run_j 2>&1)"; then bad "a failed ACL re-apply aborted stage 07 (it must only warn)"; fi
grep -q 'failed to re-apply the ACL' <<<"$out_j2" || bad "the ACL failure warning is missing"

if (( fail > 0 )); then
  echo "test-07-deploy-sandbox: FAIL"
  exit 1
fi
echo "ok: ${total_rows}-row sandbox deploy (modes+md5+seed+idempotent), machine-local /etc kept on a completed-stage re-run, directory targets rejected without touching them, failure path exits non-zero, unsafe targets rejected, --keep-user-edits keeps edited files and records them, login-background ACL is re-applied (failure only warns)"
