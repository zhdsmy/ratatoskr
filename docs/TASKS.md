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

# 二期任务拆解

二期 = 「开放」（PLAN §1、§4.6、§4.7）。M6、M7a、M7b、M8 一起在 v0.2.0 交付。

## 二期的实现决策

- 配置新字段都带默认值，`schema` 仍是 1：`notify`（全局通知）、`apps`（应用连接）、规则的 `note` 和 `notify`、Bark 的 `copy` 和 `icon`、`app` 动作。
- 连接的暂停状态是运行状态，存在 `state.json`，不写配置。
- DSM 的 HTTPS 不走 ureq：ureq 3.5 的 `TlsConfig` 不能换证书校验器，也不能让校验域名和连接地址不同。DSM 适配器用 rustls 直接建连接，自带一个只发短请求的 HTTP/1.0 客户端。
- 2026-12-03 预研（只读或同值写入）：Plex `/myplex/account` 不含账号令牌；qBittorrent 免登录同值写入返回 200；DSM `SYNO.API.Auth` 最高 v7，BT 设置接口要求 JSON 格式的参数；DSM 5001 端口是公共 CA 签发的域名证书。

## M6 通知

- [x] T7.1 配置：`notify` 全局设置（渠道、事件开关、中断阈值、每种事件的模板）、规则 `note` 和 `notify`、Bark `copy` 和 `icon`；校验
- [x] T7.2 事件判定：映射更新、联动失败（离线类第一次不发）、STUN 中断、STUN 恢复；去重键存 `state.json`
- [x] T7.3 发送队列线程：重试、日志；`notify` 动作失败不再让事件失败
- [x] T7.4 模板：`{{note}}` `{{down_for}}` `{{error}}`；Webhook 正文按 JSON 字符串转义
- [x] T7.5 RPC `test_channel`；`load` 返回默认模板
- [x] T7.6 页面：「通知」页（渠道 + 全局通知 + 发送测试）、规则备注和通知开关

## M7a 应用连接

- [x] T8.1 配置：`apps`（qBittorrent、Plex）、`app` 动作；秘密路径；监听/发布校验；一个连接只服务一条启用的规则
- [x] T8.2 适配器：qBittorrent（账号密码或白名单）、Plex（可选令牌）；读取 → 写入 → 回读；错误分类
- [x] T8.3 连接暂停：认证失败后暂停，「检查连接」通过或修改连接后恢复
- [x] T8.4 RPC `app_check`：只读检查，结果是代码加参数
- [x] T8.5 页面：「应用」页（连接卡片、编号步骤引导、检查结果、权限说明、删除时的撤销步骤）、从连接创建规则、`app` 动作编辑、规则编辑的「高级」

## M7b Download Station

- [x] T9.1 rustls 直连的 HTTPS 客户端：证书域名校验或固定公钥指纹
- [x] T9.2 DSM 适配器：POST 登录、BT 读写、登出；错误码分类；会话 ID 不进日志
- [x] T9.3 页面：DS 引导、证书确认

## M8 对账与迁移

- [x] T10.1 对账：按连接的间隔，在动作队列里执行；监听类先连 TCP；不一致时跑 `drift` 事件
- [x] T10.2 文档：README、CHANGELOG、`docs/dev/ui-rpc.md`、softcenter-design 的引导模式
- [x] T10.3 发布 v0.2.0，装到个人路由器；下游设置和迁移由用户按引导操作后再做

## M9 令牌接入

用令牌代替账号密码和白名单：qBittorrent 用 API 密钥，Plex 关联 plex.tv。Download Station 没有令牌接口，继续用专用账号。

- [x] T11.1 qBittorrent：`api_key` 字段，`Authorization: Bearer` 访问，不登录；`api_key` 和 `bad_key` 检查代码
- [x] T11.2 Plex：`device_key` 字段；Ed25519 设备密钥、PIN 关联、令牌续期、从 plex.tv resources 取服务器令牌；令牌只在内存；PMS 401 时重取一次
- [x] T11.3 RPC `plex_link`；异步结果文件可以写带 `data` 的 `running` 进度
- [x] T11.4 页面：认证方式选择、关联面板、按认证方式的权限说明和撤销步骤
- [x] T11.5 发布，装到个人路由器；qBittorrent 换成 API 密钥、Plex 关联后检查连接
- [x] T11.6 Gist 动作的秘密字段 `secret`，内容用 `{{secret}}` 引用；发布 0.3.1，个人路由器的 Snell Gist 从 NAS 脚本迁到内置动作

