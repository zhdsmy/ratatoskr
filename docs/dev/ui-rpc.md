# 页面接口契约（ui-rpc）

页面和路由器之间只有这一种调用方式。数据结构以 Rust 源码为准，本页只写调用方式和每个目标的输入输出。

## 1. 一次调用

1. 页面生成 `rid`：12 个 `[a-z0-9]` 随机字符。
2. 有输入时，先把输入 JSON 上传为 `ratatoskr_rpc_<rid>.req`：

   ```js
   const form = new FormData();
   form.append(name, new Blob([json], { type: "text/plain" }), name);
   fetch("/_upload", { method: "POST", body: form, headers: { "X-Requested-With": "XMLHttpRequest" } });
   ```

   文件落在 `/tmp/upload/`（tmpfs）。桥接脚本读取后立即删除。输入不走 dbus 字段，因为 dbus 会落盘。
   上传了却没有被读取的文件（页面在 POST 前关闭等）会留下：守护进程每 30 秒、看门狗、`disable`、`stop` 和卸载时删除超过 2 分钟的 `ratatoskr_rpc_<rid>.req` 和运行目录里超过 1 分钟的 `rpc_<rid>.in`（`rid` 是 10 到 16 个 `[a-z0-9]`，只删普通文件，不跟随符号链接）。`ratatoskrctl prune-rpc` 手动执行同样的清理。每轮每个目录最多成功删除 512 个过期文件。目录、符号链接、名称不符和未到期的条目不占额度。安装完成后注册每 5 分钟一次的清理任务，注册失败时安装命令报错，已装文件保留。停用状态下执行 `start`、清理维护或再次停用都会重试注册，不启动守护进程。
3. `POST /_api/`，`Content-Type: application/x-www-form-urlencoded; charset=UTF-8`，正文是 JSON：

   ```json
   {"id": 123456789, "method": "ratatoskr_config.sh", "params": ["rpc:<rid>:<target>:<s|a>:<zh|en>"], "fields": {}}
   ```

   `s` 表示同步：POST 在结果写完后才返回。`a` 表示异步：POST 立即返回，结果文件先写成 `running`。
   回复是 `{"result": <id>}` 之类的确认，不含结果。回复是 HTML 或 `{"result": -403}`（数字或字符串）表示登录已过期。
4. `GET /_temp/ratatoskr_rpc_<rid>.json`（`cache: "no-store"`）读结果。异步调用每秒读一次，直到 `state` 不是 `running`；超过截止时间按超时处理。
   文件缺失、读到一半或 HTTP 非 200 都按「还没有」处理，继续等。

结果信封：

```json
{"v": 1, "rid": "…", "target": "…", "state": "done", "data": { … }}
{"v": 1, "rid": "…", "target": "…", "state": "error", "error": {"message": "中文说明", "code": "bad_request"}}
{"v": 1, "rid": "…", "target": "…", "state": "running"}
{"v": 1, "rid": "…", "target": "…", "state": "running", "data": { … }}
```

带 `data` 的 `running` 是异步调用在结果之前报告的进度，目前只有 `plex_link` 使用。页面读到后更新显示，继续等结果。

`error.message` 来自后端，是中文。后端产生的其他说明文字也只有中文（`Check.detail`、`NatReport.summary`、`StepResult.message`、规则的 `error` 和 `keepalive` 等），因为路由器上的消息统一用中文；`--lang` 目前不改变它们，页面原样显示。结果文件 10 分钟后被清理。

`error.code` 是稳定的错误代码，页面按代码翻译；没有代码时省略这个字段，页面显示 `message`。代码的来源：

- 桥接脚本：`bridge_bad_request`（请求格式不对，或输入文件是符号链接）、`bridge_backend_missing`、`bridge_crashed`、`bridge_dbus`（dbus 写入失败或回读不一致）、`bridge_io`（输入文件无法移出上传目录或无法打开；输入文件已删除）、`bridge_maintenance`（安装或卸载正在进行，见 §3「安装期间」）、`bridge_busy`（`enable` 或 `disable` 等了 30 秒仍拿不到生命周期锁：另一个启动、停止、看门狗或安装步骤还在进行）。
- 输入：`too_large`（输入超过 1 MiB）、`bad_request`（不是 UTF-8、不是 JSON、未知目标、多出的字段、字段类型不对）。每个目标的输入按 §3 的类型严格解析，多一个字段也拒绝。
- 调用守护进程（`status`、`probe`、`resync`、`fw_apply` 等）：见 §10。
- 各目标自己的代码：写在该目标的小节里。找不到对象时是 `no_rule`、`no_step`、`no_channel`、`no_app`。

## 2. 状态文件

守护进程运行时维护 `/_temp/ratatoskr_status.json`，内容和 `status` 目标的 `data.status` 相同（`crates/ratatoskr-core/src/daemon.rs` 的 `Status`）。映射、DNAT、流程开始和结束、每 30 秒的自检都会刷新它。守护进程正常退出时删除它；进程崩溃时它会留下，所以页面每 30 秒和每次操作后调用一次 `status` 确认守护进程还在运行。

守护进程启动时先打开控制套接字，再读 WAN、启动会话和应用 DNAT。这段时间 `Status.phase` 是 `starting`，守护进程只应答 `ping`、`status` 和 `stop`，其他请求返回 `starting`；停止期间同样返回 `stopping`。`boot_id` 每次启动都不同：页面看到它变了，说明守护进程重启过。

`snapshot_seq` 在同一个 `boot_id` 内随每次快照递增（从 1 开始）。页面用 `(boot_id, snapshot_seq)` 判断快照新旧：`boot_id` 相同时，`snapshot_seq` 不大于已显示的快照就丢弃，不让较早的回复覆盖较新的显示；`boot_id` 变了就接受新快照。

## 3. 目标

| 目标 | 模式 | 输入 | `data` |
|---|---|---|---|
| `load` | s | 无 | 见下文 |
| `status` | s | 无 | `{"running": false}` 或 `{"running": true, "status": Status}`。只有确认守护进程没有运行（§10 的 `not_running`）时才返回 `running: false`；状态不明（权限、超时、进程在但套接字不应答）时返回错误 |
| `save` | s | `{"config": Config, "clear": [秘密路径], "fresh": [实体路径], "keep": [秘密头路径], "renamed": [改名后的秘密头路径], "base_version": string}`，`clear`、`fresh`、`keep`、`renamed` 可省略，`base_version` 必填 | 见下文 |
| `enable` | s | 无 | 见下文「`enable` 和 `disable`」（桥接脚本处理：设置 `ratatoskr_enable=1`、加看门狗并启动守护进程） |
| `disable` | s | 无 | 见下文「`enable` 和 `disable`」（停止守护进程、删除看门狗和 DNAT 链） |
| `probe` | s | `{"rule": id}` | `null` |
| `resync` | s | `{"rule": id}` | `null`。规则没有会话时返回 `no_rule`，没有当前有效映射时返回 `no_mapping`，任务无法排队时返回 `queue_failed` |
| `fw_apply` | s | 无 | `null` |
| `logs` | s | `{"lines": n}`（默认 200，最多 2000） | `{"lines": [string]}` |
| `events` | s | `{"rule": id}` | `{"events": [EventRecord]}`，最新的在前。状态文件读不出时返回 `state_unreadable` |
| `test_step` | a | `{"rule": id, "step": id, "config_version": string}` | `StepResult`，或版本冲突的回复，见下文 |
| `inspect_step` | s | `{"rule": id, "step": id}` | `{"script": string, "review": bool, "config_version": string}`：脚本步骤的脚本原文，已知的已存秘密替换为 `***`。这是页面读到脚本原文的唯一途径，见 §3「`load`」。不是脚本步骤时返回 `bad_request`，步骤不存在时返回 `no_step` |
| `doctor` | a | 无 | `[Check]` |
| `nat_check` | a | `{"proto": "udp" \| "tcp", "port": n}`（都可省略；`port` 为 0 或省略表示随机端口） | `NatReport`，见下文 |
| `lan_hosts` | s | 无 | `{"hosts": [LanHost]}`，见下文。只读 |
| `ssh_keygen` | s | `{"force": bool}` | `{"pubkey": string}` |
| `ssh_import` | s | `{"key_b64": base64}` 或 `{"key": 私钥文本}`，二选一 | `{"pubkey": string}`，见下文 |
| `ssh_trust` | a | `{"target": "user@host", "port": n, "fingerprint": "SHA256:…"}`（`port` 默认 22；`fingerprint` 省略时只读取主机密钥） | 见下文 |
| `import_lucky` | a | `{"url": string, "token": string}` 或 `{"json": 导出文本}`，都可另带 `"include_scripts": bool`（默认 false） | 见下文 |
| `test_channel` | a | `{"channel": id, "config_version": string}` | `{"sent": true, "message": string}`，或版本冲突的回复，见下文「`test_channel`」。用页面确认的那份已保存配置发一条测试通知：标题以「【测试】」开头，默认 JSON 正文带 `"is_test": true`，模板变量 `{{is_test}}` 为 `true`，Webhook 另带请求头 `X-Ratatoskr-Test: 1` |
| `app_check` | a | `{"app": id}` | `AppCheck`，见下文。只读，用已保存的配置 |
| `plex_link` | a | `{"app": id}` | 见下文 |
| `ui` | s | `{"lang": "zh-CN" \| "en", "mode": "dark" \| "light" \| "system"}` | 同输入 |

`probe`、`resync`、`fw_apply`、`test_step` 需要守护进程在运行，否则返回错误「后台服务没有运行」（`not_running`）。`test_step`、`test_channel`、`app_check`、`plex_link` 只读取已保存的配置：页面在测试或关联前先保存。`test_step` 和 `test_channel` 还要带上页面确认时的 `config_version`，只按这一版配置执行，见下文「`test_step`」。`test_channel` 不经过守护进程，守护进程没有运行时也能用。

### `load`

