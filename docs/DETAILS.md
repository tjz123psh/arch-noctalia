# arch-noctalia 细节说明

安装方法见仓库根目录的 [README](../README.md)。这份文档记的是**设计取舍、逐条配置说明与已知限制**——
改东西之前建议先在这里搜一下，很多“看起来可以简化”的地方是踩过坑之后才写成这样的。

## 要点

- 目标机用户名 `pang`（路径按 `/home/pang` 写死）；只从 git/curl 拉取，无离线包。
- 共 12 步：源 → 系统更新 → 软件 → 驱动 → AUR → 桌面 → 配置 → 脚本 → Noctalia → 服务 → 登录界面 → 自检。
- 01 步自动配好 archlinuxcn 与官方镜像表（先备份，再按实测速度重排）；07 步另建标准用户目录、zh_CN locale、fish 登录 shell、主题化 GRUB。
- 中断可续：再跑一次 `./install.sh` 接着装；`--redo NN` 从第 NN 步起强制重跑（修复用）。结尾状态按 `steps.done` 算：没装齐时退出码是 **1**（只有 05 AUR 例外—— 它本来就是可后补的，`--no-aur` 下算成功），否则自动化会误以为装完了。**`--redo 07` 的语义是“把受管文件对回仓库版本”**：除了 seed / runtime / machine-local 三张名单，其余文件都会被覆盖（旧内容先备份到 `<状态目录>/overwritten/<时间戳>/`）。所以它适合“配置被我改坏了，恢复基线”，不适合“只更新一个插件”。想拉新版本又不想丢自己改过的文件，加 `--keep-user-edits`：内容与清单不同的受管文件保持原样（不覆盖、也不需要备份），保留名单写到 `<状态目录>/kept-user-edits.tsv`，第 12 步对名单内文件只核存在性；不开这个开关时名单自动清空（普通重跑就是“恢复基线”）。machine-local（`manifests/machine-local.tsv`）收录 6 个机器本地 `/etc` 文件：首次安装照常部署，07 在本机跑完过一次之后再重跑就保持现状（不会把 GRUB 内核参数、locale、keymap、登录 shell 打回仓库版本）；仓库基线如果更新了这些文件，需要手工对照 `payload/` 合并。
- 数据安全：便签与 `Templates/` 只在缺失时初始化，你写的内容不会被覆盖；桌面/程序会自己改写的文件（Noctalia 主题产物、登录背景、`supergfxd.conf` 的 `mode`，见 `manifests/runtime-regenerated.tsv`）同样只在缺失时初始化，重跑不会把调好的主题和壁纸打回快照；其余文件更新前旧内容备份到 `<状态目录>/overwritten/<时间戳>/`（08 步替换 `~/bin` 下已存在的文件或软链时同样先备份；同一秒内跑两次会落到 `-2/-3…` 不同的备份目录）。目标已存在但不是常规文件（目录/设备/FIFO）时，07 不再把 payload 塞进去，而是明确报 `exists as a …` 并计为失败——先把目录移走再重跑。备份目录里有一份 `MANIFEST.tsv`（时间 / 原路径 / 原权限与属主 / 备份文件位置），还原就是把它拷回原位、再 `chown`/`chmod` 成记录值；内容相同、只差权限位的也算一次改动，同样先备份。**备份拿不到就不覆盖**：备份失败的文件会记为失败并跳过（宁可这次不更新，也不做没有副本的覆盖）。**权限只会往严的方向走**：清单里的 mode 是最松的允许值，你把受管文件收得更紧（比如 `chmod 600`）会在重跑时保留、12 步也不算漂移；反过来权限被放宽（比如 666）会在重跑时收紧回清单值，并且先备份。受管目标是软链时，`realpath` 先解析到真实文件——链接本身原样保留，内容与备份都落在真实文件上；链接指到白名单目录之外会报“symlink to …”并计为失败，不会惄惄写到别处。
- 状态目录：续装记录与覆盖备份放在 `~/.local/state/arch-noctalia/`（不再落在 clone 里，删掉/重克隆仓库不会丢备份）。
- btrfs 机器：snapper 时间线快照**每周一次**（`/etc/systemd/system/snapper-timeline.timer.d/override.conf` 覆盖上游 hourly，随 07 部署；保留策略仍由 snapper 自身配置决定）。
- 快照策略：**root 与 home 走同一条逻辑**——只有维护脚本成套打快照（`quicksave`，以及 `sysup` 升级前的 `quicksave-sysup`；两个配置同一批次）＋ snapper 自身的每周 timeline。`/etc/snap-pac.ini` 随 07 部署，把 `[root] snapshot` 显式设为 `False`，关掉 snap-pac 的「每次 pacman 事务自动快照」（它的默认只对 root 生效，会让 root 比 home 多出一堆零碎快照）。注意：维护脚本的深度清理（`clean all`）只保留 `before*` 节点与最近一套成套批次，timeline 快照也会被它删掉。
- Wi-Fi 热点：Noctalia 没有热点 UI，用 `~/bin/rice-hotspot` 兜底（命令行开关、改名/改密码/换频段）。装了 Docker 的机器上 Docker 的 `FORWARD` 策略是 drop、会挡掉热点客户端（连上没网），脚本会通过 root 助手 `/usr/local/bin/rice-hotspot-net` 往 `DOCKER-USER` 链放行——助手与 `/etc/sudoers.d/rice-hotspot`（只放行这一个脚本）随 07 部署，部署前用 `visudo -cf` 预检。另有一个 `rice-hotspot-net-sync.service`（10 步启用、挂在 `docker.service` 上）：Docker 每次启动都会清掉 `DOCKER-USER`，该单元会自动把放行补回来（热点没在跑时什么都不做）。
  5GHz 热点还要管制域：包 `wireless-regdb`（提供 `/lib/firmware/regulatory.db`）＋ `/etc/modprobe.d/cfg80211-regdom.conf`（`ieee80211_regdom=CN`，随 07 部署）。缺了它内核停在 world 域，5GHz 信道禁止主动发射，AP 模式只能回落 2.4GHz 或随机失败；改过之后要重载无线模块栈（或重启）才生效。
