# arch-noctalia

把干净的 Arch Linux 一键装成 **niri + Noctalia** 桌面（Wayland）：驱动、字体、配置、脚本、插件一次到位，装完重启就能用。

## 要求

- 刚装好的 Arch：能登录 TTY、能联网（archinstall 装完的状态就够）
- 用户名 `pang`（路径按 `/home/pang` 写死）
- 用普通用户跑，过程中会让你输 sudo 密码

## 安装

```bash
git clone https://github.com/tjz123psh/arch-noctalia.git ~/arch-noctalia
cd ~/arch-noctalia
./install.sh
```

装完 `sudo reboot`。

## 装完之后

- 桌面：niri 平铺窗口管理器 + Noctalia（状态栏 / 侧边栏 / 插件）
- 顶栏日历自带法定节假日与补班日（ICS 订阅 `holiday-cn`，含月份周数、日程卡片）
- 侧边栏工作台 `pang/tide-sidebar`（`Super+Shift+W`）：动态首页仪表盘（时钟 / CPU 16 线程 / 内存 / NVMe / 网络 / Top 任务）、工作台与书签、便签、计算器 / 倒计时 / 秒表、热点、niri 工作区与窗口控制，支持深色黑曜夜金主题
- 登录界面：greetd + nwg-hello，壁纸与桌面同步
- 常用软件：alacritty（平滑光标分支，默认终端）、kitty（备用终端）、fish、nvim、yazi、mpv、fuzzel、fcitx5、Docker、snapper 快照、ASUS 显卡切换
- 自制脚本都在 `~/bin`，配置在 `~/.config`，全部由本仓库部署

## 常用命令

| 命令 | 作用 |
|------|------|
| `./install.sh` | 安装；中断了再跑会接着装 |
| `./install.sh --preview` | 只看计划，不动系统（标出已完成与将跳过的阶段） |
| `./install.sh --redo 07` | 从第 7 步起重跑：除 seed / runtime / machine-local 外恢复仓库基线，旧内容先备份 |
| `./install.sh --redo 07 --keep-user-edits` | 同上，但你改过的文件保持原样（不覆盖、不备份）；第 12 步对这批文件只核存在性 |
| `./install.sh --no-aur` | 先跳过 AUR 包，进桌面后再补 |

## 结构

`install.sh` 入口 · `steps/` 12 个步骤 · `manifests/` 清单（要装什么） · `payload/` 实际文件 · `lib/` 公共函数 · `tests/` 回归测试。

## 更多

设计取舍、每条配置为什么这么写、已知限制：见 [docs/DETAILS.md](docs/DETAILS.md)。