```json
{
  "config": Config,              // 秘密字段和所有脚本的文本已清空
  "config_version": "7-3f9a0c…",  // 配置文件的版本，见下文
  "secrets": ["channels/bark/key", "rules/qb/steps/gist/token", "…"],
  "redacted": ["rules/qb-tcp/steps/lucky-script/script"],
  "scripts": [{"path": "rules/qb-tcp/steps/lucky-script/script", "size": 812, "review": true}],
  "enabled": true,
  "running": true,
  "version": "0.5.0",
  "wan": "ppp0",
  "auto_wan": "ppp0",
  "ssh_pubkey": "ssh-ed25519 AAAA… ratatoskr@…" | null,
  "ui": {"lang": "" | "zh-CN" | "en", "mode": "" | "dark" | "light" | "system"},
  "lan_ip": "192.168.1.1" | "",
  "defaults": {
    "stun_servers": [...],
    "keepalive_hosts": [...],
    "templates": {"success": {"title", "body"}, "failure": {…}, "down": {…}, "up": {…}},
    "app_interval": {"qbittorrent": 600, "plex": 600, "downloadstation": 1800}
  },
  "template_vars": {"notify": [...], "url": [...], "text": [...], "gist": [...], "shell": [...]}
}
```

`config_version` 是不透明的版本号，页面只用来比较，不解析。它记在配置目录的 `config.rev`（0600，和 `config.json` 放在一起）里：`<计数>-<16 位随机十六进制>`，文件不存在时是 `"none"`。每次写入（`save`、`plex_link`、`import_lucky`、schema 1 的转换）都换一个新版本，内容和之前完全相同也换；版本不由内容算出，也不透露秘密。安装失败回滚时，`config.json` 和 `config.rev` 一起恢复成安装前的样子，版本也回到安装前（见「安装期间」）。`config.rev` 另记文件的 SHA-256：配置被别的方式改过（和记录不符）或没有记录时，下一次读取先生成新版本。`config` 和 `config_version` 来自同一次读取。

脚本可能内嵌令牌或密码，所以脚本原文不随 `load` 返回：

- `config` 里所有脚本步骤的 `script` 都是空字符串，不管 `review` 是什么；用户确认（`review` 改为 false）之后也一样。
- `scripts` 列出每个脚本步骤：`path` 是 `rules/<规则 id>/steps/<步骤 id>/script`，`size` 是已存脚本的字节数（0 表示没有脚本），`review` 是步骤的 `review`。
- `redacted` 列出所有有内容（`size` 大于 0）的脚本路径。
- 用户主动查看脚本时，`inspect_step` 返回只读参考。配置内所有非空秘密按 UTF-8 字节数从长到短替换成 `***`，包括 1 至 3 字节的值。未登记的内嵌凭据可能仍可见。回复的配置版本必须匹配，期间编辑、切换或关闭步骤会使迟到回复失效。保存及保存后测试使用编辑框草稿，展示用掩码不会写回脚本。
- 保存时脚本留空提交表示保留已存的原文。要清空，把脚本路径放进 `save` 的 `clear`；`fresh` 里的步骤不继承原文。

`wan` 是实际使用的 WAN 接口：配置了 `general.wan_interface` 就是它，否则是自动检测的结果。`auto_wan` 总是自动检测的结果，页面用它显示「自动识别（当前 ppp0）」。读不了 nvram 时，自动检测的结果和 `lan_ip` 为空字符串，诊断里有原因。

`lan_ip` 是路由器的局域网地址（nvram `lan_ipaddr`），引导文字用它。`defaults.templates` 是内置模板：配置里的模板为空时用它们，页面用它们做占位和「恢复默认」。

`ui` 为空字符串表示用户还没选过：语言默认 zh-CN，外观默认跟随系统。`running` 表示守护进程在控制套接字上应答了 `ping`（启动或停止期间也算）。

### `enable` 和 `disable`

桥接脚本自己处理，回复说明每一部分的结果：

```json
{"enabled": true, "running": true, "daemon": "running", "watchdog": true, "ok": true}
{"enabled": false, "running": false, "daemon": "stopped", "watchdog": false, "fw_cleared": true, "ok": true}
{"enabled": false, "running": false, "daemon": "stopped", "watchdog": false, "fw_cleared": false, "ok": false, "code": "fw_clear_failed"}
```

- `daemon` 来自 `ratatoskrctl ping`：`running`（运行中，包括忙得暂时不应答 `ping` 的退出码 5）、`starting`（启动或停止中）、`stopped`（确认没有运行）、`unknown`（不应答、权限或协议错误，无法判断）。`running` 只在 `daemon` 为 `running` 时为 true。
- `watchdog` 按最后一次 `cru l` 回读，已注册为 `true`，确认未注册为 `false`，查询失败为 `null`。首次检查或最终回读失败都使 `ok` 为 `false`。
- `fw_cleared`（只有 `disable`）：`ratatoskrctl fw-clear` 成功并回读确认链和跳转都已删除。
- `ok` 为 false 时，`code` 是第一个失败的部分：`enable` 为 `watchdog_failed`、`start_failed`；`disable` 为 `watchdog_failed`、`backend_missing`（没有 ratatoskrctl）、`stop_failed`（守护进程没有确认停止）、`fw_clear_failed`、`prune_failed`（清理任务未注册）。这时 `enabled` 已经写入，其余字段说明实际状态，页面按代码提示。
- dbus 写入失败或回读不一致时整个请求返回错误 `bridge_dbus`，什么也不做。
- 两者都在生命周期锁（运行目录下的 `lifecycle.lock`）里执行，和 `start`、`stop`、`restart`、看门狗、`start_nat`、安装、卸载互斥。30 秒内拿不到锁时返回错误 `bridge_busy`，什么也不做。拿到锁后再检查一次是否在安装或卸载，是就返回 `bridge_maintenance`。`disable` 在锁里确认守护进程已停止、DNAT 已清除、看门狗已删除后才回复，并清理残留的页面请求文件。

### 安装期间

`install.sh` 和卸载脚本运行时持有运行目录下的 `install.lock`（目录，`owner` 文件记录 `pid`、`kind`、`started`、`start_time`、`stage`、`token`、`backup`）。这期间：

- 只读目标 `load`、`status`、`logs`、`events`、`doctor` 照常执行；其他目标（包括 `enable`、`disable`、`save`、`test_step`、`inspect_step`）返回 `bridge_maintenance`，页面提示「正在安装或卸载，请稍后再试」。
- 写配置的地方（`save`、`plex_link`、`import_lucky`、守护进程启动时的 schema 1 转换）在配置锁里检查这个锁，在安装期间返回 `bridge_maintenance`，不写入。安装脚本自己启动的新守护进程可以做转换，`config.rev` 记下转换来自哪次安装（`by: "migrate"` 和安装锁的令牌）。
- `start`（S99）和看门狗不启动守护进程；`start_nat`（N99）留给安装脚本在结束时执行；`stop`、`restart` 命令返回 1。
- 锁的持有者已经退出（PID 不在、启动时间不同或不是安装脚本）时，锁算作残留：下一次安装或卸载接管它。残留锁记录的备份完整（`complete`）且上次安装已改过文件时，安装先用这份备份恢复，再继续。接管时同时查找移走的旧锁。只有新锁保存了备份位置和原转换令牌，才清理旧锁。接管过程中退出、生命周期锁超时或任一恢复阶段失败，后续安装仍先恢复，卸载拒绝继续。退出清理只处置本次创建且可丢弃的暂存目录。借用的旧备份在确认恢复并写下恢复结果后才删除。

安装顺序：先拿安装锁，再拿生命周期锁（等正在进行的启停、看门狗和 `start_nat` 结束），然后等页面请求结束，最后在配置锁里备份配置（`config.json`、`config.rev`、已有的 `config.v1*.json` 列表和 SHA-256）。

安装失败回滚时：

- 配置只在两种情况下恢复：和备份相同；或者只被这次安装的转换改过（`config.rev` 的 `by` 是 `migrate`、令牌是这次安装的、转换前的 SHA-256 等于备份）。这时 `config.json` 和 `config.rev` 恢复成备份，这次转换留下的 `config.v1*.json` 删除。
- 配置在备份后被别人改过时保留现状，把备份另存为同目录的 `config.json.pre-upgrade.<时间>`（0600，同一秒再加 `.N`），日志写明两个文件，回滚继续。
- 安装前在运行的守护进程要重新应答 `ping`（10 秒内）。它没有回来，或文件、dbus、配置有一项没有恢复，回滚算失败：备份保留，安装锁标记为 `rollback_failed` 并指向备份。下一次安装先用这份备份恢复；卸载在它解决之前拒绝执行，提示备份位置。

卸载先核对未完成的恢复，等页面请求和生命周期锁。停止守护进程或清除 DNAT 失败时，在批量删除前中止。进入删除阶段后逐项检查计划任务、文件和 dbus 键，已删除项不会还原。此阶段有残留会报错并保留最后三个工具。最后依次删除 `ratatoskrctl`、`ratatoskr_config.sh`、`uninstall_ratatoskr.sh`，哪一步失败就留下该项和后续项，已删工具不会恢复。卸载保留配置目录。

### `save`

回复有三种：

```json
{"saved": false, "conflict": true, "code": "config_conflict" | "version_required", "config_version": "当前版本"}
{"saved": false, "issues": [Issue], "config_version": "当前版本"}
{"saved": true, "config_version": "新版本", "reloaded": true | false | "错误说明", "restarted": [Started], "reload_code": "timeout"}
```

- **版本检查**：页面必须提交 `load` 时拿到的 `base_version`。后端在配置锁里比较它和当前的版本（转换旧配置之前）：没有提交时返回 `version_required`，不同时返回 `config_conflict`，都不写入。页面提示「配置已在别处修改」，重新 `load` 后让用户再改。命令行和内部的写入不经过这一步。
- 任何写入都会改变版本：`save`、`plex_link` 写入设备密钥、`import_lucky`、schema 1 的转换，内容没变也换新版本。保存成功后，页面用回复里的 `config_version` 做下一次的 `base_version`。
- `issues` 见 §5。页面提交了非空的 Plex `device_key` 时返回 `{"path": "apps.N.device_key", "code": "read_only"}`，不写入。留空的秘密字段不能沿用旧值时返回 `secret_reenter`；留空的秘密头没有说明要保留还是新建时返回 `secret_ambiguous`，见 §4。
- `clear`、`fresh`、`keep`、`renamed` 说明留空的秘密字段和脚本怎么处理：`clear` 是用户有意清空的秘密路径和脚本路径；`fresh` 是这次新建的实体和秘密头行；`keep` 是载入时带有已存值、提交时留空、要保留原值的秘密头行。`renamed` 标记已存行改名后留空的路径。详见 §4。
- `reloaded`：`true` 表示守护进程已重新加载；`false` 表示守护进程没有运行；字符串是重新加载失败的说明，这时 `reload_code` 是 §10 的错误代码（只在失败时出现）。
- `restarted` 列出这次保存启动的 STUN 会话，包括设置变了的、刚启用的和新规则：`{"id": 规则 id, "session": n, "saved": "1.2.3.4:5678" | null, "seq": n}`。`saved` 是保存前已存的映射，没有时为 `null`。`seq` 是重新加载时最新的事件编号，这个会话之后产生的事件 `seq` 都更大。`reloaded` 不是 `true` 时它是空数组。

