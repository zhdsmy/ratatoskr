# v1 任务拆解

v1 = 一期「闭环」（PLAN §1）。状态：`[ ]` 未开始、`[~]` 进行中、`[x]` 已完成、`[!]` 需要用户批准。

## 已定的实现决策（与 PLAN 的差异）

- 运行时用标准库线程加阻塞 I/O，不用 tokio：每条规则一个会话线程，另有控制线程和动作线程。规则只有个位数，线程模型更简单，体积也更小。
- HTTP 客户端用 ureq（rustls + ring + webpki-roots 内置根证书）。
- 页面桥接沿用 heimdall：`POST /_api/` 只带 `rpc:<rid>:<target>:<s|a>:<lang>`，输入经 `/_upload` 写到 `/tmp/upload/ratatoskr_rpc_<rid>.req`（tmpfs，读后即删），结果写 `/tmp/upload/ratatoskr_rpc_<rid>.json`。输入不走 dbus 字段，因为 dbus 会落盘。
- PREROUTING 按入口网卡（`-i <wan>`）跳转到 `RATATOSKR_DNAT`。固件的 VSERVER 按 `-d <wan ip>` 跳转，WAN IP 会变，不适合照搬。
- 体积：`opt-level=z` + LTO + strip 后实测 1.79 MB，gzip -9 1.06 MB（预算 4 MB / 2 MB）。
- BusyBox 容器：Docker Hub 的 busybox 1.25 只有 amd64 版本。测试在其中运行 BusyBox 1.25 的 sh，把 `uname -m` 伪装成 aarch64，ratatoskrctl 用真实的 aarch64 程序（x86 主机需要 qemu binfmt）。
- 路由器实测（只读，2026-12-02）：iptables 1.4.15、BusyBox 1.25.1、有 `conntrack` `dbclient` `dropbearkey` `jq` `curl` `flock`，`xt_comment.ko` 存在但未加载；没有 `timeout` `sha256sum` `dropbearconvert`。FORWARD 已有 `--ctstate DNAT -j ACCEPT`。

## M0 骨架

- [x] T0.1 workspace、toolchain 固定、lints、rustfmt/clippy、deny.toml
- [x] T0.2 crate：`ratatoskr-stun`、`ratatoskr-core`、`ratatoskr-sys`、`ratatoskrctl`（`ratatoskrd` 为符号链接）
- [x] T0.3 脚本：`verify-local.sh`、`build-ratatoskrctl.sh`（静态 aarch64 + 体积检查）、`check-sh.sh`、`check-private.sh`
- [x] T0.4 CI：fmt/clippy/test/deny/check-sh/check-private

## M1 STUN 核心

- [x] T1.1 STUN 编解码（Binding、XOR-MAPPED-ADDRESS、MAPPED-ADDRESS、错误），TCP 分帧
- [x] T1.2 套接字：`SO_REUSEADDR`/`SO_REUSEPORT`、`SO_BINDTODEVICE`、固定本地端口
- [x] T1.3 探测：服务器故障切换、多服务器一致性校验
- [x] T1.4 会话：TCP 保活（HTTP keep-alive）、UDP 周期 Binding、变化检测、重试、历史
- [x] T1.5 `probe`、模拟 STUN 服务器测试
- [x] T1.6 NAT 映射行为诊断

## M2 守护进程与 DNAT

- [x] T2.1 配置 schema v1：读写（0600、原子写）、校验、迁移入口；持久状态（最近映射、已确认的 DNAT 目标）
- [x] T2.2 守护进程：生命周期、pid、控制套接字（JSON 行）、热加载、状态快照
- [x] T2.3 WAN 网卡识别（nvram）
- [x] T2.4 DNAT：规划、iptables 应用（自建链、幂等、加锁、回读；不用 comment）、conntrack 清理
- [x] T2.5 链自检、TCP 目标检查
- [x] T2.6 CLI：`status`、`fw-apply`、`doctor`、`logs`
- [x] T2.7 开机顺序：`S99` 启动守护进程（WAN 未就绪时会话自行重试）；`N99 start_nat` 只调用 `fw-apply`，守护进程不在时按已保存状态应用

## M3 动作

- [x] T3.1 流水线：两段顺序（端口同步 → DNAT → 其余）、失败即停止、重试退避、结果历史、HTTPS 等 NTP
- [x] T3.2 模板变量、脱敏
- [x] T3.3 `notify`：Bark、Telegram、Webhook
- [x] T3.4 `http`
- [x] T3.5 `gist`（更新 + 回读）
- [x] T3.6 `ssh`（dbclient、密钥生成/导入、主机密钥固定、超时）
- [x] T3.7 `script`（固定环境、超时）
- [x] T3.8 `resync`、单动作测试

## M4 插件与页面

- [x] T4.1 插件脚本：`ratatoskr_config.sh`（钩子 + RPC 桥）、`install.sh`（保留配置、清理旧资源）、`uninstall.sh`、init.d、cru watchdog
- [x] T4.2 `ui-rpc` 目标（契约见 `docs/dev/ui-rpc.md`）
- [x] T4.3 页面（Kumo，softcenter-design）：概览、规则编辑、设置、日志、诊断、导入；中英文；深浅色
- [x] T4.4 图标
- [x] T4.5 打包：`packaging/build.sh`（确定性 tar.gz、内容检查、体积预算 3 MB、第三方声明）；签名在发布流水线里
- [x] T4.6 BusyBox 1.25 容器测试 `tests/install/run.sh`：安装、启用、保存、异步请求、`start_nat`、watchdog、升级、升级失败回滚、停用、卸载（13 项）

## M5 导入与迁移

- [x] T5.1 `import-lucky`：OpenToken API 或导出 JSON → 停用的规则，脚本动作标记「待审阅」
- [x] T5.2 路由器安装，在空闲端口上和 Lucky 并行验证（2026-12-02：映射、固定 DNAT 外网访问、自愈、`start_nat`、脚本动作、页面桥接通过；发现 `xt_comment` 未加载，DNAT 规则已去掉 comment。未验证：登录后的真实页面、公网端口真实变化、通知和同步动作。三项都已在 T5.3 验证）
- [x] T5.3 按 `AGENTS.local.md` 逐条迁移（2026-12-02：5 条规则全部由 Ratatoskr 接管，Lucky 规则先停用；用户在界面删除了固件端口转发的 5 行，随后的 `restart_firewall` 和一次路由器重启都已观察通过；重启后公网 IP 和 5 个端口都变了，端口同步、跟随 DNAT、Gist、Bark 和外网连通全部通过；22:37 卸载 Lucky，删除旧回调和状态目录；登录后的真实页面已由用户截图确认（深色、中文，规则、DNAT 和目标状态正常），截图里 DS 过时的「目标无法连接」已在 v0.1.3 修正）

## v1 发布

- [x] T6.1 README（中文 + 英文）、CHANGELOG、`release-notes/v0.1.0.md`
- [x] T6.2 发布流水线 `.github/workflows/release.yml`：tag → 测试 → 打包 → 容器安装测试 → SHA256SUMS、.sig、plugin.json、构建来源证明
- [x] T6.2a 生成发布签名密钥：公钥提交到 `packaging/keys/`，私钥存为 Actions secret `RATATOSKR_SIGNING_KEY`（步骤见 `packaging/keys/README.md`）
- [x] T6.3 创建 GitHub 仓库、推送、发布 v1（2026-12-02：仓库已公开，v0.1.0 已发布，签名和构建来源证明已验证，路由器已装上发布包）