## M10 审查修复

- [x] T12.1 0.3.1 审查的修复：未完成的映射在重启后重跑、DNAT 转发按入口网卡、状态文件并发写、按连接对账、STUN 端点去重、页面请求截止时间；发布 0.3.2，装到个人路由器

## M11 保存影响

- [x] T13.1 保存前列出会重启 STUN 会话的已保存规则；`save` 返回启动的会话，状态带会话编号；保存后逐条报告公网地址变没变；WAN 网卡设置保存即生效
- [ ] T13.2 发布，装到个人路由器，改一条规则的 STUN 设置看提示和结果

## M12 流程编排（PLAN §4.8，0.4.0）

- [x] T14.1 配置 schema 2：`steps`、`stage`、通知步骤（默认渠道、默认成功模板）、规则失败分支（跟随全局、指定渠道、关闭）；全局「默认渠道」「默认成功模板」，去掉「映射更新」；schema 1 一次性转换
- [x] T14.2 流水线：按阶段执行；通知步骤只在全部成功时发送，在流程里同步发送；事件记录带 `stage` 和 DNAT 步骤结果
- [x] T14.3 通知：变量和模板统一；谁报失败谁报恢复，同渠道并入通知步骤；STUN 恢复同理；重试成功的标题
- [x] T14.4 页面：按阶段分组的添加菜单（应用按连接列出，自定义步骤选 HTTP、SSH、脚本和阶段）、通知步骤、失败分支、通知页、静态流程图（编辑器可编辑、规则列表只读）
- [x] T14.5 文档、发布 0.4.0；备份配置后装到个人路由器，核对 5 条规则的转换结果（路由器没有单独装 0.4.0，直接装了 0.4.1，转换相同）

## M13 回放与动画（PLAN §4.8「流程图」，0.4.1）

- [x] T15.1 回放：页面打开期间的新事件自动回放一次；上次执行和回放按钮；标题、进度、停止
- [x] T15.2 动效：待命时 STUN 段流动，执行、中断、停用状态；动效开关、减少动态效果、页面不可见时暂停；实测 JS 和 CSS 体积
- [x] T15.3 发布 0.4.1，装到个人路由器

## M14 静态执行记录（PLAN §4.8「执行记录」，0.5.0）

- [x] T16.1 删除流程图、动效、回放和步骤状态点；页面不读写 `ratatoskr.motion`
- [x] T16.2 共用的执行结论：页头状态、概览的健康项和每条规则状态；完整可复制的地址、「上次映射」、TCP 目标核对
- [x] T16.3 规则页的执行记录：原位展开、焦点、「更早记录」按需读取；概览「查看记录」跳转并聚焦
- [x] T16.4 编辑器按任务排列；「执行一次」先确认；「保存并执行」要求保存、重新加载和回读都成功，再等新映射；保存被拒时展开出错的部分并聚焦第一个出错的字段
- [x] T16.5 第一、二轮审查的页面修复：配置版本冲突（不透明版本、排队的保存不换版本）、离开时保护草稿、检查和测试结果绑定保存的版本、SSH 两步信任、从文件导入私钥、结构化的启用和停用结果；状态快照按确认的守护进程启动和序号排序；默认渠道收窄的影响预检；Lucky 脚本按需导入和查看；结构化的步骤和送达结果；写入超时显示「结果未确认」
- [x] T16.5a 第三轮审查的修复：测试只跑用户确认的配置版本；秘密按来源绑定，秘密头用 `keep`/`fresh` 说明；脚本原文不随 `load` 返回；服务器按端点判重（STUN 3478、保活 80）；`follow` 切换检查遮挡；通知先落盘再发送、渠道目标代次；自定义 Webhook 测试先警告；状态失联时不能「重新应用」；确认框在提示之上；图标字重识别别名导入
- [x] T16.5b 第四轮审查的本地修复。安装接管保留原备份与转换令牌，卸载按阶段报告残留。停用时重试注册清理任务，清理每目录按实际删除数限额，区分看门狗未注册和无法确认。TCP 保活限制未完成的解析线程并按轮次截止。转发确认复查目标代次和回读，明确遮蔽撤销旧确认。流程终态持久化，固定转发复核绑定原步骤和收件人，旧应用认证结果随重载失效。系统通知按事故、收件目标和投递编号结算，连续中断保留未结回执，步骤中断后只按剩余次数补发。页面区分脚本草稿与只读参考，秘密头改名不依赖位置，空白 Webhook 正文走默认 JSON，按渠道统计投递，校正遮蔽样例并检查图标语法树。
- [x] T16.6 0.5.0 没有单独发布：12-17 用本地构建装到个人路由器，改动随 0.5.1 发布