状态里每条规则的 `session` 是当前会话的编号，每次启动会话都会变大，没有会话时为 0。页面等到某条规则的 `session` 不小于回复里的值、`phase` 是 `mapped` 时，比较 `current` 和 `saved`：不同表示守护进程会执行规则的流程。相同表示公网地址没变，但流程仍可能执行：上一次流程没有完成（包括守护进程重启前中断的、确认作废后要重新同步的）、失败重试到时间了。实际决定看 `trigger`，见 §8「状态」：`same` 才表示不执行、不推送。

页面判断哪些已保存的规则会重启时，按 `daemon.rs` 的 `SessionKey` 比较；`web/src/core/config.ts` 的 `sessionKey` 是它的副本，两边要一起改。

修改 `follow` 规则的 DNAT 目标主机、协议、本地端口或同步步骤（包括同步步骤所用连接的类型和 URL、请求或命令的内容）后，之前确认的端口作废：重新加载时守护进程删除这条规则的 DNAT，用当前映射重新执行流程，同步成功后再写入新的 DNAT。守护进程启动时做同样的检查，所以守护进程停止期间改过的配置也算；没有记录确认对象的旧确认一律作废，不会自动补签。

### `test_step`

输入是 `{"rule": id, "step": id, "config_version": string}`，多出字段返回 `bad_request`。`config_version` 是用户确认测试时页面持有的版本：

- 直接测试已保存的步骤：确认框里显示的那一版，也就是用户确认的内容。
- 「保存并测试」和「保存后等映射再测试」：那次 `save` 回复里的 `config_version`，不能用保存前的版本。

后端只执行页面确认的那一版配置：

1. 后端在配置锁里比较 `config_version` 和当前版本。没有带版本时是 `version_required`，版本不同时是 `config_conflict`。这两种情况都不调用守护进程，也不发任何外部请求。
2. 版本相同时，后端在同一把锁里读出配置文件，把它的 SHA-256 发给守护进程（§10 的 `test-step`）。
3. 守护进程入队前检查：配置文件已不是这一份时是 `config_conflict`；文件是这一份、但守护进程还没加载它时返回错误 `config_stale`。
4. 流程线程取出测试时再检查一次：守护进程已加载的配置和磁盘上的文件都必须仍是这一份，否则是 `config_conflict`，不执行。

版本冲突（第 1 步，以及守护进程在第 3、4 步发现的 `config_conflict`）不是错误，回复是：

```json
{"tested": false, "conflict": true, "code": "version_required" | "config_conflict", "config_version": "当前版本"}
```

页面提示配置已在别处修改，重新 `load`，让用户在新内容上重新确认；确认框里的旧快照不能再提交。不带版本的旧页面总是得到 `version_required`。

执行：守护进程在这条规则自己的流程线程上执行，所以和这条规则的流程、`resync` 以及其他测试不会同时进行。只试一次（步骤的 `retries` 不生效），用守护进程已加载的配置和当前映射，和流程走同一段代码（`pipeline::test_step`）。事件类型是 `test`，通知步骤的标题以「【测试】」开头，JSON 正文带 `"is_test": true`，Webhook 另带请求头 `X-Ratatoskr-Test: 1`。空或纯空白的 Webhook 正文都用默认 JSON。非空自定义正文缺少 `{{is_test}}` 时，渠道测试、步骤测试和保存后测试均先提示，取消不会发送。后端最多等 900 秒。

守护进程的检查顺序：`config_conflict`、`config_stale`、`no_rule`、`no_step`、`needs_review`、`disabled`、`not_running`、`busy`、`no_mapping`、`busy`（已有测试）；流程线程取出测试时再查 `config_conflict` 和 `no_mapping`。`config_conflict` 按上面的冲突回复返回，其他情况不执行时返回错误：

| `code` | 原因 |
|---|---|
| `config_stale` | 配置文件就是页面确认的那一份，但守护进程还没加载它（刚保存，还没重新加载）。页面等重新加载后再试，不必让用户重新确认 |
| `needs_review` | 步骤的 `review` 为 true（例如从 Lucky 导入的脚本）。页面确认并保存后才能测试 |
| `disabled` | 规则或步骤已停用（`enabled` 为 false）。启用并保存后才能测试 |
| `not_running` | 守护进程没有运行，或这条规则的流程线程没有运行、正在停止 |
| `busy` | 守护进程正在执行这条规则的流程（`RuleStatus.busy`），或这条规则已有一个测试在执行。等它结束再测试 |
| `no_mapping` | 会话当前没有有效映射（`RuleStatus.current` 为 `null`）。所有步骤都要当前映射，通知步骤也一样 |
| `timeout` | 900 秒内没有结果 |

拿不到配置锁时返回普通错误（「配置正被别的操作占用，稍后再试：…」）。后端不会用 `0.0.0.0:0` 或已保存的旧映射执行。`StepResult.message` 只是受控的摘要，见 §8「状态」末尾。

### `test_channel`

输入是 `{"channel": id, "config_version": string}`，`config_version` 的取法同 `test_step`。后端在配置锁里比较版本：没有带版本或版本不同时不发送，回复：

```json
{"sent": false, "conflict": true, "code": "version_required" | "config_conflict", "config_version": "当前版本"}
```

版本相同时，后端直接用锁里读出的那份配置发送，不经过守护进程，也不受 `test_step` 的映射、`review` 等限制。成功回复 `{"sent": true, "message": string}`。渠道不存在时返回 `no_channel`；对方没有接受时返回错误，说明已去掉秘密。

### `nat_check`

`NatReport.filtering` 是 `independent`、`address`、`address_port`、`unsupported` 或 `unknown`，`filtering_detail` 是中文说明：

- `unsupported`：没有服务器返回备用地址（OTHER-ADDRESS），或换地址的回复来自预期以外的地址，或回复无法解析。
- `unknown`：本机网络错误，`filtering_detail` 写原因。
- 只接受来自预期地址的回复：普通请求要来自被问的服务器；换地址的请求要来自服务器公布的备用地址，或服务器 IP 加备用端口。
- 同一个服务器在列表里出现两次只问一次。
- TCP 检测用端口 0 时，先占住一个本地端口，所有服务器都从这个端口发出。
- 本机错误（端口被占用、接口不存在）在 `summary` 里写明，不当作网络结论。
- 没有配置 WAN 接口且读不了 nvram 时，不检测，返回错误。

### `lan_hosts`

页面的「选择设备」用它列出局域网里的设备。`LanHost` 是 `{"ip": "192.168.77.10", "name": "nas", "online": true}`。

- 设备来自三处的并集：`/proc/net/arp` 里 LAN 网桥（nvram `lan_ifname`，读不到时按 `br0`）上的完整条目（`online` 为 true）、dnsmasq 租约 `/var/lib/misc/dnsmasq.leases`、nvram `dhcp_staticlist` 的保留地址。只在后两处出现的设备 `online` 为 false。
- `name` 按顺序取第一个非空的：用户在固件里起的名字（nvram `custom_clientlist`）、租约或保留地址的主机名、networkmap 的名称（`/jffs/nmp_cl_json.js`）。都没有时为空字符串。名称去掉控制字符，最长 64 个字符。
- 租约或保留地址记的 MAC 和 ARP 表里占着这个地址的 MAC 不同时，不用它的主机名。
- 只列能当转发目标的地址：私有 IPv4，在 `lan_ipaddr`/`lan_netmask` 的网段内（读不到时不按网段筛），不含路由器自己、网络地址和广播地址。
- 顺序：在线的在前，其次有名称的，再按地址。最多 128 台。回复不含 MAC。
- 从不报错：某个来源读不到就当它是空的，列表为空时页面仍然可以手动填写地址。

### `ssh_keygen` 和 `ssh_import`

- 两者都在 SSH 锁里执行。新密钥先写到同目录的临时文件（0600），`dropbearkey -y` 能读出公钥后才原子替换旧密钥；任何一步失败，旧密钥不变，临时文件删除。
- `ssh_import` 先检查格式（OpenSSH 或 PEM 私钥、dropbear 密钥）和大小（解码后 1 字节到 16 KiB）。页面应读取文件字节，用 `key_b64` 提交；`key` 只为旧页面保留。

### `ssh_trust`

两步：

1. 不带 `fingerprint`：后端用临时目录里的 `known_hosts` 连接一次，读取主机密钥后删除临时目录，不信任任何东西。回复：

   ```json
   {"stage": "probe", "host": "nas.lan", "port": 22, "fingerprints": ["SHA256:…"], "lines": ["nas.lan ssh-ed25519 AAAA…"]}
   ```

   页面显示指纹，请用户和服务器上的指纹核对。
2. 带 `fingerprint`：后端重新读取主机密钥，确认仍有这个指纹后，在 SSH 锁里把这些行原子写入 `known_hosts`（0600，替换同一主机的旧行，保留其他主机），然后用严格主机检查登录一次。回复：

   ```json
   {"stage": "trusted", "host": "nas.lan", "port": 22, "fingerprint": "SHA256:…", "login": true, "error": ""}
   ```

   `login` 为 false 时，主机密钥已记录，`error` 是固定的中文说明（例如「认证失败：对方没有接受密钥」）。指纹不符时返回错误，什么也不写。

`target` 的校验和 SSH 步骤相同（`config::check_ssh_target`）：用户名 `[A-Za-z0-9._-]`，主机名或 IPv4，都不能以 `-` 开头。错误说明不含 dbclient 的原始输出。

### `import_lucky`

```json
{
  "imported": ["qb-tcp"],
  "skipped": [{"name": "规则名", "reason": "中文原因"}],
  "found": 70,
  "over_limit": 6,
  "review": [{"rule": "qb-tcp", "step": "lucky-script"}],
  "scripts_skipped": [{"rule": "plex", "step": "lucky-script"}],
  "reloaded": true | false | {"error": "错误说明", "code": "timeout"}
}
```