- 终端与编辑器：默认终端是 **Alacritty（平滑光标分支）**，`aur.tsv` 里以 `alacritty-smooth-cursor-git` 安装（provides/conflicts 官方 alacritty，机器上已装官方包时需先手动替换）；配置在 `~/.config/alacritty/alacritty.toml`（seed 名单，存在即保留），主题由 Noctalia 的 alacritty 模板生成。kitty 保留安装、纯备用（`Super+Enter`/`Super+/`/yazi/btop/维护菜单等全部已切到 alacritty）。kitty 配色仍由 Noctalia 模板生成（`themes/noctalia.conf`，列 `runtime-regenerated.tsv`），字体 Maple Mono NF CN，透明/毛玻璃交给 niri；`conf.d/environment.kdl` 给**整个会话**设 `EDITOR`/`VISUAL`/`SUDO_EDITOR`/`SYSTEMD_EDITOR=nvim`（这台机器只装 nvim、没有 vi/vim/nano，不设的话 `git commit` 不带 `-m`、`systemctl edit`、`sudoedit` 这类命令会失败）。热点改由侧边栏插件 `pang/tide-sidebar` 提供 UI，`~/bin/rice-hotspot` 命令保留、fish 的 `completions/rice-hotspot.fish` 补全已于 2026-10-17 删除；代理环境变量片段 `conf.d/proxy.fish` 已纳入安装器（只在 7890 有监听时才设代理，否则静默跳过）。
- 终端效率工具 `~/scripts/maintenance/terminal-tools`（bat / zoxide / git-delta）是**两半边**：Fish 半边（zoxide 初始化、增强 `cat`）写在 `config.fish` 的 `# >>> maintenance terminal-tools >>>` 管理块里，随 07 部署就生效；Git 半边（`core.pager=delta`、`interactive.diffFilter`、`delta.navigate`、`delta.side-by-side`、`merge.conflictstyle=zdiff3`、`diff.colorMoved` 这 6 个全局键）**只有 `--enable` 才会写进 `~/.gitconfig`**，安装器不部署那个文件。所以 07 结尾会在部署完成后判定一次：6 个键已全部到位就跳过，否则调 `terminal-tools --enable` 补齐（失败即 die、不静默放过——12 步本来就把「管理块在、6 个键一个没设」判失败，只 warn 会变成「12 红、`--redo 12` 又修不了」的死局）。漏了这一步的话，重装后 `terminal-tools --status` 会报 6 条「尚未由本工具配置」、`git diff`/`log -p` 也不走 delta，而 12 步与部署复核全绿——2026-10-26 重装后就是这样静默半天初始化的，12 步现在也会在「Fish 半边在、6 个键一个都没设」时报错。回退仍走 `terminal-tools --disable`（它会恢复首次启用前记录的旧值，状态在 `~/.local/state/maintenance/terminal-tools-git-before.tsv`；重跑 07 不会覆盖这份记录）。键表在 `07-config.sh` 的 `tt_keys`/`tt_values` 与工具本体的 `GIT_KEYS`/`GIT_VALUES` 各有一份，`tests/test-manifest-schema.sh` 锁死两处必须一字不差。
  工具原先有个坑：`rewrite_fish_config` 删管理块时不删块前那行空行、heredoc 又补一行，于是**每跑一次 `--enable` 就多积一行空行**，写出的 `config.fish` 逐渐偏离 `files.tsv` 的 md5（12 步必红）。已改成「空行先暂存、只在其后仍有内容时才吐出」，现在 `--enable` 对仓库里的 `config.fish` 是**不动点**（`tests/test-07-deploy-sandbox.sh` 锁住）。
