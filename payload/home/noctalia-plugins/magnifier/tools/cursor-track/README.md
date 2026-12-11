# 光标追踪与原生放大镜引擎

此目录是放大镜的 C/Wayland 原生源码，安装产物在 `~/bin/cursor-track`（支持传统光标追踪模式与 `--lens` 原生放大镜模式）。

## 目录分工

- `cursor-track.c`：入口与心跳租约检查（`tracker_should_exit`）及传统追踪层。
- `lens.c` / `lens.h`：原生放大镜渲染与交互主循环（`wlr-layer-shell` + `wlr-screencopy` + `xdg-output` + `cursor-shape` + `xkbcommon` + `cairo`/`pangocairo`）。
- `lens_logic.h`：纯 C 几何与避让逻辑（等比视口、对角避让迟滞、随手悬浮防重叠）。
- `build.sh`：稳定的构建 / 安装入口（离线生成协议头文件并编译）。
- `protocols/`：随仓库提供的 `wlr-layer-shell-unstable-v1.xml` 与 `wlr-screencopy-unstable-v1.xml`（MIT），必须保留。
- `build/`：自动生成的协议代码与可执行文件，可随时清空重建，不入 Git。

## 构建

需要 `gcc`、`wayland-scanner`、`wayland-protocols`、`pkg-config`、`cairo`、`pango`、`libxkbcommon`。

```sh
bash magnifier/tools/cursor-track/build.sh
bash magnifier/tools/cursor-track/build.sh install
```
