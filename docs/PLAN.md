# Ratatoskr 项目规划（草案）

> 本文是公开规划，不写任何真实地址、端口或主机名。个人环境的迁移步骤只写在 `AGENTS.local.md`（不入库）。

## 1. 目标与范围

目标：在 KoolCenter / Koolshare 软件中心（华硕梅林 386/388，HND，arm64）上提供 STUN 内网穿透，用来替代 Lucky 的 STUN 模块，并内置「公网端口变化后的联动」。这样用户不再需要自己写回调脚本，也不再需要手改华硕端口转发。

范围内：

- STUN 映射：tcp4 和 udp4，本地端口固定，带保活，能检测映射变化。
- 路由器 DNAT：由插件自己的 iptables 链负责，不写 `vts_rulelist`/NVRAM。
- 映射变化后的动作：通知、HTTP 回调、Gist 更新、SSH 远程命令、本地脚本、常见应用的端口同步。
- 状态页面、日志、诊断（含 NAT 类型检测），以及从 Lucky 导入 STUN 规则。

分两期交付：

- **一期「闭环」**：只用路由器自身的能力，走完「STUN 映射 → DNAT → 校验 → 通知/Gist」整条链路，端口转发规则由插件自己维护。下游应用的端口同步先通过通用的 `ssh`/`http` 动作接入，兼容已有的 NAS 端脚本。一期完成后即可替代 Lucky，并作为 v1 公开发布。
- **二期「开放」**：下游连接（§4.6）。插件直接维护下游主机（NAS、Mac 等）上的应用端口，尽量不要求目标端预埋脚本；写入方式保留 SSH 和登录两种。

不做：Lucky 的其他模块（DDNS、反向代理、证书、计划任务、WOL、存储等）、UPnP/NAT-PMP（运营商级 NAT 下没有意义）、IPv6（v1 之后再评估）。

## 2. 要对齐的能力基线

按 Lucky 3.7.1 STUN 模块里实际用到的字段对齐：

| 能力 | Lucky 字段 / 现状 | 本插件 |
|---|---|---|
| 协议 | `StunType` tcp4 / udp4 | 同 |
| 本地端口 | `ListenPort` 固定 | 同；启动前检查端口冲突 |
| 出口网卡 | `SpecifyNetworkInterface` | 默认从 nvram 自动识别 WAN（PPPoE 为 `ppp0`），可手动指定 |
| STUN 服务器 | 全局列表加规则级列表，带故障切换 | 同；默认内置一组公共服务器 |
| TCP 保活 | `TcpKeepAliveServerList`（从同一本地端口维持长连接） | 同；可配置主机和间隔 |
| 探测间隔/超时/重试 | `StunHeartbeatInterval` `StunTimeout` `StunRetryInterval` `StunAutoRetry` | 同 |
| 映射有效性校验 | `DisableStunAvalidCheck=false` | 默认至少两台服务器结果一致才接受 |
| 端口转发 | 实际用法是关闭 Lucky 转发，靠路由器 DNAT | 内置 DNAT，目标端口可选「固定」或「跟随公网端口」 |
| 变化回调 | `CallScript`（Shell）/ Webhook | 结构化动作流水线，见 §4.3 |

实际使用中总结出的硬性要求：

1. 插件升级不能丢配置，也不能丢用户文件。升级只替换插件自己的文件，`/koolshare/configs/ratatoskr/` 原样保留。
2. 固件重建防火墙后，只重新应用规则，不重启守护进程，映射不中断。
3. 开机时 `/jffs` 和 NTP 都可能晚于 WAN 就绪。DNAT 以插件配置为准，不依赖固件生成的 `nat_rules`。HTTPS 动作要等 NTP 同步后再执行，期间排队。
4. 地址为空或校验失败时，不触发任何写端口的动作。
5. 每次事件都记录每个动作的结果。失败按规则发通知；进程退出码不能作为唯一的信号。
6. 回调执行环境固定为 `HOME=/` 加最小 `PATH`，手动重放时也用同一环境。

## 3. 架构