- Noctalia 的 shell 字体固定为 `Noto Sans CJK SC`（`[shell] font_family`，随 settings 种子副本部署；提供字体的 `noto-fonts-cjk` 本来就在 `packages.tsv`）：宿主 `ui.input` 的**鼠标拖选**在"中文＋英文/符号混排"时会因字体回退在 run 边界卡住（命中测试按 Pango per-run 度量做视觉行分组；上游未修，属宿主限制），把 shell 字体设成同时覆盖中英文的字体即可绕开（键盘选区不受影响）。**以后换字体要保持"拉丁 + 中文同一字体"**，否则该缺陷复发。
- 文件管理器 yazi：包在 `packages.tsv` 里，桌面项在启动器可见（`Exec=kitty --class yazi -e yazi %f`，同时是「打开文件夹」的候选，nautilus 仍是默认）。
  配色与语法高亮交给 Noctalia 的「Yazi」社区模板（`settings.toml` 的 `community_ids` 已含 `yazi`），产物是 `~/.config/yazi/{theme.toml,flavors/noctalia.yazi/*}`，换壁纸自动重渲染——这三个文件列在 `runtime-regenerated.tsv`，自检只核对存在。
  整屏外框：`init.lua` 里一句 `require("full-border"):setup()`，让整个界面套一圈圆角方框、栏位分隔线接到方框上下沿。插件本体随安装器部署在 `plugins/full-border.yazi/`（上游 yazi-rs/plugins 的 MIT 版本，`main.lua` 头标 `@since 26.8.15`，许可证一并纳管），**不走 `ya pkg` 联网安装**；升级 yazi 后这里若报错，从上游拉最新 `main.lua` 覆盖即可。想换成方角外框，把那行改成 `require("full-border"):setup { type = ui.Border.PLAIN }`。
  键位说明整份汉化在 `keymap.toml`（由 yazi v26.9.1 默认键位翻译而来，按键与行为完全一致；升级 yazi 后需要重新生成）；`yazi.toml` 只放行为设置（文本→nvim、视频音频→mpv；写死程序名，因为从启动器拉起时环境里没有 fish 的 `$EDITOR`）。
  `z`（fzf 跳文件）/ `Z`（zoxide 跳目录）**不用额外装插件**——它们是 yazi 26.x 内置的，`plugins/` 里看不到。按下后状态栏出现的 `1 left` 是任务计数（首次要在当前目录跑一遍 `fd`，家目录文件多时几秒），扫完才弹出选择器；`Esc` 取消即可，不是卡死。
  fish 里加了 `y` 包装：在 yazi 里逛完按 `q` 退出，终端自动 `cd` 到那个目录（`Q` 退出则不换目录）。
   压缩包：`Shift+O` 菜单三条 —— 解压到当前目录 / 同名文件夹 / 指定位置（弹出 fuzzel 选择器，预填当前目录；`yazi.toml` 的 `[open] prepend_rules` 让认不出类型的 `.zip` 也能解压）。