- 一次最多导入 64 条。多出的规则逐条列在 `skipped` 里（原因「超过单次导入上限」），`over_limit` 是条数，不会悄悄丢掉。`found` 是读到的规则总数。
- `review` 列出带 Lucky 回调脚本、已作为待复核步骤导入的规则。只有输入带 `"include_scripts": true` 时才导入脚本：脚本原样导入，可能含有令牌或密码，页面提示用户先用 `inspect_step` 读脚本，再确认（`review` 改为 false）。
- `scripts_skipped`（格式同 `review`）列出有回调脚本但这次没有导入脚本的规则（`include_scripts` 为 false，默认）：规则照常导入，脚本留在 Lucky 里，页面提示用户需要时手动补上。
- 导入了规则时，后端写入配置后让守护进程重新加载：`true` 已重新加载，`false` 守护进程没有运行，对象表示重新加载失败（`code` 见 §10）。
- 从 Lucky 接口读取时，所有请求共用 60 秒时限。错误只给分类，不转述 Lucky 的原文，也不含 OpenToken：`lucky_timeout`、`lucky_offline`、`lucky_auth`（HTTP 401/403）、`lucky_rejected`（`ret` 不为 0）、`lucky_http`、`lucky_format`。

### `plex_link`

成功回复：`{"linked": true, "config_version": "新版本", "reloaded": …}`，`reloaded` 的格式同 `import_lucky`。流程见 §8「plex_link 流程」。

关联开始时，后端在配置锁里记下连接的 URL、已有的设备密钥、手动填写的令牌和连接的代次（`config.rev` 里每个连接 id 的代次：删除后重建、换类型或标记为新建时加 1，不会回退），并为这次关联生成一个令牌（存在运行目录）。写入设备密钥前，后端在配置锁里检查：

| `code` | 原因 |
|---|---|
| `link_superseded` | 同一个连接又开始了新的关联，这次的结果作废 |
| `link_conflict` | 连接被删除、删除后重建、换了类型，或连接的 URL、设备密钥、手动令牌变了 |
| `link_expired` | 关联码过期 |
| `invalid_config` | 写入后的配置校验不通过 |
| `bridge_maintenance` | 安装或卸载正在进行 |

配置文件的其他部分变了、这个连接没变时，照常写入。写入设备密钥的同一次写入清空手动令牌。plex.tv 的错误带它自己的 `code`（例如 `unlinked`）。

## 4. 秘密字段

秘密路径的格式：

- `channels/<渠道 id>/key`（Bark）、`channels/<id>/token`（Telegram）、`channels/<id>/url`（Webhook）
- `channels/<id>/headers/<头名称>`，只限 `secret: true` 的头
- `apps/<连接 id>/api_key`、`apps/<连接 id>/password`（qBittorrent）；`apps/<连接 id>/password`（Download Station）；`apps/<连接 id>/token`、`apps/<连接 id>/device_key`（Plex）
- `rules/<规则 id>/steps/<步骤 id>/token`、`rules/<规则 id>/steps/<步骤 id>/secret`（Gist）
- `rules/<规则 id>/steps/<步骤 id>/headers/<头名称>`（HTTP 步骤里 `secret: true` 的头）

页面收到的配置里这些值是空字符串。`secrets` 列出已经保存了值的路径。页面规则：

- 已保存的秘密字段显示为空的密码框，占位文字写「已保存，留空则不变」。
- 用户输入新值就提交新值。留空提交时，后端只在三个条件都满足时保留旧值：路径不在 `clear` 里；它所属的实体不在 `fresh` 里；秘密绑定的对象没变。秘密头另有行规则，见下文「秘密头」。
- 绑定的对象是实体类型加上秘密发往的地方（`config.rs` 的 `slots`）。`origin` 是 URL 的小写 `scheme://host[:port]`，即路径之前的部分：

  | 秘密 | 绑定 |
  |---|---|
  | Bark `key` | `bark`、`origin(server)` |
  | Telegram `token` | `telegram`、`origin(api)` |
  | Webhook `url`（URL 本身就是秘密） | 只看类型 `webhook` |
  | Webhook 秘密头 | `webhook`、`origin(url)` |
  | HTTP 步骤秘密头 | `http`、`origin(url)` |
  | qBittorrent `api_key` | `qbittorrent`、`origin(url)` |
  | qBittorrent `password` | `qbittorrent`、`origin(url)`、`username` |
  | Download Station `password` | `downloadstation`、`origin(url)`、`username` |
  | Plex `token` | `plex`、`origin(url)` |
  | Plex `device_key` | `plex`、`plex.tv`；只由 `plex_link` 写入，页面提交非空值时报 `read_only` |
  | Gist `token`、`secret` | `gist`、`gist_id`、`file` |

- 同一来源内只改路径或查询（例如 HTTP 步骤换了同一服务器上的路径，或 Webhook 的新 URL 和旧 URL 同源）时，绑定不变，留空的秘密照常保留。类型相同但绑定的对象变了（例如换了来源、账号、Gist 或文件），旧值不跟过去：`save` 返回 `{"saved": false, "issues": [{"path": "channels.0.key", "code": "secret_reenter"}]}`，不写入。页面提示在这个字段重新输入，或者清除它。类型变了时旧值直接丢弃，不报错。
- 绑定只决定留空的秘密能不能继承。投递目标变没变另由目标代次判断：渠道的路径、查询、设备 key、chat、请求头等变化都会换代次，排队中的旧通知不发往新目标，见 §8「状态」的待发队列。
- 用户点「清除」时，把路径加入 `clear`，并提交空值。
- `fresh` 列出这次编辑中新建的实体：`channels/<id>`、`apps/<id>`、`rules/<id>`、`rules/<规则 id>/steps/<步骤 id>`，以及新建的秘密头行 `<实体>/headers/<名称>`。新建的实体即使用了旧 id，也不继承旧秘密。页面删除一个实体后又新建同 id 的实体时，必须把它加入 `fresh`。
- 改了渠道 id、连接 id、规则 id 或步骤 id 后，路径变了，旧值不会跟过去：页面提示需要重新输入。

### 秘密头

秘密头的路径是 `<实体>/headers/<名称>`，实体是 `channels/<id>` 或 `rules/<规则 id>/steps/<步骤 id>`。行按名称匹配，所以只调整顺序时每一行都保留原值。页面用四个列表说明留空的秘密头行。

- `keep`：载入时带有已存值、提交时留空、要保留原值的行，写行的当前路径。
- `fresh`：这次新建的行。删除后又新建的同名头必须放这里，否则后端无法确认它是新行。
- `clear`：用户有意清空的行。
- `renamed` 记录载入时有值、已经改名而且仍留空的行，使用当前路径。行的原身份随草稿移动，不依赖数组下标。

某个秘密头留空提交时：

| 情况 | 结果 |
|---|---|
| 在 `renamed` 里，未明确清空 | `secret_reenter`，须重新填写或明确清空 |
| 在 `keep` 里，这个名称下存过值，绑定相同 | 保留原值 |
| 在 `keep` 里，这个名称下存过值，但绑定变了（URL 换了来源） | `secret_reenter` |
| 在 `keep` 里，这个名称下没存过值（例如改了名） | `secret_reenter` |
| 在 `fresh` 里，或整个实体在 `fresh` 里 | 不继承，保存为空 |
| 在 `clear` 里 | 不继承，保存为空 |
| 不在四者之中，这个名称下存过值 | `secret_ambiguous`，不写入 |
| 不在四者之中，没存过值，但原实体的同类型请求中存在其他已存秘密头 | `secret_reenter` |
| 不在四者之中，也没有可继承的值 | 保存为空 |

这些问题在 `issues[].code` 里，`issues[].path` 是 `<实体位置>.headers.<j>.value`，例如 `channels.0.headers.1.value`、`rules.0.steps.2.headers.0.value`。

`tests/vectors/secret-binding.json` 是本节绑定表和秘密头规则的共享用例：`config.rs` 的 `shared_secret_binding_vector` 和 `web/test/unit.test.mjs` 用同一份输入分别检查后端和预览服务器。HTTP 和 Webhook 都覆盖删前行后改名、插前行后改名、改名并重排、纯重排、删除后同名重建。改规则时两边和用例一起改。

## 5. 校验结果

`Issue` 是 `{"path": "rules.0.local_port", "code": "invalid_port"}`。路径用 `.` 分隔，数组用下标。模板错误另带 `line`（从 1 开始的行号），例如 `{"path": "notify.templates.down.body", "code": "invalid_template", "line": 3}`；其他代码没有 `line`。代码：

`unsupported_schema` `required` `invalid_id` `duplicate_id` `duplicate_port` `duplicate_header` `duplicate_channel` `duplicate_server` `invalid_name` `invalid_port` `invalid_interface` `invalid_server` `invalid_url` `invalid_lan_ip` `invalid_value` `invalid_template` `out_of_range` `too_long` `too_many` `unknown_channel` `unknown_app` `app_mode` `app_in_use` `invalid_stage` `no_default_channel` `read_only` `secret_reenter` `secret_ambiguous`

- `unknown_app`：`app` 步骤引用的连接不存在。
- `app_mode`：规则的 DNAT 模式不适合这个连接（路径是 `rules.N.dnat.mode`）。监听类（qBittorrent、Download Station）要 `follow`，发布类（Plex）要 `fixed`。
- `app_in_use`：这个连接已经被另一条启用的规则使用（路径是 `rules.N.steps.M.app`）。
- `invalid_stage`：步骤不能放在这个阶段（路径是 `rules.N.steps.M.stage`），见 §9。
- `no_default_channel`：通知步骤没有指定渠道，全局又没有默认渠道（路径是 `rules.N.steps.M.channel`）。
- `duplicate_header`：同一组头里有两个名称只差大小写的头，而且其中一个是 `secret`。
- `duplicate_channel`：`notify.channels` 或规则的 `alerts.channels` 里同一个渠道出现两次。
- 服务器列表：`general.stun_servers`、`general.keepalive_hosts`、`rules[].stun_servers`、`rules[].keepalive_hosts` 的每一项都是一个端点，按同一规则检查（`config.rs` 的 `servers`，`net::split_host_port` 和 `net::endpoint`）：
  - 格式是 `host[:port]`。端口只能是十进制数字，1–65535，按数值比较，前导零不改变端口。主机只能有字母、数字、`.` 和 `-`。空主机、主机里有 `:`、`[` 或 `]`（IPv6 地址，带不带方括号都不行）、空端口和 `+3478` 这类写法都是 `invalid_server`。
  - 判重键：主机去掉末尾一个 `.` 并转成小写，端口取数值；没写端口时用默认端口。STUN 服务器默认 3478（`config::STUN_PORT`），保活主机默认 80（`config::KEEPALIVE_PORT`，和会话实际连接的 HTTP 端口相同）。
  - 和前面某一项的判重键相同时是 `duplicate_server`，路径是后一项，例如 `rules.0.stun_servers.1`。
  - 一个列表最多 32 项，多了是 `too_many`，路径是列表本身。
  - 例子：`stun.example.com`、`STUN.example.com.:3478`、`stun.example.com:03478` 是同一个 STUN 端点；`stun.example.com:19302` 是另一个。保活主机 `keepalive.example.com` 和 `keepalive.example.com:80` 是同一个端点，`keepalive.example.com:3478` 是另一个。