```
Kumo UI (Shadow DOM) ──/_api/──> ratatoskr_config.sh ──stdin──> ratatoskrctl ui-rpc
                                                                   │ unix socket
init.d S/N hooks ──> ratatoskr_config.sh ──> ratatoskrctl ───────────┤
cru watchdog ─────────────────────────────────────────────────────>│
                                                         ratatoskrd（常驻守护进程）
                                         STUN 会话 / 保活 / DNAT 链 / 动作流水线 / 状态快照
```

- **一个静态二进制，多入口**：`ratatoskrd` 常驻，`ratatoskrctl` 是 CLI，由符号链接区分。STUN 需要长期占用套接字，所以必须常驻，这一点和 heimdall 的「CLI + tick」模式不同。
- **监管**：沿用 bifrost/heimdall 的做法，`nohup` 启动，`cru` 每分钟检查一次 watchdog，不使用 perp。
- **控制面**：`/tmp/ratatoskr-run/ctl.sock`，传 JSON 行协议。UI RPC 沿用 heimdall 的 `rpc:<rid>` 加 `/tmp/upload` 结果文件模式。状态快照原子写入 `/tmp/upload/ratatoskr_status.json`，供页面轮询。
- **配置**：`/koolshare/configs/ratatoskr/config.json`，0600，带 schema 版本号，升级时迁移。dbus 只存软件中心必需的键和 UI 偏好。凭据只存在配置文件里，不进 dbus、日志或响应。
- **防火墙**：自建 `RATATOSKR_DNAT` 链，在 nat PREROUTING 首位按 WAN 入口网卡跳转。规则不带 comment（路由器有 `xt_comment` 但默认不加载），写入前先探测、可重试、保持幂等。`N` hook 收到 `start_nat` 时只调用 `ctl fw-apply`。目标变化时清理对应的 conntrack 条目（UDP 必须清）。
  - 注意 iptables 1.4.15 不支持 `-w`，需要插件自己加锁。
  - 需要确认固件 FORWARD 链里有 `ctstate DNAT` 放行。
- **SSH 动作**：插件在路由器上生成专用 Ed25519 密钥，固定远端主机密钥，用 Dropbear `dbclient` 执行，并做超时和保活。支持导入已有密钥。

### Rust 约定（沿用 heimdall）

- workspace `crates/*`，edition 2024，目标 `aarch64-unknown-linux-musl`，用 `cargo zigbuild --release --locked` 构建。
- release profile：`opt-level="z"`、LTO、`panic=abort`、strip。依赖关闭默认 feature，TLS 用 rustls + ring + 内置根证书。
- 体积预算先定为 4 MB 原始 / 2 MB gzip，M0 实测后再调整。
- `unsafe_code=deny`，clippy 禁止 `unwrap`/`expect`，开 `-D warnings`，使用 cargo-deny。
- 主要依赖：标准库线程加阻塞 I/O（每条规则一个会话线程和一个动作线程，不用 tokio）、socket2（`SO_REUSEADDR`/`SO_REUSEPORT`/`SO_BINDTODEVICE`）、STUN 编解码自写（RFC 8489 Binding 和 XOR-MAPPED-ADDRESS，体积小，便于测试）、serde_json、ureq（rustls，内置根证书）。

crate 划分：`ratatoskr-stun`（编解码与会话，纯逻辑）、`ratatoskr-core`（配置、事件、动作、DNAT 计划）、`ratatoskr-sys`（iptables/nvram/conntrack 适配，可 mock）、`ratatoskrctl`（二进制）、`ratatoskr-testkit`。

## 4. 功能清单

### 4.1 规则

字段：名称、启用、协议、本地端口、出口网卡、STUN 服务器（继承全局或自定义）、保活主机和间隔、探测间隔/超时/重试、DNAT 目标（主机 + 固定端口 / 跟随公网端口 / 不转发）、动作列表。

### 4.2 运行时

- **会话状态机**：binding → mapped → keepalive → 检测到变化或失败 → 重试。保留映射历史，最近 N 条。
- **校验**：多台服务器结果一致才接受；端点无关映射检测作为诊断项。
- **NAT 类型检测**：一次性诊断，替代单独的 Gostun 插件。
- **DNAT 自检**：守护进程定期检查自建链是否完整。链被其他程序清掉时重新应用，不重启会话。
- **目标检查**：TCP 规则在 DNAT 生效或目标变化后，从路由器连接一次 LAN 目标端口，确认有服务在监听。UDP 无法这样检查，只记录 DNAT 状态。