- mpv 增强：`aur.tsv` 装了 `mpv-uosc`（现代 UI）、`mpv-thumbfast-git`（进度条悬停缩略图）、`anime4k-git`（画质 shader）。`mpv.conf` 里 `script=` 显式加载 uosc（本体在 `/usr/share/mpv/scripts`，而 mpv 只自动扫 `~/.config/mpv/scripts` 与 `/etc/mpv/scripts`），并设 `osd-fonts-dir`/`sub-fonts-dir` 指向 `/usr/share/mpv/fonts`——**缺这两行 uosc 的图标字体会找不到、控件条会挤成一团**（实测踩过）。uosc 主题在 `script-opts/uosc.conf`（Noctalia 配色 + 圆角 + 半透明 + 顶栏常显 + 菜单打字搜索），列 `seed.tsv`：装完你在机器上改的不会被重跑覆盖。
  界面：右键 = uosc 菜单，`?` = 键位速查；`Ctrl+o` 打开文件/URL、`Ctrl+l` 加载字幕、`Ctrl+j/a/v` 字幕/音轨/视频轨、`Ctrl+p` 播放列表、`Ctrl+i` 章节、`Ctrl+q` 清晰度、`Ctrl+d` 输出设备、`Ctrl+t` 隐藏界面。Anime4K：`Ctrl+1/2/3` = 模式 A/B/C（1080p/720p/480p 动画），`Ctrl+0` 关闭——**默认关**，开了明显吃 GPU。
  B 站弹幕：`scripts/bdanmaku.lua`（第三方 MIT，许可证一并纳管 `bdanmaku.LICENSE.txt`）+ `~/bin/biliass` 包装脚本（弹幕 XML → ASS）；真正的 biliass 在 `~/.local/share/mpv-danmaku/venv`（首用自动创建，机器本地不入仓）。播放 B 站链接时弹幕自动出现，`v` 即弹幕开关。
  在线字幕：`scripts/assrt.lua` 从 assrt.net 搜字幕（按 `a` 触发）——上游没有许可证文件，为免版权问题**不入公开仓库**（见 `excluded.tsv`）；需要在 `script-opts/assrt.conf` 填自己的 API token（assrt.net 注册后免费获取）。