- `duplicate_server` 是为了让一台服务器只算一票。运行时同样按端点计票：一轮 STUN 探测按解析出的地址提问，同一个地址只问一次、只算一票，两个名称解析到同一个地址也只算一票。解析后不同的地址少于需要一致的台数时，这一轮失败，错误说明写出实际只有几个不同的地址。
- `invalid_url`：URL 按标准解析。只能是 `http` 或 `https`；不能有空白、非 ASCII 字符、`#` 片段或 `user@`；主机名要合法；端口 1–65535。HTTP 步骤的 URL 模板先用示例值代入再检查；执行时代入真实值后再检查一次，不通过时步骤失败，分类是 `setup`。
- `required` 新增一处：启用的 TCP 规则没有自己的保活主机、全局 `general.keepalive_hosts` 又为空时，路径是 `general.keepalive_hosts`。
- `read_only`：只出现在 `save` 的回复里，见 §3「save」。
- `secret_reenter`、`secret_ambiguous`：只出现在 `save` 的回复里，见 §4。

页面在对应字段下显示翻译后的说明。找不到对应字段时，在保存按钮旁列出路径和说明。

## 6. 模板

步骤和通知的文本用 `{{name}}` 引用变量。各处可用的变量见 `load.template_vars`：

- `notify`：通知标题和正文、Bark `copy`、Webhook 正文（Webhook 正文里的值按 JSON 字符串转义）。另有 `{{headline}}`（事件的一句话说明）、`{{note}}`（规则备注）、`{{down_for}}`（中断时长）、`{{error}}`（STUN 错误，或应用登录失败的原因）、`{{is_test}}`（`test_channel` 和 `test_step` 发出的测试通知为 `true`，否则为空）。Webhook 的测试请求另带头 `X-Ratatoskr-Test: 1`，覆盖同名的自定义头。一行里的变量全部为空时，这一行不发送
- `url`：HTTP 步骤的 URL，值会做百分号编码
- `text`：请求体、头的值、Webhook 正文
- `gist`：Gist 内容。变量同 `text`，另有 `{{secret}}`，取步骤自己的秘密字段 `secret`（例如代理密码）。内容用了 `{{secret}}` 而 `secret` 没有值时，保存报 `required`
- `shell`：SSH 命令，只含校验过的地址、端口和 ID

模板按行检查，错误带行号（§5）。

`script` 步骤不用模板，脚本从环境变量读取：`PUBLIC_IP` `PUBLIC_PORT` `PUBLIC_ADDR` `OLD_IP` `OLD_PORT` `RULE` `RULE_NAME` `PROTO` `LOCAL_PORT` `EVENT` `TARGET`。

## 7. 数据结构来源

| 结构 | 文件 |
|---|---|
| `Config` `General` `Channel` `Rule` `Dnat` `Alerts` `Step` `Issue` | `crates/ratatoskr-core/src/config.rs` |
| `Status` `RuleStatus` `LiveRule` `FwStatus` `PersistStatus` `Quorum` `AppStatus` `NoticeStatus` `Delivery` `Started` | `crates/ratatoskr-core/src/daemon.rs` |
| `EventRecord` `StepResult` `Mapping` `ChannelDelivery` `Incident` `PendingNote` | `crates/ratatoskr-core/src/state.rs` |
| `Check` `NatReport` | `crates/ratatoskr-core/src/diag.rs` |
| `LanHost`（`lan::Host`） | `crates/ratatoskr-core/src/lan.rs` |
| `Refused`（`test_step` 的拒绝） | `crates/ratatoskr-core/src/pipeline.rs` |
| `Rev`（`config.rev`） | `crates/ratatoskr-core/src/config.rs` |
| 安装锁、配置备份和恢复、遗留请求文件清理 | `crates/ratatoskr-core/src/maint.rs` |
| 控制套接字的请求、回复和错误代码 | `crates/ratatoskr-core/src/ctl.rs` |
| 目标分发 | `crates/ratatoskrctl/src/rpc.rs` |
| 桥接脚本 | `plugin/ratatoskr/scripts/ratatoskr_config.sh` |

## 8. 二期新增结构

### 配置

```json
{
  "notify": {
    "channels": ["bark"],
    "failure": true, "down": true, "up": true,
    "down_after": 300,
    "templates": {
      "success": {"title": "", "body": ""},
      "failure": {"title": "", "body": ""},
      "down": {"title": "", "body": ""},
      "up": {"title": "", "body": ""}
    }
  },
  "channels": [{"id": "bark", "type": "bark", "…": "…", "copy": "", "icon": ""}],
  "apps": [
    {"id": "qb", "name": "qBittorrent", "type": "qbittorrent", "url": "http://192.168.1.10:8080", "api_key": "", "username": "admin", "password": "", "interval": 600},
    {"id": "plex", "name": "Plex", "type": "plex", "url": "http://192.168.1.10:32400", "token": "", "device_key": "", "interval": 600},
    {"id": "ds", "name": "Download Station", "type": "downloadstation", "url": "https://192.168.1.10:5001", "username": "ratatoskr", "password": "", "tls_name": "", "fingerprint": "", "interval": 1800}
  ],
  "rules": [{
    "…": "…",
    "note": "",
    "alerts": {"mode": "global", "channels": []},
    "steps": [{"id": "sync", "name": "", "type": "app", "stage": "sync", "app": "qb", "stop_on_failure": true}]
  }]
}
```

- `notify.channels` 是默认渠道。为空时，不指定渠道的通知步骤保存报 `no_default_channel`，跟随全局的规则不发系统通知。`down_after` 是秒数，60 到 86400。模板为空时用 `load.defaults.templates`。`success` 是通知步骤和恢复通知的模板，没有开关。
- 规则的 `alerts` 和 `steps` 见 §9。`note` 最多 200 个字符，不能含控制字符。
- Bark `copy` 是模板，留空时为公网地址；`icon` 是图标 URL，可以留空。
- 连接 `url` 只写协议、主机和端口。`interval` 是对账间隔（秒），0 表示关闭，否则 60 到 86400。
- qBittorrent：`api_key` 非空时用 `Authorization: Bearer` 访问，不登录，`username` 和 `password` 不用（需要 qBittorrent 5.2 或更高版本）。`api_key` 为空时，有 `username` 就登录，没有就按白名单方式访问。
- Plex：`device_key` 是关联 plex.tv 后保存的设备密钥（Ed25519 PKCS#8，base64），只由 `plex_link` 写入。它非空时连接向 plex.tv 换取服务器令牌，`token` 不用。两个都为空时按免认证网络访问。页面不能填写 `device_key`（提交非空值时 `save` 报 `read_only`）；换成其他认证方式时，页面把它的路径加入 `clear`。
- Download Station 的证书：`tls_name` 按内置根证书校验，可以和 `url` 的主机不同；`fingerprint` 是服务器公钥（SPKI）SHA-256 的 64 位小写十六进制，填了就只认这个公钥。两个都空、`url` 又是 IP 时，HTTPS 连接会失败，「检查连接」返回公钥指纹供用户确认。`http://` 不校验证书。
- HTTP 类请求（HTTP 步骤、Webhook、Bark、Telegram、Gist、qBittorrent、Plex）只跟随同源（协议、主机、端口都相同）的重定向，最多 3 次：307/308 任何方法都跟随，301/302/303 只跟随 GET 和 HEAD。其他重定向按 3xx 回复处理，认证头不会发往别的来源。Bark 和 Telegram 只有 2xx 回复算成功。
- 回复正文读不完整（过大、中断、超时）时，请求失败，不当作空正文。

### 状态

`Status`：

```json
{
  "version": "0.5.0", "commit": "…", "pid": 1234,
  "boot_id": "3f9a0c…", "snapshot_seq": 42,
  "phase": "starting" | "running" | "stopping",
  "started": 1767225600, "now": 1767225700,
  "wan": "ppp0", "clock": true,
  "fw": {"ok": true, "message": "", "warnings": [], "checked": 1767225690, "forwards": 2, "forward_dnat": true, "forward_detail": ""},
  "persist": {"ok": true, "message": "", "degraded": "", "quarantine_failed": false, "held": 0},
  "rules": [RuleStatus],
  "apps": [{"id": "qb", "paused": false, "reason": "", "since": 0, "pause_gen": 0, "checked": 1767225600, "port": 40001, "source": "api", "error": "", "tcp_checked": 0, "tcp_ok": null, "next_due": 1767226200}],
  "notify": {"time": 1767225600, "ok": true, "message": "已发送", "kind": "failure", "channels": [Delivery]}
}
```

