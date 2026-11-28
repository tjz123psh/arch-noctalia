#!/usr/bin/env bash
# Zed 配置自检：确认真实环境里引用的路径/字体/主题仍然存在。
# 静态配置无法动态探测，所以把"会不会悄悄失效"变成一条可跑的检查。
#
# 故意不设 -e：任一检查失败也要跑完并打印全部结论，否则一次只能修一个问题；
# 退出码统一在结尾由 fail_count 决定，hooks/pre-commit 用 exec 直接继承它。
set -uo pipefail
# 后面一律用相对路径读配置，所以先切到脚本所在目录，
# 否则从仓库根（pre-commit 的调用位置）执行会找不到 settings.json。
cd "$(dirname "$0")" || exit 1

fail_count=0

# 单行结论。失败只置标志，不中断本段后续条目。
ok() { printf '  ok    %s\n' "$1"; }
bad() { printf '  FAIL  %s\n' "$1"; fail_count=1; }

# settings.json / keymap.json 是带注释与尾逗号的 JSONC，主题文件是纯 JSON。
# 三段检查读的是同一份文件，解析逻辑只写一次：若各带一份去注释逻辑，
# 改一处漏一处就会让同一份文件在不同段里得出互相矛盾的结论。
#   check <file>           只校验能否解析
#   get   <file> <key...>  按嵌套键取值，用来读主题/字体/图标名
#   paths <file>           列出写死的绝对路径
jsonc() {
  python3 -c '
import json, re, sys


def walk_absolute_paths(node, found):
    # 按值而非固定键路径收集：path / java_home 散落在各语言服务器的嵌套配置里，
    # 位置随 Zed 版本变动，跟着值走才不会漏掉新加的。
    if isinstance(node, dict):
        for key, value in node.items():
            if key in ("path", "java_home") and isinstance(value, str) and value.startswith("/"):
                found.append(value)
            walk_absolute_paths(value, found)
    elif isinstance(node, list):
        for item in node:
            walk_absolute_paths(item, found)


mode, path = sys.argv[1], sys.argv[2]
src = open(path, encoding="utf-8").read()
# JSONC 的两处语法糖：整行注释，以及对象/数组末尾多余的那个逗号。
src = re.sub(r"^\s*//.*$", "", src, flags=re.M)
src = re.sub(r",(\s*[}\]])", r"\1", src)
config = json.loads(src)

if mode == "check":
    # 解析成功即通过；失败时 json.loads 的异常让退出码非零，由调用方报告。
    pass
elif mode == "get":
    node = config
    for key in sys.argv[3:]:
        node = node[key]
    print(node)
elif mode == "paths":
    found = []
    walk_absolute_paths(config, found)
    # 去重再排序：同一个 JDK 常被多处引用，重复列出只是噪音。
    print("\n".join(sorted(set(found))))
' "$@"
}

echo "== JSON 可解析 =="
for json_file in settings.json keymap.json themes/frosted-noctalia.json; do
  if jsonc check "$json_file"; then ok "$json_file"; else bad "$json_file 解析失败"; fi
done

echo "== settings.json 引用的绝对路径 =="
# jdtls 的 java_home / runtimes、clangd 与 lemminx 的 binary.path 都是写死的绝对路径，
# 升级 JDK、Zed 清理旧版语言服务器、重装 lemminx 都会让它们悄悄失效。
absolute_paths="$(jsonc paths settings.json)"
while IFS= read -r ref_path; do
  # settings.json 没引用任何绝对路径时，这里只会收到一行空串。
  [ -z "$ref_path" ] && continue
  # 目录（如 java_home）只要存在；文件（clangd/lemminx）还要可执行；
  # 存在但不可执行多是权限位丢了，和"不存在"分开报，好判断该重装还是该 chmod。
  if [ -d "$ref_path" ]; then
    ok "$ref_path"
  elif [ -x "$ref_path" ]; then
    ok "$ref_path"
  elif [ -e "$ref_path" ]; then
    bad "$ref_path 存在但不可执行"
  else
    bad "$ref_path 不存在"
  fi
done <<< "$absolute_paths"

echo "== 主题 / 字体 / 图标主题 =="
theme_name="$(jsonc get settings.json theme dark)"
if grep -qF "\"name\": \"$theme_name\"" themes/*.json; then
  ok "主题 $theme_name"
else
  bad "主题 $theme_name 未在 themes/ 声明"
fi

# 用 bash 字符串匹配而非 grep -q：pipefail 下 grep 提前退出会让 fc-list 吃 SIGPIPE(141)
font_name="$(jsonc get settings.json buffer_font_family)"
font_families="$(fc-list : family)"
if [[ $font_families == *"$font_name"* ]]; then
  ok "字体 $font_name"
else
  bad "字体 $font_name 未安装"
fi

icon_name="$(jsonc get settings.json icon_theme)"
if grep -rqF "$icon_name" "$HOME/.local/share/zed/extensions/installed/"*/icon_themes/*.json 2>/dev/null; then
  ok "图标主题 $icon_name"
else
  bad "图标主题 $icon_name 未在已装扩展中提供"
fi

echo
[ "$fail_count" -eq 0 ] && echo "全部通过" || echo "存在失败项"
# 0/1 是与 pre-commit 的契约：非零即拦住提交。
exit "$fail_count"