- 显卡模式（supergfxd）：`/etc/supergfxd.conf` 设 `hotplug_type: "Asus"`（上游 / Arch Wiki 建议值）。ASUS 的 `dgpu_disable` 机制下，若该值为 `None`，supergfxd 开机会把「集显」判成状态错乱、强行把 dgpu_disable 写回 0 并回到 Hybrid —— 表现就是「切集显 → 重启 → 又变混合」。该文件列 `files.tsv` + `runtime-regenerated.tsv`（`mode` 字段由 supergfxd 自写，只核存在性）。`hotplug_type` 被 supergfxd 改掉时会重新部署这个文件，但**部署后会把你自己选的 `mode`（iGPU/Hybrid）回填**——否则重跑 07 等于把你切的集显又打回混合。
- AI agent 技能共享库：`~/.agents/skills/`（Agent Skills 规范的用户级位置，**DSH 与 pi 都原生读取**）；共用技能放这里、工具专属的留在 `~/.dsh/skills` 与 `~/.pi/agent/skills`；库本体是独立 git 仓库（见 `excluded.tsv` 记账）。共用脚本（`context.mjs` / `palette.mjs` / `pseudoloc.py`）在 `~/.agents/skills/_shared/scripts/`。当前分布：共用 18 个、DSH 专属 2 个（`~/.dsh/skills`）、pi 专属 1 个（`~/.pi/agent/skills/batch`）。
- 登录界面会话配置放**安装器自有路径** `/etc/nwg-hello/noctalia-greeter.kdl`，由 `/etc/greetd/config.toml`（包的 backup 文件，pacman 只给 `.pacnew`）指过去。**不要写回包自带的 `/etc/nwg-hello/niri.kdl`**：它不在 nwg-hello 的备份列表里，0.5.0→0.5.1（2026-10-30）升级把它整份覆盖，144Hz 钉死与背景色当场丢失且没有 `.pacnew` 可循；`tests/test-greeter-wiring.sh` 锁住这条接线。升级 nwg-hello 后若上游改了登录会话基线（新增 spawn / 环境变量），要把差异手工抄进那份自有配置。
- 内屏刷新率：niri 的 `~/.config/niri/conf.d/outputs.kdl` 与登录界面的 `/etc/nwg-hello/noctalia-greeter.kdl` 都**显式钉 `1920x1080@144.063`**，并**给核显（eDP-1）与 MUX 独显（eDP-2）两个接口名各写一段** —— MUX 切到独显后面板接口名会变，而 `mode` 只写「1920x1080」不带刷新率时 niri 用驱动的 preferred 模式（NVIDIA 那边 preferred 只有 60.061Hz，AMD 那边恰是 144Hz，所以以前没暴露）。
- 环境适配：ESP 等 vfat 挂载不做权限位校验、系统文件读取自动走 root；**不改你的挂载设置**。
- 外观：毛玻璃等 GTK 样式以样式类限定作用域（`gtk.css` 追加段，只影响指定程序）；程序的"系统默认值"以 GSettings vendor override 随 07 部署（`/usr/share/glib-2.0/schemas/*.gschema.override`），07 末尾统一 `glib-compile-schemas` 生效——你在程序里改过的值（dconf）优先，不会被覆盖。
- 未纳管项有账可查：`manifests/excluded.tsv` 记录**手动安装项**（需自行安装，安装器带上会出问题，如 AUR 交互构建、按机器定制、需登录/许可）、安全排除项与各类缓存/生成目录的解释；实际纳管的内容见 `files.tsv` / `packages.tsv` / `aur.tsv`。
- 自检：第 12 步查文件 / 软件包 / `~/bin` 软链 / 服务启用状态（含 snapper timeline 的生效日历=每周）；手动跑 `tools/selfcheck.sh`、`tests/run-all.sh`。
- 自检容差：桌面/程序会自行改写的文件（Noctalia 主题产物、WPS 配置、登录背景…）列在 `manifests/runtime-regenerated.tsv`（只核对存在性，且 07 重跑时也不会覆盖它们）；但“免内容”不免类型——runtime 目标被换成目录/断链会报 `not a regular file (runtime-managed)`。`/etc/supergfxd.conf` 的 `hotplug_type=Asus` 是安装器保证值（不是机器派生），12 步单独抽查并计失败，你可能编辑的状态文件列在 `manifests/seed.tsv`（存在即保持）——所以机器用过一段时间后 `--redo 12` 也不会误报“安装失败”。真机对账 `tests/test-machine-reconcile.sh` 用同一份名单豁免内容比对，`AN_RECONCILE_STRICT=1` 可当门禁（只在装了本套桌面的目标机上跑，非目标机 `run-all` 会跳过）；清单的形状/白名单/取值由 `tools/selfcheck.sh` 与 `tests/test-manifest-schema.sh` 双重把关。
- 登录界面背景：`payload/system/etc/nwg-hello/background.png` 的初始快照**就是种子默认壁纸**（`Pictures/wallpapers/斑斓.png`，两者字节完全相同），所以装完第一次开机，登录界面和桌面壁纸是一致的；之后每次换壁纸由 `~/bin/rice-login-bg`（Noctalia 的 `wallpaper_changed` hook）按**原字节**跟随改写，不做缩放/重编码，写入走第 11 步加的 `u:pang:rw` ACL，所以这条路径的内容不需要安装器再管（`runtime-regenerated.tsv` 只核存在性）。