- `boot_id` 是 16 位十六进制，`snapshot_seq` 见 §2。
- `version` 是控制程序的版本，取自工作区 `Cargo.toml`；打包脚本要求它和 `plugin/ratatoskr/version` 相同。本页示例写的是当前的 0.5.0，只是示例，不表示某个版本已经发布。
- `fw.ok` 和 `fw.message` 每 30 秒的自检都会更新。读不出 nat 表（权限、锁、命令错误）时 `ok` 为 false，`message` 写原因；链不存在和读取失败是两回事。`warnings` 列出 PREROUTING 里排在我们跳转前面、可能先处理同一流量的规则（无法证明会拦下时只算警告）。`forward_dnat` 为 `null` 时，`forward_detail` 说明为什么无法判断 FORWARD 是否放行。
- TCP 保活的一轮在同一截止时间内等待解析、连接、读取和重连。最多同时有 4 个未退出的保活解析线程。创建失败或名额用完返回可重试错误。超时后不采用迟到结果，底层解析可能继续占用名额，直到线程结束。
- `follow` 确认要求规则和目标代次仍有效，端口没有外部冲突，最终计划和回读表都有同一入口接口、协议、本地端口和目标。计划移除该项或身份失效时撤回本次切换，停止后续发布和通知。明确遮蔽同时撤销旧端口确认，写回状态后自检、重启及离线 `fw-apply` 都不会据旧确认恢复转发。
- `follow` 规则切换转发时，写入并回读之后、确认新端口之前，守护进程按转发的入口接口检查 PREROUTING 里排在我们跳转前面的规则。确定会先拦下这条流量时：不确认新端口，nat 表改回不含这条转发的计划，`fw.ok` 为 false，`fw.message` 以「转发被拦截：」开头写出原因；DNAT 步骤是 `failed`、`reason` 为 `shadowed`，事件失败，不发成功通知。只是可能匹配（例如带 `-s` 等额外条件）时只写进 `fw.warnings` 和日志，`fw.ok` 不变，切换照常成功。守护进程不改写第三方规则。
- 流程结束时，事件、映射完成代次、应用暂停、固定转发待复核标记及本次待发通知一起原子保存。无通知步骤、告警关闭、重复告警被抑制时也保存。终态写失败会保留内存结果并重试写盘，成功前异常退出仍可能丢失未落盘的结果。普通应用步骤提交认证失败时，和重载清理旧结果、切换配置共用互斥区，并检查原应用身份和代次。
- `persist.ok` 为 false 表示最近一次保存状态失败，`message` 是原因。这时守护进程不执行会写入外部系统的流程（规则的 `trigger` 为 `blocked:persist`），每 30 秒重试保存。系统通知要先把事件和待发记录存下来才发送：保存失败时通知暂不发出，`held` 是暂扣的条数，保存成功后再发。DNAT 切换后保存失败时，DNAT 结果是 `failed`、`reason` 为 `persist_failed`，事件不算成功。
- 通知步骤也先落盘再发送：流程在 notify 阶段发出第一条消息之前保存一次状态，把事件（通知步骤先记为 `pending`/`sending`）、映射的完成标记和每条待发消息写在同一次原子保存里。这次保存失败时，通知步骤记为 `skipped`/`persist_failed`，一条也不发；事件不记录，`trigger` 为 `blocked:persist`，映射仍算未完成，状态能保存后重新执行。保存之后、发完之前守护进程停止时，下次启动按下文待发队列的规则逐渠道核对，只补发缺回执的渠道，同一映射不再重跑流程。
- 渠道已经接受、回执尚未落盘时异常退出，重启可能重复投递。队列过期、目标失效、渠道删除或重试耗尽时不会继续投递。通知步骤保存每个渠道的 `retries`、单次超时、已尝试次数和总渠道数。正常停机中断等待时保存 `pending`/`interrupted`。重启后按剩余额度逐渠道补发，`retries=0` 的未尝试渠道最多发一次。旧记录缺少策略时仅尝试一次。只要还有未决渠道，步骤就仍是 `pending`。
- `persist.degraded` 非空表示 `state.json` 启动时读不出：原文件已复制为 `state.json.bad-<时间>`，守护进程以空状态运行，并保留 nat 表里 `follow` 规则现有的转发，不因为缺少历史而删除。`persist.quarantine_failed` 为 true 表示连这份复制也失败了：原文件是唯一的副本，守护进程不再写 `state.json`（`ok` 为 false），等用户处理。页面应显示这几种情况。
- 应用：`paused` 为 true 时，连接因认证失败暂停，`reason` 是中文原因，`since` 是暂停时间，`pause_gen` 是这次暂停的编号（每次暂停加 1，连接删除后重建也不会回到用过的编号）。「检查连接」认证通过或修改连接后恢复。对账中认证失败时，连接立即暂停，并发一次系统通知（类型 `auth`），不会重复发。
- 应用：`checked`、`port`、`error` 是最近一次**完成的**对账的时间、读到的端口和中文错误（`port` 可能是 `null`）。`source` 说明 `port` 的来源：`api`（从应用接口读出）、`tcp`（`follow` 规则的监听类连接：路由器连 DNAT 目标的公网端口成功，按端口正确处理，不再读接口）、空（没有读到）。`tcp_checked`、`tcp_ok` 是最近一次 TCP 连接检查的时间和结果，没检查过时是 0 和 `null`；它和接口读出的端口分开记录。`next_due` 是下一次对账的时间，0 表示没有计划。对账结果只在连接设置、映射和规则设置都没有变、而且是最新一次对账请求时才记录，暂停和通知也按这个判断。
- `notify` 是最近一次全局通知的结果；还没发过时是 `null`。`kind` 是 `success`、`failure`、`down`、`up` 或 `auth`。`ok` 表示所有渠道都收到了。`channels` 是每个渠道的结果：`{"id": "bark", "state": "pending" | "delivered" | "failed", "attempts": 2, "code": "send_failed", "error": ""}`，`error` 已去掉秘密。`code` 只在失败时出现，见下表。没有任何渠道接受时，`message` 不会是「已发送」。
- 系统通知投递：每个渠道独立重试（10 秒、60 秒、300 秒后各一次），慢的渠道不拖其他渠道。同时最多 4 个发送线程；线程启动失败算这个渠道失败（`spawn_failed`），不会让守护进程退出。`http://` 渠道不等系统时间同步，`https://` 渠道最多等 10 分钟。通知失败不会重新执行流程。
- 未送达的系统通知存在 `state.json` 的待发队列里：最多 64 条、共 64 KiB，超过 24 小时未送达就放弃（`expired`），队列满时新通知不排队（`outbox_full`）。每条只存渲染好的文字、事件自己的模板变量（不含秘密）、规则和故障的编号，以及每个渠道排队时的目标代次，不存渠道设置和秘密。目标身份由所有者路径、`config.rev` 的随机命名空间和不透明代次组成，不使用秘密摘要。记录丢失、损坏或外部修改后重建使用新的命名空间，删除后重建使用新代次，无需保留已删除的目标。无法证明身份时不沿用旧消息、确认或恢复资格：渠道的收件目标变了（Bark 的服务器或 key，Telegram 的 API、令牌或 chat，Webhook 的方法、完整 URL 含路径和查询、请求头）、渠道删除后重建或标为 `fresh`、配置文件被外部改过，代次都会变；名称、声音等不影响投递的字段不变。守护进程在出队、等待时钟和退避期间、每次发出请求前逐条逐渠道核对：规则已删除或停用、渠道已删除（`gone`）、渠道的目标代次和排队时不同或者是没有目标代次的旧版记录（`retargeted`，丢弃，不发往新目标）、故障已经过去（`stale`）的都不再发送。守护进程停止时还没发完的渠道留在队列里，已有的回执先写回状态再退出，重启后只重发缺回执的渠道。
- 按故障编号、渠道、原目标代次和待发编号结算。故障键含地址和失败步骤的阶段、类型及 id。同一故障只补给尚未接受且不在途的目标，手动 `resync` 可以再通知。后一次失败不会覆盖同一目标已接受的证据。恢复只给同一故障已接受的现有告警目标。新故障出现后仍保留有待发消息的旧故障，各自的回执按事件 `seq` 更新。

`Delivery.code` 和事件 `notice_delivery` 里渠道的 `code`：

| `code` | 含义 |
|---|---|
| `send_failed` | 对方服务没有接受，重试用完 |
| `spawn_failed` | 发送线程无法启动 |
| `gone` | 渠道已删除，或规则已删除、停用 |
| `retargeted` | 渠道的目标代次和排队时不同，或这是没有目标代次的旧版记录；丢弃，不发往新目标 |
| `not_eligible` | 恢复通知：这个渠道没有收到对应的故障通知（故障回执是失败或已过期），不发恢复 |
| `expired` | 超过 24 小时未送达，已放弃 |
| `stale` | 所属的故障或中断已经过去 |
| `outbox_full` | 待发队列已满，没有排队 |

`RuleStatus` 的字段（`LiveRule` 的字段平铺在里面）：

| 字段 | 说明 |
|---|---|
| `phase` | `starting`、`mapped`、`failing`、`conflict`、`error`。`conflict`：本地端口被占用，或与启用的固件端口转发重叠；这条规则不启动会话、不写 DNAT，`error` 写原因，每 30 秒重试。`error`：线程无法启动，每 30 秒重试 |
| `conflict` | 只在 `phase` 为 `conflict` 时非空：`self`（这条规则的旧会话还占着端口、正在结束，新会话等它退出后启动，不会出现两个会话）或 `external`（其他程序或固件端口转发） |
| `mapped` | 会话最新的映射；只在 `phase` 为 `mapped` 时有效 |
| `current` | 会话当前持有的有效映射，`phase` 不是 `mapped` 时为 `null`。页面判断「现在的公网地址」用它 |
| `last_mapped` | 最近保存的映射，可能已经失效 |
| `dnat` | 最近一次写入并回读确认的转发目标；没有时为 `null` |
| `target_ok` | TCP 转发目标：路由器上一次连目标端口是否成功；没检查过或 UDP 时为 `null`。只说明「监听可达」，不说明外网可达 |
| `target_checked` | 上面那次连接的时间；0 表示没检查过（UDP 总是 0）。只显示针对当前生效的转发目标和当前规则设置的结果：目标或规则设置变了，这两项立即清空；连接期间目标或设置变了，结果不记录 |
| `trigger` | 最新的映射报告引起了什么：`queued:mapped`、`queued:changed`、`queued:retry`、`queued:resync`、`queued:repair`（固定转发复核通过，补发通知步骤）、`pending:fixed`（只差固定转发核对，等自检复核，不重跑流程）、`same`、`busy`、`stale`（排队的任务已过时，被丢弃）、`blocked:persist`（状态无法保存，包括 notify 阶段发送前的那次保存失败） |
| `last_seq` | 这条规则最新事件的 `seq`，没有事件时为 0 |
| `history_rev` | 这条规则的事件新增或更新（例如通知回执改了 `notice_delivery`）时加 1。页面看到它变了就重新读取 `events` |
| `quorum` | `{"need": 2, "servers": 3, "warning": ""}`：需要几台服务器给出相同映射、配置了几台不同的服务器（按 §5 的判重键）。开启交叉验证但不足 2 台时，`warning` 说明只要一台应答就采用。不同的名称解析到同一个地址时运行时只算一票，见 §5 |
| `down_since` | STUN 连续失败的开始时间，0 表示没有中断 |
| `session` | 当前会话编号，见 §3「save」 |

`EventRecord` 增加：

