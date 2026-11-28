# cloud-sync 配置

- `obsidian.filter`   Obsidian 仓库过滤器
- `projects.filter`   ~/Projects 下各项目过滤器
- `agents.filter`     ~/.agents 过滤器（沿用 ~/.pi/.gitignore 的排除思路）

每个 `.md5` 是 rclone bisync 记录的过滤器哈希，用于检测过滤器是否被改动。
移动/重命名过滤器时必须把对应的 `.md5` 一起移动，否则 bisync 会要求 `--resync`。

相关位置：
- 脚本：`~/.local/bin/cloud-sync.sh`（`obsidian-sync.sh` 为兼容包装）
- 定时器：`~/.config/systemd/user/{obsidian,projects}-sync.*`
- 基线标记：`~/.local/state/cloud-sync/`
- 日志：`~/.local/share/rclone-{obsidian,projects,config}.log`