- 日历与法定节假日：Noctalia 的日历服务本身**不带**节假日，它只渲染 `[calendar]` 下各账户同步来的日程（`caldav` / `google` / `ics` / `vdir`）。所以这里按官方推荐的 ICS 订阅方式接入 `holiday-cn`（每天抓国务院公告汇总成一份 ICS，覆盖 2022 起的全部年份），走 jsDelivr 镜像（`raw.githubusercontent` 在本机上偶发 `http status 0`）。配置写在 payload 的 `settings.toml` 末尾：`[calendar] enabled = true` + `[calendar.account.cn_holidays]`（`type = "ics"`）+ `[control_center.calendar]` 的 `show_events_card` / `show_events_location` / `show_week_numbers`。`refresh_minutes` 写 240（运行时有上限，写更大也会被夹到 240）——节假日一年才变几次，不必按默认 15 分钟去抓。注意 `settings.toml` 在 `seed.tsv` 里（存在即保持），所以**新装机自动带上，已装机需要手动加一次**（本机已加）；`show_events` 不是合法键，`noctalia config validate` 会报 unknown setting，验证键名以它为准。

- Noctalia 插件源码：`payload/home/noctalia-plugins/`（`magnifier` 放大镜 + `tide-sidebar` 侧边栏工作台），07 步部署到 `~/noctalia-plugins`，宿主以 path 源 `pang-dev` **直接读这个目录**；改插件就在本仓里改，提交推送后跑 `./install.sh --redo 07` 部署（插件源码不在 seed/runtime/machine-local 名单里，会照常重放；其它受管文件也会一并回到基线，旧内容先备份。只想更新文件、不想回退自己改过的地方就加 `--keep-user-edits`），然后在 Noctalia 里重新载入插件。注意 Noctalia 的插件系统仍会把插件装到 `~/.local/state/noctalia/plugins/`（那份是运行副本，含便签等用户数据，见 `excluded.tsv`），源码与运行副本是两回事。`.backups/`、`magnifier/tools/cursor-track/build/` 属本地产物，不入仓。

- 侧边栏配色跟随壁纸：`native/palette.js` 解析 Noctalia 生成的 `~/.config/gtk-4.0/noctalia.css`（`@define-color`），推导三级表面/两档文字/强调色与透明变体，`style.css` 只用 `@t_*` token，不再有写死颜色（`dark-theme` 手动开关已随之删除）。换壁纸时 `Gio.FileMonitor` 热重载；文件缺失时回退内置调色板。想改侧栏观感要改的是 token 推导（`palette.js`），不是样式表里的字面色值。

- 侧边栏（`tide-sidebar`）的安装器契约：第 03 步装 `gjs`（原生前端运行时）+ `gtk4-layer-shell`（`LD_PRELOAD` 的 `libgtk4-layer-shell.so`，缺它面板起不来），**两者都必须显式列在 `manifests/packages.tsv`**——`gjs` 虽然会被 `sushi` 传递带入，但别赌这条链；第 09 步预检插件源文件与这两个运行时，缺任何一件直接中止而不留半套。首页「工作台与书签」的工程/网址列表由 `~/.config/noctalia/workspaces.json` 驱动（`seed.tsv`：存在即保持，重装不覆盖），模板随 07 部署，侧栏卡片右上角铅笔图标可直编；插件自身也会在缺失时用内置模板补建，两处内容一致。

- GRUB 菜单：`/etc/default/grub` 随 07 部署，其中 `GRUB_DISABLE_BOOTNEXT=true` 关掉 grub 2.16 自带 `31_efi_bootnext` 生成的同名「UEFI OS」条目（不关就会在开机菜单里多出一串重复项）。该变量由 grub 包自己的脚本读取，机型无关；没有这个脚本的系统上它只是一行不起作用的设置。

## 已知限制与取舍

这套东西是**为一台机器写死**的（用户名 `pang`、路径 `/home/pang`、内屏 144Hz 的 eDP-1/eDP-2 双接口名、ASUS 的 `dgpu_disable` 开关），换机器要改 `lib/` 和清单里的机器相关项。下面几条是“知道、但没做或做不到”的，免得以后再翻一遍：