- `seq`：全局递增的事件编号，重启后继续增长。
- `gen`：这次运行对应的映射代次。同一个地址 A→B→A 时，第二次 A 是新的代次，会重新执行流程。
- 快照字段，记录事件发生时的规则设置：`proto`、`local_port`、`dnat_mode`（`none`/`fixed`/`follow`）、`alerts`（`default`、`off` 或 `custom:N`，N 是渠道数）。
- `notice`：系统通知处理结果的中文摘要，例如「已排队」「已通知」「部分渠道已通知」「通知发送失败」「已并入通知步骤」「同一失败已通知过」。没有系统通知时为空。新事件以 `notice_delivery` 为准；旧事件只有 `notice`，它不证明送达，页面显示为「旧版记录，没有送达结果」。
- `rev`：同一事件的修订号。通知回执到达后守护进程更新 `notice_delivery` 并把 `rev` 加 1；`seq` 不变。页面比较 `(seq, rev)` 判断记录是否更新过。
- `notice_delivery`：系统通知按类别的送达记录，没有系统通知时省略。每项：

  ```json
  {"kind": "success", "state": "partial", "merged": ["a"],
   "channels": [{"id": "b", "state": "delivered", "attempts": 1}, {"id": "c", "state": "failed", "attempts": 4}]}
  ```

  - `kind`：`failure`（联动故障）、`success`（联动恢复）、`up`（STUN 恢复）。
  - `state`：`queued`（还有渠道在发送）、`delivered`（全部渠道已接受）、`partial`（部分接受）、`failed`（全部失败）、`merged`（全部由通知步骤带到，没有单独发送）、`skipped`（不发送，原因见 `reason`）。
  - `reason`（只在 `skipped` 时出现）：`offline_deferred`（离线类失败，自动重试仍失败才通知）、`duplicate`（同一失败已通知过）、`no_receipt`（故障记录来自没有渠道回执的旧版本，不广播恢复）、`not_eligible`（接受了故障通知或 `down` 的渠道都已不在告警渠道里，或 `down` 没有被任何渠道接受）。
  - `merged`：本次通知步骤已被该渠道接受、且实际文字带有这类恢复信息的渠道（联动恢复看渲染后的恢复标题，STUN 恢复看中断时长），这些渠道不再单独发送。自定义模板没有带出恢复信息时，渠道不算并入，照常单独发送。
  - `channels`：单独发送的渠道。`state` 为 `pending`、`delivered`（对方服务已接受，不保证有人看到）、`failed`；`attempts` 是尝试次数。失败或没有发送时另有 `code`（见上文 `Delivery.code` 的表）和 `detail`（去掉秘密的中文说明）。
  - 接收范围：联动恢复只发给先前确实接受了故障通知、而且仍在告警渠道里、目标代次也没变的渠道；故障通知还在途的渠道先等回执，回执是送达才发恢复，是失败或已过期时这个渠道记为 `not_eligible`。STUN 恢复只发给接受了 `down` 的渠道。没收到故障的渠道不补发恢复。
  - STUN 中断记录在 `state.json` 里（每个告警渠道是否接受了 `down`），守护进程重启后仅补未结算的投递。第九次中断不会淘汰前八次未结算的回执。待发仍受队列容量、时限和目标资格约束。还有渠道的 `down` 在发送中时，`up` 等它们有结果再发。所有渠道都没接受 `down` 时，`down` 在 1、5、15、30 分钟后各重试一次，最多共 5 次。
  - 通知失败不改变事件的 `ok`，也不会重新执行同步或发布。

旧事件没有这些字段，读出来是 0、空字符串或空数组。事件类型有 `retry`（失败后的自动重试）、`drift`（对账发现端口不一致）和 `repair`（见下）。`test_step` 的结果不记成事件。

**固定转发复核（`repair`）**：`fixed` 规则的事件只因固定转发核对失败（其他业务步骤都成功或待确认）时，守护进程记下待复核标记（规则、非秘密设置、步骤与目标的不透明代次、映射代次、事件 `seq`），不按普通重试重跑整个流程。每 30 秒的自检修复转发表并重新回读；核对通过后执行一次 `repair` 事件：只有 DNAT 核对和通知步骤，不再运行已成功的同步和发布步骤。映射、规则、发布脚本、应用、目标地址、请求头或秘密变化会使旧标记作废，记录原因，不向新收件人补发旧事件。

`StepResult` 有 `class`：失败分类，`offline`、`auth`、`mismatch`、`setup` 或空。

`StepResult` 的可选字段（为空或 false 时省略）：

- `reason`：结果的原因代码，页面按代码翻译，不解析 `message`。成功的通知步骤和 DNAT 步骤也有代码。

  | `reason` | 用于 | 含义 |
  |---|---|---|
  | `review` | 跳过 | 步骤待确认，不执行 |
  | `halted` | 跳过 | 前面的步骤失败且设置了失败即停止 |
  | `stale` | 跳过 | 映射或规则已变化，这次运行作废。DNAT 步骤也会出现：`follow` 切换写入期间会话、映射或计划的输入变了，nat 表已改回，不确认新端口 |
  | `stopped` | 跳过 | 守护进程正在停止 |
  | `prior_failed` | 跳过 | 通知步骤：前面的步骤没有全部成功，不发送 |
  | `clock` | 失败 | 系统时间尚未同步 |
  | `not_required` | 跳过 | DNAT：`none` 模式，无需转发 |
  | `sync_failed` | 跳过 | DNAT：`follow` 模式同步失败，没有切换。`target` 非空表示沿用上次确认的目标，为空表示尚无已确认的目标 |
  | `missing` | 失败 | DNAT：表里没有这条转发或入口跳转 |
  | `mismatch` | 失败 | DNAT：表里同一入口的转发指向别的目标；或入口跳转重复、带额外条件，或我们的链里有不是我们写的规则 |
  | `read_failed` | 失败 | DNAT：读不出 nat 表，无法核实 |
  | `conflict` | 失败 | DNAT：本地端口冲突，不转发 |
  | `invalid_target` | 失败 | DNAT：目标地址无效 |
  | `apply_failed` | 失败 | DNAT：写入失败或写入后回读不一致 |
  | `shadowed` | 失败 | DNAT：PREROUTING 里排在我们跳转前面、没有额外条件的规则会先拦下这条流量（例如 `RETURN`、`ACCEPT`、`DROP`、别的 `DNAT`），转发不会生效；带额外条件的只算 `fw.warnings`。`fixed` 模式在核对时报；`follow` 模式在切换后检查，确定被拦下时不确认新端口，见上文 `fw` |
  | `persist_failed` | 失败、跳过 | DNAT（失败）：转发已切换，但状态没有存下来；事件不算成功。通知步骤（跳过）：发送前的那次保存失败，一条也没发，见上文 `persist` |
  | `interrupted` | 待发 | 守护进程停止，已送达的渠道保留回执，其余渠道按剩余额度补发 |
  | `sending` | 待发 | 通知步骤：事件落盘时还在发送（`status` 为 `pending`，`message` 为「正在发送」），结束后改成实际结果，事件的 `rev` 加 1 |
  | `verified` | 成功 | DNAT：`fixed` 模式的转发已回读确认 |
  | `switched` | 成功 | DNAT：`follow` 模式已切换到新目标并回读确认 |
  | `sent` | 成功 | 通知步骤：所有渠道都已接受 |
  | `partial` | 失败 | 通知步骤：部分渠道接受 |
  | `failed` | 失败 | 通知步骤：没有渠道接受，或没有可用的渠道 |

- `dnat_mode`：只在 DNAT 结果（`type` 和 `stage` 都是 `dnat`）上出现，`none`、`fixed`、`follow`。新事件恰有一条 DNAT 结果，位于同步和发布之间。
- `target`：DNAT 结果的目标 `host:port`：核对或切换成功时是确认的目标；`sync_failed` 时是沿用的旧目标。
- `params`：结果的结构化数据，页面用它代入说明文字。DNAT 成功时是 `{"target": "host:port"}`；通知步骤是 `{"total": 总渠道数, "attempts": {渠道 id: 次数}, "sent": [渠道 id], "pending": [未结算的渠道 id], "failed": [{"id": 渠道 id, "code": 原因码, "error": 去掉秘密的说明}]}`。旧记录可缺字段。摘要优先按步骤和系统通知中的逐渠道结果计数，并入步骤的投递只计一次。
- `timed`：为 true 时 `ms` 是这一步实际执行的耗时；没执行的步骤（跳过）没有这个字段，`ms` 不可用来排时间线。`message` 不包含脚本或 SSH 的原始输出：成功是「完成（退出码 0）」，失败是「退出码 N」「超时」或「被信号终止」；SSH 已知的连接错误加一句固定说明（例如提示到「设置」里信任主机）。

### `app_check`

```json
{
  "items": [
    {"key": "reach", "status": "ok", "code": "ok", "params": {}},
    {"key": "tls", "status": "fail", "code": "untrusted", "params": {"spki": "…64 位十六进制…"}},
    {"key": "auth", "status": "skip", "code": "skipped", "params": {}}
  ],
  "port": 40001,
  "resumed": false
}
```

`status` 是 `ok`、`warn`、`fail` 或 `skip`。页面按 `check.<key>.<code>` 翻译，`params` 里的值代入说明文字。`port` 是读到的当前端口，读不到时为 `null`。`resumed` 为 true 表示这次检查让暂停的连接恢复了。

- 每个 `key` 最多出现一次。登录通过后，后续请求的失败会改写已经记录的项：连不上改 `reach`，证书不符改 `tls`，认证失败（例如 DSM 会话被拒）改 `auth`，都改为 `fail`。`reach`、`tls`、`auth` 中有一项是 `fail` 时不算认证通过，不会恢复连接。
- qBittorrent 和 Plex 的检查、对账和同步里，所有 HTTP 请求（包括登录、取 plex.tv 令牌）共用一个时限，时限到了不再发请求。
- 恢复只针对检查开始前看到的那次暂停（按 `pause_gen`）。检查期间又发生了新的暂停时，新暂停保留。

