# Ratatoskr

[English](README.en.md)

没有公网 IP，也能从外网访问家里的设备。

Ratatoskr 是 KoolCenter / Koolshare 软件中心的内网穿透插件，适用于华硕梅林 386/388 改版固件（HND 平台，aarch64）。它用 STUN 在运营商的 NAT 后面拿到一个公网地址（公网 IP 加端口），把从这个地址进来的连接转发到你选的设备。公网端口有时会变。变了以后，插件自动做完后面的事：改应用的端口，切换转发，更新别的服务，把新地址发给你。

不是所有网络都能穿透，例如对称型 NAT 就不行。「诊断」页的网络检测会告诉你结果。

## 能做什么

- **概览先说结论**：打开页面就知道是不是一切正常。有问题时，逐条写明原因和下一步。下面是规则列表，每条规则写着公网地址（可以复制）、转发到哪台设备、最近一次同步的结果。
- **添加规则**：向导先问你想从外网访问什么：qBittorrent、Download Station、Plex，或者其他设备和服务。设备可以从路由器认识的设备里选，也可以手动填 IP。需要更多控制时，用完整的规则编辑器。
- **转发**：可以转发到设备的固定端口，也可以让端口和公网端口保持一致。插件用自己的 iptables 链，不改路由器自带的端口转发设置（`vts_rulelist`）。路由器重建防火墙后，转发自动恢复，公网地址不受影响。
- **应用**：内置 qBittorrent、Download Station、Plex。插件把新的公网端口写进应用的设置，读回来确认，之后定期检查。每个连接都有设置引导和只读的「检查连接」。
- **通知**：Bark、Telegram、Webhook。同步成功后把新地址发给你；同步失败、穿透中断和恢复时发异常通知，同一个失败只通知一次。每条规则可以用默认设置，也可以另选通知方式或不通知。
- **自定义步骤**：HTTP 请求、SSH 命令（固定主机密钥）和路由器脚本，在切换转发前或切换转发后执行。切换前有一步失败时，继续用原来的转发。切换后还可以更新 GitHub Gist。
- **同步记录**：在规则的「详情」里，看每次同步的每一步做了什么、结果怎样、通知有没有送到。失败时写明原因。
- **诊断**：网络检测说明你的网络能不能穿透，TCP 和 UDP 分开给结论。环境检查找出端口冲突、防火墙没有放行这类问题。日志也在这里。

页面支持中文和英文、深色和浅色外观，并能从 Lucky 导入 STUN 规则。

## 安装

1. 从 [Releases](../../releases) 下载 `ratatoskr-<版本>-hnd-arm64.tar.gz`。
2. 软件中心 → 离线安装，上传安装包。
3. 打开 Ratatoskr 页面。第一次使用时，页面会引导你检测网络、添加规则和启用插件。
4. 规则显示「穿透成功」后，用手机流量试一次。

升级时直接离线安装新版本。升级保留 `/koolshare/configs/ratatoskr/`（规则、通知设置和密钥）和当前的端口转发；新版本启动失败时自动恢复旧版本。卸载时保留配置目录，重新安装后自动读取；不再需要时手动删除该目录。卸载或删除应用连接不会收回应用给路由器的权限，请按下文「应用连接的权限」撤销。

### 验证下载

```sh
openssl dgst -sha256 -verify release-1.pub.pem -signature SHA256SUMS.sig SHA256SUMS
sha256sum -c --ignore-missing SHA256SUMS
```

公钥在仓库的 `packaging/keys/` 目录。

## 从 Lucky 迁移

1. 在「概览」点「添加规则」，再选「从 Lucky 导入」。可以填 Lucky 的地址和 OpenToken，也可以粘贴导出的 JSON。
2. 导入的规则默认停用，因为它和 Lucky 会抢同一个路由器端口。导入的规则使用插件检测到的外网接口，不沿用 Lucky 指定的网卡（PPPoE 下 Lucky 常写 `eth0`，实际流量走 `ppp0`）。勾选「同时导入回调脚本」时，Lucky 的回调脚本转成「切换转发后」的「路由器脚本」步骤，`${ipAddr}` 换成 `${PUBLIC_ADDR}`，并标记为「待确认」，确认后才会执行。
3. 逐条停用 Lucky 里的规则，再启用 Ratatoskr 里对应的规则，核对公网地址、转发和同步结果。

## 应用连接的权限

应用连接把应用的写权限交给了路由器。「应用」页每个连接的「权限说明」写明这些内容。不再使用时，在应用里撤销：

| 应用 | 路由器得到的权限 | 撤销方法 |
|---|---|---|
| qBittorrent | 完整控制 WebUI，包括「完成后运行外部程序」（等于在 qBittorrent 主机上执行命令） | API 密钥方式：在「Web UI → 验证」里删除或重新生成 API 密钥。账号密码方式：修改 WebUI 密码。白名单方式：从「对白名单内的 IP 子网跳过身份认证」里删掉路由器 IP |
| Plex | 服务器所有者级权限；关联 plex.tv 时还能以你的 Plex 账号访问 plex.tv | 关联方式：在 Plex「设置 → 已授权设备」里删除 Ratatoskr。路由器 IP 免登录方式：从「设置 → 网络 → 无需授权的 IP 地址和网络」里删掉路由器 IP。令牌方式：在「已授权设备」里移除令牌所属的设备 |
| Download Station | NAS 完整管理员（专用账号） | 在 DSM「控制面板 → 用户与群组」里停用或删除专用账号 |

白名单方式下，局域网设备用公网地址访问 qBittorrent 或 Plex 时，来源会被 NAT 成路由器 IP，也会得到同样的权限。

## 命令行

插件安装 `/koolshare/bin/ratatoskrctl`：

| 命令 | 作用 |
|---|---|
| `ratatoskrctl status [--json]` | 后台服务和规则的状态 |
| `ratatoskrctl ping [--json]` | 后台服务是否在运行（退出码 0 运行、3 未运行、4 启动或停止中、1 无法确认） |
| `ratatoskrctl probe <规则>` | 立即刷新公网地址 |
| `ratatoskrctl resync <规则>` | 用当前的公网地址重新同步 |
| `ratatoskrctl doctor` | 检查路由器环境 |
| `ratatoskrctl nat-check [tcp\|udp]` | 检测网络能不能穿透，并给出 NAT 类型 |
| `ratatoskrctl logs [行数]` | 最近的日志 |
| `ratatoskrctl import-lucky --file <JSON>` | 导入 Lucky 规则 |

完整列表见 `ratatoskrctl help`。

## 文件位置

| 路径 | 内容 |
|---|---|
| `/koolshare/configs/ratatoskr/config.json` | 配置（0600，含密钥） |
| `/koolshare/configs/ratatoskr/config.v1.json` | 升级到 0.4.0 时转换前的旧配置（0600） |
| `/koolshare/configs/ratatoskr/state.json` | 最近的公网地址、已确认的转发目标、同步记录、应用连接的暂停状态 |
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