- **没有 CI**：仓库没有 `.github/`，全部验证靠手动跑 —— `tests/run-all.sh`（23 个回归 + 插件套件，多数在 mktemp 沙箱里跑；机器对账在没有 niri 的机器上自动跳过）、`tools/selfcheck.sh`（语法/映射/清单约束/密钥）、`tests/test-machine-reconcile.sh`（本机对账，`AN_RECONCILE_STRICT=1` 可当门禁）。
- **只在一台物理机 + 一台 VMware 虚拟机上验收**：物理结论来自原机（ASUS TUF A15 + btrfs）；`--machine vm` 分支于 2026-10-26 在 VMware 里完整跑通 12 步、第 12 步自检全绿。仍未在第二台**物理机**上重装过。
- **VM 上验证不到的东西**：蓝牙、Wi-Fi 热点（虚拟机没有对应硬件）、supergfxd 切卡、内屏 144Hz 固定、NVIDIA 驱动——这些只在物理机上才有意义。
- **Zellij 窗格为什么是黑底**：日常用的是 `zellij terminal`（0.46 的自带终端窗口），它的背景由 Zellij 自己绘制，`terminal.opacity` 默认 **1.0（完全不透明）**；再叠加 0.46 自带 `default` 主题的近黑背景 `#0b0b0b`，窗格就是一块死黑。现在两处一起改：`terminal { opacity 0.78 }` 让窗口半透明（背后交给 Niri 的全局窗口规则做毛玻璃），自定义 `noctalia` 主题把窗格背景设成与终端一致的 `#1a1111`。这个自带终端的外观参数全都独立于 Alacritty，默认值是 Zellij 内置字体、零内边距、方块光标，需在 `terminal` 段逐项对齐：`font "Maple Mono NF CN"`、`font_size 11.5`、`padding 16`、`cursor_style "bar"`。**换壁纸后若 Noctalia 生成了新配色，这份 Zellij 主题不会自动跟随**，需要手工同步 `terminal_colors` 与 `background`。
- **yazi 状态栏字段不可配**：26.9.1 的状态栏内容（大小/权限/滚动位置）由版本写死，主题只能改颜色；视频里那套“权限 + 硬链接 + 属主:属组 + 修改时间”得换旧版本才有。
- **`/boot` 不做快照**：ESP 是 vfat，snapper 无法快照，所以 root/home 的快照不含内核与引导文件。
- **`assrt.lua` 不入公开仓库**：上游没有许可证文件且要自填 API token（记账见 `excluded.tsv`）；`bdanmaku` 有 MIT 许可证，已连同 `LICENSE` 一起纳管。
- **字体是仓库体积的大头**：Maple Mono NF CN 四款 + 资源汉圆体三款共约 123MB（工作区 147MB）；这是“没有离线包、全从 git 拉”的代价。
- **破坏性操作只验证到预演**：维护脚本里真会删数据的（`clean`、快照恢复）测试只覆盖沙箱与 dry-run，实际执行仍需人工在终端确认。
- **`$HOME` 里 root 属主或读不到的文件不代读**：07 会明确报 `cannot read …`、跳过并给出 `sudo chown` 的修法，而不是拿 root 去读/备份/覆盖。安装器刻意不在用户家目录里做 root 操作——这类文件本身多半是误操作留下的（比如曾经用 sudo 拷配置），先修属主比让安装器替它兜底更安全。
- **个人自定义配置不进安装器**：`JAVA_HOME`、`Alt+S` 云同步快捷键、`cloud-sync.sh` 及其过滤器是按当前机器写的自定义内容（个人路径、代理、rclone 目标），换机器不一定适用，保持手动维护。
- **权限只收紧不放松**：清单 mode 是“最松的允许值”，更严的 600/700 保留，更松的会被改回清单值（先备份）。想让某个文件永久改成别的权限，请直接改 `manifests/files.tsv` 里的 mode 并重跑 07；只在磁盘上 `chmod` 会被下次重跑当成“比清单松”纠正回来（更严则保留）。
- **`--redo 07` 默认仍会重置用户编辑**：seed / runtime / machine-local 三张名单之外，`$HOME` 下约 233 个受管文件默认回到仓库基线（有备份）。不想丢改动就加 `--keep-user-edits`（见上）；没有“自动判断哪份更新”的机制——内容不同时安装器无法分辨是“你改的”还是“仓库更新了”。
- **清单 mode 是基线**：`install -m` 会把用户更严格的 600/700 改成清单的 644/755（仅权限差异也会先备份）。是否保留更严格权限待决策。
- **`$HOME` 内 root 属主/不可读文件不会用 root 回读**：07 会明确报 `cannot read … (root-owned or permission denied)` 并跳过；需要时先修属主/权限再重跑。