| key | code |
|---|---|
| `reach` | `ok`；`refused` `timeout` `dns` `error`（`params.message`）`http_status`（`params.status`）`bad_response` |
| `tls` | `public`（`params.name`）`pinned`；`untrusted`（`params.spki`）`pin_mismatch`（`params.spki`）；`plain_http`（status 为 `warn`） |
| `auth` | `api_key` `login` `whitelist` `plex_tv` `token` `allowed_network`；`bad_key`（`params.status`）`bad_credentials` `banned` `unauthorized`（`params.status`）`unlinked` `no_server` `not_owner` `plextv_offline`（`params.message`）`dsm`（`params.code`）`http_auth`（DSM 外层 HTTP 401/403，`params.status`）；`skipped` |
| `permission` | `ok`；`not_admin` `forbidden` |
| `port` | `ok`（`params.port`） |
| `random_port` | `ok`；`on`（warn）；`unknown`（warn：qBittorrent 没有返回这一项，或类型不对） |
| `upnp` | `ok`；`on`（warn）；`unknown`（warn） |
| `manual_port` | `ok`；`off`（fail） |

前一项失败时，后面依赖它的项是 `skip`。

DSM：外层 HTTP 401/403 算认证失败（不重试，连接暂停）；5xx 算暂时离线。登录、读写和登出共用步骤的时限，时限到了不再发请求；登出另有 3 秒上限。

### `plex_link` 流程

1. 后端用连接已保存的设备密钥；没有就生成一把 Ed25519 密钥。
2. 后端向 plex.tv 申请关联码（`POST https://clients.plex.tv/api/v2/pins`，带设备公钥 JWK），然后把结果文件写成带进度的 `running`：`{"code": "K7QX", "url": "https://plex.tv/link/?pin=K7QX", "expires_in": 900}`。
3. 后端每 4 秒用设备密钥签的 JWT 查一次关联码。连不上 plex.tv 时继续等。
4. 用户在 plex.tv/link 输入关联码后，后端在配置锁里做 §3「plex_link」的检查，把 `device_key` 写进配置，让守护进程重新加载。
5. 关联码过期（`expires_in`，限制在 60 秒到 30 分钟）时返回错误「关联码已过期，请重新关联」（`link_expired`）。

页面停止等待不会中止路由器上的进程，它等到关联码过期才退出。关联成功后页面重新 `load`，再检查连接。

服务器令牌和 plex.tv 令牌只存在内存里。plex.tv 令牌（7 天有效）按需用设备密钥续期。服务器令牌从 `GET /api/v2/resources` 里按服务器的 `machineIdentifier` 取：每次使用前先读服务器的 `machineIdentifier`，令牌按「设备密钥 + URL + machineIdentifier」缓存，最多 6 小时、最多 16 条，所以同一 URL 换了服务器也不会把旧令牌发过去。Plex 服务器返回 401 时，连接重新取一次令牌再试。

## 9. 流程（schema 2，0.4.0）

设计见 PLAN §4.8。

### 规则

```json
{
  "alerts": {"mode": "global" | "custom" | "off", "channels": ["tg"]},
  "steps": [
    {"id": "sync", "name": "", "enabled": true, "stage": "sync", "stop_on_failure": true, "retries": 2, "timeout": 20, "review": false, "type": "app", "app": "qb"},
    {"id": "notify", "name": "", "enabled": true, "stage": "notify", "stop_on_failure": false, "retries": 2, "timeout": 20, "review": false, "type": "notify", "channel": "", "title": "", "body": ""}
  ]
}
```

- `alerts` 决定这条规则的系统通知（联动失败和恢复、STUN 中断和恢复）发往哪里：`global` 用默认渠道，`custom` 用 `channels`（不能为空，不能重复），`off` 不发。
- `stage` 是 `sync`、`publish` 或 `notify`。`notify` 步骤只能在 `notify`；`gist` 只能在 `publish`；`app` 由连接决定，监听类在 `sync`，Plex 在 `publish`；`http`、`ssh`、`script` 在 `sync` 或 `publish`。不符合时报 `invalid_stage`。
- 执行顺序：`sync` 阶段的步骤，DNAT 阶段，`publish` 阶段，最后 `notify` 阶段。同一阶段内按数组顺序。DNAT 只在 `follow` 模式下切换，`sync` 阶段有失败时保持原目标。
- 每次运行属于一个标识：会话编号、映射代次和规则的有效版本（规则本身加上它用到的连接、渠道、全局和通知设置，包括秘密，例如 Webhook 的路径和查询、令牌、秘密头和 Bark key；这个摘要只在守护进程内存里，不进页面、`state.json` 或日志）。标识不同的任务不会合并。任务出队时、等系统时间同步之后、每次重试等待之后、每次写入外部系统之前（应用同步在读出端口和写入之间再确认一次）、DNAT 切换前和记录结果前，守护进程确认这次运行的标识仍是当前的、会话仍持有这个映射。不再对应时，剩下的步骤跳过（`reason` 为 `stale`），结果不记录；新的映射会重新执行流程。守护进程停止时中断的运行也不记录，重启后按未完成的映射重新执行。`RuleStatus.busy` 只由设置它的那次运行清除。
- `stop_on_failure` 为 true 的步骤失败后，跳过后面所有非通知步骤。
- 通知步骤的 `channel` 为空表示默认渠道；`title`、`body` 为空时用 `success` 模板。通知步骤只在前面的步骤全部成功时发送，按自己的 `retries` 重试。
- `review` 为 true 的步骤（从 Lucky 导入）不执行，也不能测试，直到页面确认后写回 false。

### 升级

守护进程启动时，在配置锁里把 schema 1 的配置转换成 schema 2。守护进程没有运行时，`save`、Plex 关联和 Lucky 导入在写入前做同样的转换。

- 转换严格解析旧的动作。有不认识的字段值时转换失败，`config.json` 保持原样，守护进程报错退出。
- 转换结果先校验，通过后才写入。
- 备份：`config.v1.json` 不存在时，把原文件复制为它（0600）；已存在且内容不同时，另存为 `config.v1.<时间>.json`（同一秒再加 `.N`），不覆盖已有的备份。
- 旧配置里启用的、已复核的通知动作所用的默认渠道，转换后由通知步骤覆盖；其他默认渠道仍收到成功通知。有损的地方写进日志。

转换规则见 PLAN §4.8「配置」。页面只提交 schema 2，旧页面提交 schema 1 时 `save` 报 `unsupported_schema`。

### 事件

`EventRecord.steps` 按执行顺序列出 `StepResult`，取代 `actions` 和 `dnat`。每个结果带 `stage`。DNAT 阶段总是记成一个步骤 `{"id": "dnat", "type": "dnat", "stage": "dnat"}`：

- `follow`：成功时 `message` 是「→ 目标」；同步阶段没有全部成功时是 `skipped`；切换后确定被 PREROUTING 里的规则拦下时是 `failed`/`shadowed`，事件失败；写入期间输入变了时是 `skipped`/`stale`。
- `fixed`：nat 表里的转发经过回读确认时是 `ok`；不在时是 `failed`，事件失败，不发成功通知。
- `none`：`skipped`，`reason` 是 `not_required`，`message` 是「无需转发」。

0.4.0 之前的事件只有 `actions`，读出来是没有 `stage` 的步骤结果。

## 10. 控制套接字

`ratatoskrctl` 和守护进程之间的接口。页面不直接用，但 `status`、`probe`、`resync`、`fw_apply` 和重新加载的错误代码来自这里。

控制套接字是运行目录下的 `ctl.sock`（0600）。一行 JSON 请求，一行 JSON 回复，每行最多 4 MiB。请求：

`{"cmd": "ping"}` `{"cmd": "status"}` `{"cmd": "reload"}` `{"cmd": "probe", "rule": id}` `{"cmd": "resync", "rule": id}` `{"cmd": "fw-apply"}` `{"cmd": "resume", "app": id, "pause_gen": n}` `{"cmd": "test-step", "rule": id, "step": id, "config_sha": "配置文件的 SHA-256"}` `{"cmd": "stop"}`

- 回复是 `{"ok": true, "data": …}` 或 `{"ok": false, "error": "中文说明", "code": "…"}`。请求多出字段时返回 `bad_request`。
- `ping` 回复 `{"pong": true, "version": "0.5.0", "boot_id": "…", "phase": "starting" | "running" | "stopping", "pid": n}`（`version` 是示例，取当前的包版本，见 §8「状态」），启动和停止期间也应答。`ratatoskrctl ping [--json]` 的退出码：0 运行中，3 确认没有运行，4 启动或停止中，5 运行中但忙（连接数已满，`--json` 输出 `{"running": true, "code": "busy"}`），1 无法判断（不应答、权限、协议错误、超时）；只有 3 表示没有运行。启动、停止和看门狗脚本只在持续得到 1（不应答、超时）时才强制结束进程，得到 4、5、权限或协议错误时不会。安装脚本用 `version`、`boot_id` 和 `pid` 确认答话的是刚安装的新进程。
- `resume` 的 `pause_gen` 可省略（旧客户端）；带上时只恢复这一次暂停。回复 `{"resumed": bool, "stale": bool, "pause_gen": n | null}`，`stale` 表示暂停已经换了一次。
- `test-step` 见 §3「test_step」：在规则的流程线程上执行一次，回复 `{"result": StepResult}`，最多等 900 秒。`config_sha` 是调用方确认的配置文件的 SHA-256：入队前磁盘上的文件已不是这一份时返回 `config_conflict`；文件是这一份、但守护进程还没加载时返回 `config_stale`；流程线程取出时已加载的配置或磁盘文件不再是这一份，返回 `config_conflict`，不执行。命令行 `ratatoskrctl test-step` 用调用时磁盘文件的 SHA-256。
- 守护进程同时最多服务 8 个连接；这 8 个都占着时，另有 4 个连接只服务 `ping` 和 `stop`（其他请求收到 `busy`），所以请求堆积时仍能确认运行状态和停止守护进程。再多出的连接立即收到 `busy`。

调用方看到的错误代码（`ctl::CallError::code`）：

| 代码 | 含义 |
|---|---|
| `not_running` | 没有套接字或无人监听，而且 pid 文件里的进程不在。只有这种情况可以认为守护进程没有运行 |
| `unavailable` | 套接字连不上，但守护进程的进程还在 |
| `permission` | 没有权限连接套接字 |
| `timeout` | 等待回复超时 |
| `protocol` | 回复不是 JSON，或连接没有回复就关闭了 |
| `io` | 其他读写错误，包括回复超过 4 MiB |
| 守护进程给出的代码 | `starting`、`stopping`、`busy`、`bad_request`、`too_large`、`timeout`、`no_rule`、`no_mapping`、`queue_failed`、`reload_failed`、`fw_failed`；`test-step` 另有 `no_step`、`config_stale`、`config_conflict`、`not_running`、`needs_review`、`disabled` |