### 4.3 动作（映射变化时按顺序执行，可设置「失败即停止」）

| 类型 | v0（自用对齐） | v1（公开） |
|---|---|---|
| `notify` | Bark | Telegram、通用 Webhook |
| `http` | 模板化 URL/方法/头/体，校验成功内容 | 同 |
| `gist` | 用模板更新指定文件，并回读校验 | 同 |
| `ssh` | 固定主机密钥执行命令模板，只代入校验过的变量（公网 IP、端口、规则名）。远端可以是强制命令脚本，兼容已有的 NAS 端脚本 | 同 |
| `script` | 本地 sh，通过环境变量传 `PUBLIC_IP` `PUBLIC_PORT` `RULE` `EVENT` | 同 |
| 应用集成 | — | 二期，见 §4.6 |

另外提供：模板变量、敏感字段脱敏、单动作重试和退避、手动「重新同步」、每次事件的结果历史。

DNAT 目标为「跟随公网端口」时，动作分两段执行：先执行标记为「端口同步」的动作，全部成功后才切换 DNAT，再执行其余动作（通知、Gist 等）。端口同步失败时 DNAT 保持旧目标，并按规则发失败通知。

### 4.4 页面与 CLI

- **页面**：规则列表（当前映射、更新时间、DNAT 状态、最近一次动作结果）、规则编辑、全局设置、日志、诊断（NAT 类型、端口冲突、防火墙链检查）、从 Lucky 导入。端口冲突检查包括与固件端口转发（`vts_rulelist`，只读）的重叠。支持中英文和深浅色，遵循 softcenter-design，视觉与 bifrost 保持一致（Kumo + Shadow DOM）。
- **CLI**：`status [--json]`、`probe <rule>`、`resync <rule>`、`fw-apply`、`doctor`、`import-lucky`、`logs`。

### 4.5 Lucky 导入

- **导入来源**：通过 OpenToken API 读取，或读取导出的 JSON。
- **映射规则**：STUN 字段一一对应。`DisablePortForward=true` 时，DNAT 目标留空并给出提示。`CallScriptContent` 转为 `script` 动作，原样保存并标记「待审阅」。
- **导入后的状态**：规则默认停用，因为和 Lucky 同时启用会抢同一个本地端口。

### 4.6 下游连接（二期）

目标：插件直接读写下游应用的端口，取代下游主机上的同步脚本。目标端尽量零部署；需要写入时，保留 SSH 和登录两种方式。

**模型**

- **主机**：一台下游设备（如 NAS、Mac）。记录 LAN 地址、可用通道和对应凭据。
- **通道**，按优先级选用：
  1. **应用 API 直连**：路由器直接调用应用自己的 HTTP API，目标端不需要任何部署。
  2. **登录**：用账号登录目标的管理 API。开启两步验证的账号在页面里输入一次 OTP 完成配对，换取可吊销的设备令牌，之后免 OTP。OTP 不落盘。
  3. **SSH 命令模板**：用插件密钥登录，执行内置的固定命令，只代入校验过的端口和 IPv4，不依赖远端脚本。代价是这把密钥拥有该账户的完整 shell 权限，因为不借助远端脚本，`authorized_keys` 无法限制命令参数。
  4. **兼容模式**：SSH 强制命令调用用户自己的脚本，即一期的 `ssh` 动作。
- **适配器**：每个应用实现「读取当前端口 → 写入 → 回读校验」，并声明支持的通道。端口未变时跳过写入。适配器之外的写操作，继续用一期的 `http`/`ssh`/`script` 动作。

**首批适配器**（接口均待实测）