- **排障历史不入安装器**：`~/.agents/skills/nvim-troubleshooting/references/nvim-troubleshooting-history.md`（本机累积的事故记录）已从 payload 与 `files.tsv` 移除，重装后不会带回。技能本体（`SKILL.md`、`local-patterns.md`）原也随安装器部署，但 2026-10-28（`b72afef`）把整个 `~/.agents` 技能库移出安装器、改为用户手工维护（见 `excluded.tsv`）：新机器上 `~/.agents/skills/nvim-troubleshooting/` 需要从它自己的仓库恢复，该技能里指向历史的章节索引将查不到对应文件。要找回历史：`git log --diff-filter=D -- payload/home/.agents/skills/nvim-troubleshooting/references/nvim-troubleshooting-history.md` 取回旧版本。

## 录屏（screenrec-menu）

`~/scripts/media/screenrec-menu`，niri 里 **Alt+F6** 打开 fuzzel 菜单（旧的一键开关已移除，`rice-record` 命令保留）。

- 引擎：`gpu-screen-recorder`（默认，GPU 编码）→ `wf-recorder` 兜底
- 目标：全屏 / 区域（`slurp` 框选）/ 窗口（取 niri 焦点窗口几何；niri 某些版本不给坐标时会问是否改框选）
- 设置（写进 `~/.local/state/screenrec-menu/config`，脚本自建、不入仓）：
  编码 h264/hevc/av1/10bit · 质量档 medium→ultra · 码率模式 qp/vbr/cbr（cbr 时质量按码率换算）·
  帧率 30/60/120/144 · 分辨率上限 · 容器 mp4/mkv/webm · 音频源 关/系统/麦克风/两者 + 具体设备 ·
  保存目录 · 停止后复制路径 / 打开目录 · 光标 · 倒计时 0/3/5 秒 · 时长上限（分钟）
- CLI：`--start fullscreen|region|window`、`--stop`、`--toggle`、`--settings`、`--status`

## 本机差异（2026-10-26 重装后）

重装当天在这台笔记本上做的两处手工调整。都不是安装器该自动做的事，记在这里免得下次重装又踩一遍：

- **`NetworkManager-wait-online.service` 已禁用**：开机时 Wi-Fi 慢于 60 秒，这个单元必然超时失败（桌面机常态），只会在 `systemctl --failed` 里留一条红字。安装器不动它——是否需要 "网络就绪" 取决于机器；本机已手动 `systemctl disable` + `reset-failed`，失败单元归零。换机后要是又看到这条，同样的命令即可。
- **官方录屏插件 `noctalia/screen_recorder` 已弃用**：Noctalia 5.3.0 的插件接口装不上兼容版本（市场里同类插件都标 "needs plugin API 43"），引用它只会让状态栏多一个点不动的按钮、`rice-doctor` 报 `unrecognized widget type`。`settings.toml` 里的 `screenrec` 栏位、`[widget.screenrec]`、`plugin_settings` 段已删；`gpu-screen-recorder` 保留，`~/bin/rice-record` 和 `Alt+F6` 录屏菜单还在用。

## 结构

`install.sh`（入口）· `steps/`（12 步）· `manifests/`（清单）· `payload/`（配置/脚本/字体/插件）· `lib/` · `tests/`、`tools/`（自检）。