## M15 内存修复（0.5.1、0.5.2）

- [x] T17.1 发布包改由 `rust-lld` 链接 Rust 自带的 musl（mallocng），zig 只编译 ring 的 C 代码；构建脚本用链接映射检查 malloc 的来源
- [ ] T17.2 发布 0.5.1，装到个人路由器，观察守护进程内存 24 小时（0.5.1 12-19 09:40 装好，10:03 常驻内存 2.8 MB、没有用交换区，10:12 路由器重启中断观察；改为观察 0.5.2，10:48 为 2.4 MB）
- [x] T17.3 `nvram` 失败不再当作「没有 WAN 接口」：守护进程沿用原接口并记一次警告，`doctor`、`nat-check` 和离线 `fw-apply` 报出 `nvram` 的错误
- [x] T17.4 库代码不再改进程级的日志去向：守护进程入口设置日志文件，配置转换的几行直接写入服务日志；并行测试不再写进别的测试的目录
- [x] T17.5 规则编辑器：自定义步骤的类型和阶段只在阶段名放得下时并排；下拉框不再超出所在的列
- [x] T17.6 发布 0.5.2（T17.3–T17.5），12-19 10:46 装到个人路由器：端口和事件不变，外网 TCP 4/4 和 UDP 计数器核对通过

## M16 易用性重构（PLAN §4.9）

目标用户是不懂网络的人。配置格式、接口字段和后台行为不变。

基线：

- [x] T18.1 `lan_hosts`：只读的设备列表接口（ARP 表、DHCP 租约、保留地址、设备名）；预览里的假设备和新装状态
- [x] T18.2 公共的折叠组件 `Advanced`；设备选择、添加规则向导和首次使用引导的接口；字典、测试和截图清单按页面分区

首页、规则编辑器和外壳：

- [x] T18.3 标签页从 6 个变成 5 个，「规则」并入「概览」；从别处打开规则或记录时，先问未保存的修改
- [x] T18.4 一句话结论和待处理清单（`homeState()`），每条有下一步；「运行详情」折叠，整体有问题时自动展开
- [x] T18.5 规则编辑器：常用设置在前，转发三选一，步骤按「切换转发前」「切换转发后」分组，其余折叠；新规则默认启用、默认转发到固定端口

添加规则、设备选择、应用和诊断：

- [x] T18.6 添加规则向导：按用途选，只问必须问的；从 Lucky 导入和空白规则是次要入口
- [x] T18.7 首次使用引导：检测网络、添加第一条规则、启用插件
- [x] T18.8 从设备列表里选设备，手动填 IP 仍然可用
- [x] T18.9 网络检测给出能不能穿透的结论，TCP 和 UDP 分开；环境检查先汇总再列问题
- [x] T18.10 应用页的白话文案和折叠；检查连接、关联 Plex、信任证书的逻辑由应用页和向导共用

通知、设置、公共消息、后台文案和文档：

- [x] T18.11 通知页：「通知方式」和「什么时候通知」两张卡；第一个通知方式自动成为默认；通知内容折叠
- [x] T18.12 设置页：每一项写明用途；有密钥以后才出现信任 SSH 主机的表单
- [x] T18.13 公共消息：报错、校验、送达结果、保存和重启的提示都写「发生了什么，怎么办」
- [x] T18.14 后台直接给用户看的文字、默认通知模板、安装和卸载提示、软件中心里的插件说明按 §4.9 的用词改写
- [x] T18.15 README、PLAN §4.9、CHANGELOG

收尾：

- [~] T18.16 三部分合并后，对照成品核对文档和截图，跑全部检查：除页面 JS 的体积上限外都通过。JS 860,506 字节，上限 850,000（写在 `web/build.mjs`、`packaging/build.sh`、`web/test/mount.test.mjs` 三处）；上限定下来之前不能打包
- [ ] T18.17 发布，装到个人路由器
