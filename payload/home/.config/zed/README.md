# Zed 配置

`~/.config/zed`，git 管理。Zed 1.26.2，来自 pacman 包 `zedg`（第三方汉化重打包，二进制 `/usr/bin/zedg`，`/usr/bin/zed` 是它的软链），升级走 `pacman -Syu`，所以 `auto_update` 关掉了。

## 文件

| 文件                           | 作用                                                           |
| ---                            | ---                                                            |
| `settings.json`                | 主配置（JSONC，带注释与尾逗号）                                |
| `keymap.json`                  | 自定义键位：插入模式 `jk` 回 Normal、`ctrl-shift-e` 开关左侧栏 |
| `themes/frosted-noctalia.json` | 自定义主题 `Frosted Noctalia`（透明毛玻璃）                    |
| `check.sh`                     | 配置自检，见下                                                 |
| `hooks/pre-commit`             | 提交前自动跑 `check.sh`（靠 `core.hooksPath` 生效）            |

## 运行前提

- **合成器**：niri + Noctalia。主题大量使用带 alpha 的背景（`background #13131885`，`editor.background #00000000`），毛玻璃效果由合成器提供，缺模糊会退化成纯透明。
- **字体**：`Maple Mono NF CN`（UI / 缓冲区 / 终端）。
- **扩展**：`vscode-icons`（图标主题）、`java`、`xml`、`html`、`material-icon-theme`。

## 关键不变量

1. **主题可读性依赖壁纸亮度。** 编辑器背景全透明，正文实际衬在壁纸模糊上。实测注释色 `#787c99`：深色壁纸 4.84:1、中灰 `#808080` 壁纸 2.27:1、近白壁纸 1.10:1。换浅色壁纸前先想清楚这一点；要给编辑器加背衬就得放弃透明度（曾试过 `#0e0e12fa`，毛玻璃消失，已回滚）。
2. **JDK 路径写死。** `java_home` 用 java-25（JDT LS 启动要求 ≥25），`runtimes` 默认 java-21 做项目分析，另有 java-8。JDK 大版本升级后要同步 `settings.json` 里这几处。
3. **clangd 钉在** `~/.local/share/zed/languages/clangd/clangd_23.1.0/bin/clangd`（配 `lsp.clangd.binary.path` 以短路启动时的 GitHub 版本查询，本机出口会 403）。装了 pacman 的 `clang` 后可删掉该段。**不要**设 `ignore_system_version: true` —— 它禁用 PATH 查找，反而强制联网下载。
4. **lemminx 在** `~/.local/bin/lemminx`（vscode-xml 0.29.3 的 GraalVM 原生二进制，扩展自带的下载通道在本机取不到，所以手装并用 `lsp.lemminx.binary.path` 指过去）。
5. **内联编辑预测保持默认开启。** 它会请求 `cloud.zed.dev`，网络不通时日志里会有 `predict_edits` 失败记录，不影响使用。曾经把它关掉（`provider: none`）用于降噪，结果把功能和状态栏指示一起关了，已恢复：噪声可以忍，功能不能少。

## 自检

```sh
./check.sh
```

校验：三个 JSON 可解析、`settings.json` 里所有绝对路径（JDK / clangd / lemminx）存在且可执行、主题名在 `themes/` 声明、字体已安装、图标主题在已装扩展中提供。

入库后的 hook 需要一次性启用（`.git/hooks` 不入库）：

```sh
git config core.hooksPath hooks
```

## 已知问题（无配置可修）

- 日志里两条 `language not found`：`git_panel.rs:5638`（`"Git Commit"`）和 `keymap_editor.rs:3617`（`"Zed Keybind Context"`）。上游 1.26.2 注册了这两个语言，本机这套汉化包查不到（硬编码英文名精确匹配失败）。keymap 那条有 tree-sitter-rust 兜底，只是噪音；git 那条会让提交信息缓冲不按 Git Commit 语言打开。要么忽略，要么换官方包。
- `auto_update: false` 是因为该包的更新源指向一个没有 release 的 fork 仓库，每次启动和每小时轮询都 404。

## 改动流程

改 `settings.json` / 主题 / 键位后保存即生效（个别项需重启 `zedg`），然后：

```sh
./check.sh && git add -A && git commit -m "fix(zed): ..."
```