| 应用 | 写入内容 | 首选通道 | 备选通道 | 待确认 |
|---|---|---|---|---|
| qBittorrent | `listen_port` 设为公网端口 | WebUI API 直连；路由器在免认证子网内则免登录，否则用账号密码登录 | SSH | — |
| Transmission | `peer-port` 设为公网端口 | RPC 直连 | SSH | — |
| Synology Download Station | BT `tcp_port` 设为公网端口 | DSM WebAPI 登录加设备令牌（已定） | SSH 执行 `synowebapi`（需要 root），只在首选通道实测不可行时启用 | 设备令牌能否免 OTP、有效期多长；管理员会话能否写 `SYNO.DownloadStation2.Settings.BT` |
| Plex | `ManualPortMappingPort` 设为公网端口 | `/:/prefs` API 直连，路由器加入 Plex 免认证网络 | 每次经 SSH 只读取 `Preferences.xml` 里的令牌，再直连 API | 免认证网络能否写 prefs。手动复制的令牌会过期，不作为方案 |
| Surge Ponte | 外部端口 | 待定 | 手动修改，插件只发通知 | Surge 是否有可写的配置项或 HTTP API |

**执行与校验**

- 适配器作为「端口同步」动作运行，遵循 §4.3 的两段顺序：回读确认后才切换 DNAT。
- TCP 目标切换后，按 §4.2 的目标检查确认新端口有服务在监听。
- **对账**：守护进程定期只读检查下游端口是否等于期望值，间隔可配置。发现漂移时，按规则自动修复或只通知。检查结果正常时不发通知。

**安全**

- 凭据只存 0600 配置文件，页面只显示「已配置」。
- SSH 固定远端主机密钥，首次连接时在页面确认指纹。
- 适配器的命令模板内置在二进制里，页面不能修改。

## 5. 里程碑与验证

M0–M5 和 v1 属于一期，一期完成后发布 v1。M6–M7 属于二期，在 v1 之后的版本交付。

| 里程碑 | 内容 | 验证 |
|---|---|---|
| M0 骨架 | 仓库、AGENTS.md、workspace、toolchain、CI（fmt/clippy/test/deny/check-sh/check-private）、静态二进制体积检查 | 产物是静态 aarch64 且在预算内；路由器上 `--version` 正常 |
| M1 STUN 核心 | tcp4/udp4 会话、保活、变化检测、多服务器校验、`probe` | 单元测试加模拟 STUN 服务器；在路由器空闲端口上和 Lucky 并行运行，对比映射 |
| M2 守护进程与 DNAT | 生命周期、watchdog、自建链、`start_nat` 重新应用、开机顺序、conntrack | `service restart_firewall` 后映射不变、链已恢复、进程 PID 不变；重启路由器后 DNAT 正确；外网 TCP/UDP 连通 |
| M3 动作 | notify/http/gist/ssh/script、重试、历史 | 用 mock 服务做集成测试；路由器上用测试规则走完整链路 |
| M4 插件与页面 | sh 脚本、Kumo UI、install/upgrade/uninstall（保留配置）、签名打包 | BusyBox 容器里跑安装、升级、卸载测试；在路由器上覆盖安装 |
| M5 导入与迁移 | `import-lucky`；按 `AGENTS.local.md` 迁移个人路由器 | 每条规则切换后核对映射、DNAT、动作日志和外网连通 |
| v1 公开发布 | Telegram/Webhook、文档（中文为主，附英文）、发布流水线 | Release 附带 SHA256SUMS、.sig、plugin.json |
| M6 主机与通道 | 主机管理；应用 API、登录、SSH 三种通道；凭据存储；OTP 配对；主机密钥确认 | mock 服务做集成测试；对真实下游只做只读调用 |
| M7 适配器与对账 | §4.6 首批适配器、端口同步与 DNAT 联动、定期对账 | 测试规则走完整链路；手动改乱应用端口后，对账能发现并修复；迁移后停用下游同步脚本 |

## 6. 风险与待确认

- 运营商级 NAT 的映射寿命和过滤行为因地区而异。保活间隔需要可配置，并在诊断里给出建议值。
- TCP 保活依赖第三方主机，需要默认列表和故障切换。
- 固件 FORWARD 链对 DNAT 流量的放行方式需要在 M2 实测。
- 与 Lucky 并存时的端口冲突：导入的规则默认停用，启用前检查端口是否被占用。
- iptables 1.4.15 不支持 `-w`，并发修改需要插件自己加锁。
- 二期把下游的写权限集中到路由器：DSM 管理员会话、Plex 访问权、SSH shell 都由路由器持有，路由器被攻破就会波及下游。每个适配器只用能完成写入的最小权限，并在页面说明各通道的权限范围。
