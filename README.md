# Ratatoskr

[English](README.en.md)

Ratatoskr 是 KoolCenter / Koolshare 软件中心的 STUN 内网穿透插件，适用于华硕梅林 386/388 改版固件（HND 平台，aarch64）。它在运营商 NAT 后面打出一个公网端口，保持映射不断开，并在公网端口变化时按固定的阶段处理后续工作：同步 → DNAT → 发布 → 通知。

- **路由器端口转发**：插件用自己的 iptables 链把公网映射转发到局域网设备，不写固件的端口转发表（`vts_rulelist`）。固件重建防火墙后自动恢复，不中断映射。
- **应用连接**：内置 qBittorrent、Download Station、Plex 适配器。插件把公网端口写进应用设置，回读确认，并定期对账。每种连接都有设置引导和只读的「检查连接」。
- **通知**：Bark、Telegram、通用 Webhook。流程里的通知步骤在前面全部成功时发出新地址。联动失败、STUN 中断和恢复由系统通知，每条规则可以跟随全局、指定渠道或关闭；同一个失败只通知一次。
- **自定义步骤**：HTTP 回调、SSH 远程命令（固定主机密钥）、本地脚本，放在同步或发布阶段；GitHub Gist 放在发布阶段。
- **跟随公网端口**：DNAT 目标端口可以跟随公网端口。同步阶段的步骤（例如改下游应用的监听端口）全部成功后才切换转发。
- **执行记录**：概览和规则列表显示每条规则完整的公网地址、转发目标和最近一次执行的结论，失败时写明原因。规则列表里展开「执行记录」可以看每个步骤的结果和通知回执，更早的记录按需读取。

页面支持中文和英文、深色和浅色外观，还提供诊断（NAT 类型、端口冲突、防火墙链检查）和日志，并能从 Lucky 导入 STUN 规则。

## 安装

1. 从 [Releases](../../releases) 下载 `ratatoskr-<版本>-hnd-arm64.tar.gz`。
2. 软件中心 → 离线安装，上传安装包。
3. 打开 Ratatoskr 页面，添加规则后启用插件。

升级时直接离线安装新版本。升级保留 `/koolshare/configs/ratatoskr/`（规则、通知配置和密钥）和当前的端口转发；新版本启动失败时自动恢复旧版本。卸载时保留配置目录，重新安装后自动读取；不再需要时手动删除该目录。卸载或删除应用连接不会收回下游应用给路由器的权限，请按下文「应用连接的权限」撤销。

### 验证下载

```sh
openssl dgst -sha256 -verify release-1.pub.pem -signature SHA256SUMS.sig SHA256SUMS
sha256sum -c --ignore-missing SHA256SUMS
```

公钥在仓库的 `packaging/keys/` 目录。

## 从 Lucky 迁移

1. 在 Ratatoskr 页面选择「从 Lucky 导入」。可以填 Lucky 的地址和 OpenToken，也可以粘贴导出的 JSON。
2. 导入的规则默认停用，因为它和 Lucky 会抢同一个本地端口。导入的规则使用插件检测到的 WAN 接口，不沿用 Lucky 指定的网卡（PPPoE 下 Lucky 常写 `eth0`，实际流量走 `ppp0`）。Lucky 的回调脚本转成发布阶段的「本地脚本」步骤，`${ipAddr}` 换成 `${PUBLIC_ADDR}`，并标记为待确认，确认后才会执行。
3. 逐条停用 Lucky 里的规则，再启用 Ratatoskr 里对应的规则，核对公网映射、转发和步骤结果。

## 应用连接的权限

应用连接把下游应用的写权限交给了路由器。插件的「应用」页在每个连接旁写明这些内容。不再使用时，在应用里撤销：

| 应用 | 路由器得到的权限 | 撤销方法 |
|---|---|---|
| qBittorrent | 完整控制 WebUI，包括「完成后运行外部程序」（等于在 qBittorrent 主机上执行命令） | API 密钥方式：在「Web UI → 验证」里删除或重新生成 API 密钥。账号密码方式：修改 WebUI 密码。白名单方式：从「对白名单内的 IP 子网跳过身份认证」里删掉路由器 IP |
| Plex | 服务器所有者级权限；关联 plex.tv 时还能以你的 Plex 账号访问 plex.tv | 关联方式：在 Plex「设置 → 已授权设备」里删除 Ratatoskr。免认证网络方式：从「设置 → 网络 → 无需授权的 IP 地址和网络」里删掉路由器 IP。令牌方式：在「已授权设备」里移除令牌所属的设备 |
| Download Station | NAS 完整管理员（专用账号） | 在 DSM「控制面板 → 用户与群组」里停用或删除专用账号 |

白名单方式下，局域网设备用公网地址访问 qBittorrent 或 Plex 时，来源会被 NAT 成路由器 IP，也会得到同样的权限。

## 命令行

插件安装 `/koolshare/bin/ratatoskrctl`：

| 命令 | 作用 |
|---|---|
| `ratatoskrctl status [--json]` | 守护进程和规则状态 |
| `ratatoskrctl ping [--json]` | 守护进程是否在运行（退出码 0 运行、3 未运行、4 启动或停止中、1 无法确认） |
| `ratatoskrctl probe <规则>` | 立即重新探测 |
| `ratatoskrctl resync <规则>` | 用当前映射重新执行流程 |
| `ratatoskrctl doctor` | 检查路由器环境 |
| `ratatoskrctl nat-check [tcp\|udp]` | 检测 NAT 类型 |
| `ratatoskrctl logs [行数]` | 最近的日志 |
| `ratatoskrctl import-lucky --file <JSON>` | 导入 Lucky 规则 |

完整列表见 `ratatoskrctl help`。

## 文件位置

| 路径 | 内容 |
|---|---|
| `/koolshare/configs/ratatoskr/config.json` | 配置（0600，含密钥） |
| `/koolshare/configs/ratatoskr/config.v1.json` | 升级到 0.4.0 时转换前的旧配置（0600） |
| `/koolshare/configs/ratatoskr/state.json` | 最近映射、已确认的转发目标、事件历史、应用连接的暂停状态 |
| `/koolshare/configs/ratatoskr/ssh/` | SSH 步骤的密钥和 `known_hosts` |
| `/tmp/ratatoskr-run/` | 控制套接字、日志 |

## 开发

设计见 [docs/PLAN.md](docs/PLAN.md)，任务进度见 [docs/TASKS.md](docs/TASKS.md)，页面接口见 [docs/dev/ui-rpc.md](docs/dev/ui-rpc.md)。

```sh
./scripts/install-build-tools.sh       # zig、cargo-zigbuild、cargo-deny（固定版本）
./scripts/verify-local.sh              # Rust、页面、打包、BusyBox 1.25 安装测试
./packaging/build.sh                   # 生成 dist/ratatoskr-<版本>-hnd-arm64.tar.gz
```

## 许可

[MIT](LICENSE)。借用的代码和第三方组件见 [NOTICE.md](NOTICE.md)。Ratatoskr 与 Lucky、Koolshare 项目没有关联。
