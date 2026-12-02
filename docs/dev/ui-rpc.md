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
{"v": 1, "rid": "…", "target": "…", "state": "error", "error": {"message": "中文说明"}}
{"v": 1, "rid": "…", "target": "…", "state": "running"}
```

`error.message` 来自后端，是中文。后端产生的其他说明文字也只有中文（`Check.detail`、`NatReport.summary`、`ActionResult.message`、规则的 `error` 和 `keepalive` 等），因为路由器上的消息统一用中文；`--lang` 目前不改变它们，页面原样显示。桥接脚本自己产生的错误用 `error.code`（`bridge_bad_request`、`bridge_backend_missing`、`bridge_crashed`、`bridge_dbus`），页面翻译这些代码。结果文件 10 分钟后被清理。

## 2. 状态文件

守护进程运行时维护 `/_temp/ratatoskr_status.json`，内容和 `status` 目标的 `data.status` 相同（`crates/ratatoskr-core/src/daemon.rs` 的 `Status`）。映射、DNAT、动作开始和结束、每 30 秒的自检都会刷新它。守护进程正常退出时删除它；进程崩溃时它会留下，所以页面每 30 秒和每次操作后调用一次 `status` 确认守护进程还在运行。

## 3. 目标

| 目标 | 模式 | 输入 | `data` |
|---|---|---|---|
| `load` | s | 无 | 见下文 |
| `status` | s | 无 | `{"running": false}` 或 `{"running": true, "status": Status}` |
| `save` | s | `{"config": Config, "clear": [秘密路径]}` | `{"saved": false, "issues": [Issue]}` 或 `{"saved": true, "reloaded": true \| false \| "错误说明"}` |
| `enable` | s | 无 | `{"enabled": true, "running": bool}`（桥接脚本处理：设置 `ratatoskr_enable=1` 并启动守护进程） |
| `disable` | s | 无 | `{"enabled": false, "running": false}`（停止守护进程并删除 DNAT 链） |
| `probe` | s | `{"rule": id}` | `null` |
| `resync` | s | `{"rule": id}` | `null` |
| `fw_apply` | s | 无 | `null` |
| `logs` | s | `{"lines": n}`（默认 200，最多 2000） | `{"lines": [string]}` |
| `events` | s | `{"rule": id}` | `{"events": [EventRecord]}`，最新的在前 |
| `test_action` | a | `{"rule": id, "action": id}` | `ActionResult`，只试一次，用已保存的配置和当前映射 |
| `doctor` | a | 无 | `[Check]` |
| `nat_check` | a | `{"proto": "udp" \| "tcp", "port": n}`（0 表示随机端口） | `NatReport` |
| `ssh_keygen` | s | `{"force": bool}` | `{"pubkey": string}` |
| `ssh_import` | s | `{"key": 私钥文本}` | `{"pubkey": string}` |
| `ssh_trust` | a | `{"target": "user@host", "port": n}`（`port` 可省略，默认 22） | `{"lines": [string]}`（含主机密钥指纹） |
| `import_lucky` | a | `{"url": string, "token": string}` 或 `{"json": 导出文本}` | `{"imported": [规则 id], "skipped": [{"name", "reason"}]}` |
| `ui` | s | `{"lang": "zh-CN" \| "en", "mode": "dark" \| "light" \| "system"}` | 同输入 |

`probe`、`resync`、`fw_apply` 需要守护进程在运行，否则返回错误「守护进程未运行」。`test_action` 只读取已保存的配置：页面在测试前先保存。

### `load`

```json
{
  "config": Config,              // 秘密字段已清空
  "secrets": ["channels/bark/key", "rules/qb/actions/gist/token", "…"],
  "enabled": true,
  "running": true,
  "version": "0.1.0",
  "wan": "ppp0",
  "ssh_pubkey": "ssh-ed25519 AAAA… ratatoskr@…" | null,
  "ui": {"lang": "" | "zh-CN" | "en", "mode": "" | "dark" | "light" | "system"},
  "defaults": {"stun_servers": [...], "keepalive_hosts": [...]},
  "template_vars": {"notify": [...], "url": [...], "text": [...], "shell": [...]}
}
```

`ui` 为空字符串表示用户还没选过：语言默认 zh-CN，外观默认跟随系统。`running` 表示守护进程在控制套接字上应答了 `status`。

## 4. 秘密字段

秘密路径的格式：

- `channels/<渠道 id>/key`（Bark）、`channels/<id>/token`（Telegram）、`channels/<id>/url`（Webhook）
- `channels/<id>/headers/<头名称>`，只限 `secret: true` 的头
- `rules/<规则 id>/actions/<动作 id>/token`（Gist）
- `rules/<规则 id>/actions/<动作 id>/headers/<头名称>`（HTTP 动作里 `secret: true` 的头）

页面收到的配置里这些值是空字符串。`secrets` 列出已经保存了值的路径。页面规则：

- 已保存的秘密字段显示为空的密码框，占位文字写「已保存，留空则不变」。
- 用户输入新值就提交新值。留空提交时，后端保留旧值。
- 用户点「清除」时，把路径加入 `clear`，并提交空值。
- 改了渠道 id、规则 id、动作 id 或头名称后，路径变了，旧值不会跟过去：页面提示需要重新输入。

## 5. 校验结果

`Issue` 是 `{"path": "rules.0.local_port", "code": "invalid_port"}`。路径用 `.` 分隔，数组用下标。代码：

`unsupported_schema` `required` `invalid_id` `duplicate_id` `duplicate_port` `invalid_name` `invalid_port` `invalid_interface` `invalid_server` `invalid_url` `invalid_lan_ip` `invalid_value` `invalid_template` `out_of_range` `too_long` `too_many` `unknown_channel`

页面在对应字段下显示翻译后的说明。找不到对应字段时，在保存按钮旁列出路径和说明。

## 6. 模板

动作文本用 `{{name}}` 引用变量。各处可用的变量见 `load.template_vars`：

- `notify`：通知标题和正文
- `url`：HTTP 动作的 URL，值会做百分号编码
- `text`：请求体、头的值、Gist 内容、Webhook 正文
- `shell`：SSH 命令，只含校验过的地址、端口和 ID

`script` 动作不用模板，脚本从环境变量读取：`PUBLIC_IP` `PUBLIC_PORT` `PUBLIC_ADDR` `OLD_IP` `OLD_PORT` `RULE` `RULE_NAME` `PROTO` `LOCAL_PORT` `EVENT` `TARGET`。

## 7. 数据结构来源

| 结构 | 文件 |
|---|---|
| `Config` `General` `Channel` `Rule` `Dnat` `Action` `Issue` | `crates/ratatoskr-core/src/config.rs` |
| `Status` `RuleStatus` `LiveRule` `FwStatus` | `crates/ratatoskr-core/src/daemon.rs` |
| `EventRecord` `ActionResult` `Mapping` | `crates/ratatoskr-core/src/state.rs` |
| `Check` `NatReport` | `crates/ratatoskr-core/src/diag.rs` |
| 目标分发 | `crates/ratatoskrctl/src/rpc.rs` |
| 桥接脚本 | `plugin/ratatoskr/scripts/ratatoskr_config.sh` |
