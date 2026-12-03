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
{"v": 1, "rid": "…", "target": "…", "state": "running", "data": { … }}
```

带 `data` 的 `running` 是异步调用在结果之前报告的进度，目前只有 `plex_link` 使用。页面读到后更新显示，继续等结果。

`error.message` 来自后端，是中文。后端产生的其他说明文字也只有中文（`Check.detail`、`NatReport.summary`、`ActionResult.message`、规则的 `error` 和 `keepalive` 等），因为路由器上的消息统一用中文；`--lang` 目前不改变它们，页面原样显示。桥接脚本自己产生的错误用 `error.code`（`bridge_bad_request`、`bridge_backend_missing`、`bridge_crashed`、`bridge_dbus`），页面翻译这些代码。结果文件 10 分钟后被清理。

## 2. 状态文件

守护进程运行时维护 `/_temp/ratatoskr_status.json`，内容和 `status` 目标的 `data.status` 相同（`crates/ratatoskr-core/src/daemon.rs` 的 `Status`）。映射、DNAT、流程开始和结束、每 30 秒的自检都会刷新它。守护进程正常退出时删除它；进程崩溃时它会留下，所以页面每 30 秒和每次操作后调用一次 `status` 确认守护进程还在运行。

## 3. 目标

| 目标 | 模式 | 输入 | `data` |
|---|---|---|---|
| `load` | s | 无 | 见下文 |
| `status` | s | 无 | `{"running": false}` 或 `{"running": true, "status": Status}` |
| `save` | s | `{"config": Config, "clear": [秘密路径]}` | `{"saved": false, "issues": [Issue]}` 或 `{"saved": true, "reloaded": true \| false \| "错误说明", "restarted": [Started]}`，见下文 |
| `enable` | s | 无 | `{"enabled": true, "running": bool}`（桥接脚本处理：设置 `ratatoskr_enable=1` 并启动守护进程） |
| `disable` | s | 无 | `{"enabled": false, "running": false}`（停止守护进程并删除 DNAT 链） |
| `probe` | s | `{"rule": id}` | `null` |
| `resync` | s | `{"rule": id}` | `null` |
| `fw_apply` | s | 无 | `null` |
| `logs` | s | `{"lines": n}`（默认 200，最多 2000） | `{"lines": [string]}` |
| `events` | s | `{"rule": id}` | `{"events": [EventRecord]}`，最新的在前 |
| `test_step` | a | `{"rule": id, "step": id}` | `StepResult`，只试一次，用已保存的配置和当前映射。通知步骤的标题说明是「测试」 |
| `doctor` | a | 无 | `[Check]` |
| `nat_check` | a | `{"proto": "udp" \| "tcp", "port": n}`（0 表示随机端口） | `NatReport` |
| `ssh_keygen` | s | `{"force": bool}` | `{"pubkey": string}` |
| `ssh_import` | s | `{"key": 私钥文本}` | `{"pubkey": string}` |
| `ssh_trust` | a | `{"target": "user@host", "port": n}`（`port` 可省略，默认 22） | `{"lines": [string]}`（含主机密钥指纹） |
| `import_lucky` | a | `{"url": string, "token": string}` 或 `{"json": 导出文本}` | `{"imported": [规则 id], "skipped": [{"name", "reason"}]}` |
| `test_channel` | a | `{"channel": id}` | `{"message": string}`，用已保存的配置发一条测试通知 |
| `app_check` | a | `{"app": id}` | `AppCheck`，见下文。只读，用已保存的配置 |
| `plex_link` | a | `{"app": id}` | `{"linked": true}`；进度 `data` 是 `{"code", "url", "expires_in"}`，见下文 |
| `ui` | s | `{"lang": "zh-CN" \| "en", "mode": "dark" \| "light" \| "system"}` | 同输入 |

`probe`、`resync`、`fw_apply` 需要守护进程在运行，否则返回错误「守护进程未运行」。`test_step`、`test_channel`、`app_check`、`plex_link` 只读取已保存的配置：页面在测试或关联前先保存。

### `save`

`restarted` 列出这次保存启动的 STUN 会话，包括设置变了的、刚启用的和新规则：`{"id": 规则 id, "session": n, "saved": "1.2.3.4:5678" | null}`。`saved` 是保存前已存的映射，没有时为 `null`。`reloaded` 不是 `true` 时它是空数组。

状态里每条规则的 `session` 是当前会话的编号，每次启动会话都会变大，没有会话时为 0。页面等到某条规则的 `session` 不小于回复里的值、`phase` 是 `mapped` 时，比较 `mapped` 和 `saved`：相同表示公网地址没变，不执行流程，也不推送；不同表示守护进程会执行规则的流程。

页面判断哪些已保存的规则会重启时，按 `daemon.rs` 的 `SessionKey` 比较；`web/src/core/config.ts` 的 `sessionKey` 是它的副本，两边要一起改。

### `load`

```json
{
  "config": Config,              // 秘密字段已清空
  "secrets": ["channels/bark/key", "rules/qb/steps/gist/token", "…"],
  "enabled": true,
  "running": true,
  "version": "0.1.0",
  "wan": "ppp0",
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

`lan_ip` 是路由器的局域网地址（nvram `lan_ipaddr`），引导文字用它。`defaults.templates` 是内置模板：配置里的模板为空时用它们，页面用它们做占位和「恢复默认」。

`ui` 为空字符串表示用户还没选过：语言默认 zh-CN，外观默认跟随系统。`running` 表示守护进程在控制套接字上应答了 `status`。

## 4. 秘密字段

秘密路径的格式：

- `channels/<渠道 id>/key`（Bark）、`channels/<id>/token`（Telegram）、`channels/<id>/url`（Webhook）
- `channels/<id>/headers/<头名称>`，只限 `secret: true` 的头
- `apps/<连接 id>/api_key`、`apps/<连接 id>/password`（qBittorrent）；`apps/<连接 id>/password`（Download Station）；`apps/<连接 id>/token`、`apps/<连接 id>/device_key`（Plex）
- `rules/<规则 id>/steps/<步骤 id>/token`、`rules/<规则 id>/steps/<步骤 id>/secret`（Gist）
- `rules/<规则 id>/steps/<步骤 id>/headers/<头名称>`（HTTP 步骤里 `secret: true` 的头）

页面收到的配置里这些值是空字符串。`secrets` 列出已经保存了值的路径。页面规则：

- 已保存的秘密字段显示为空的密码框，占位文字写「已保存，留空则不变」。
- 用户输入新值就提交新值。留空提交时，后端保留旧值。
- 用户点「清除」时，把路径加入 `clear`，并提交空值。
- 改了渠道 id、连接 id、规则 id、步骤 id 或头名称后，路径变了，旧值不会跟过去：页面提示需要重新输入。

## 5. 校验结果

`Issue` 是 `{"path": "rules.0.local_port", "code": "invalid_port"}`。路径用 `.` 分隔，数组用下标。代码：

`unsupported_schema` `required` `invalid_id` `duplicate_id` `duplicate_port` `invalid_name` `invalid_port` `invalid_interface` `invalid_server` `invalid_url` `invalid_lan_ip` `invalid_value` `invalid_template` `out_of_range` `too_long` `too_many` `unknown_channel` `unknown_app` `app_mode` `app_in_use` `invalid_stage` `no_default_channel`

- `unknown_app`：`app` 步骤引用的连接不存在。
- `app_mode`：规则的 DNAT 模式不适合这个连接（路径是 `rules.N.dnat.mode`）。监听类（qBittorrent、Download Station）要 `follow`，发布类（Plex）要 `fixed`。
- `app_in_use`：这个连接已经被另一条启用的规则使用（路径是 `rules.N.steps.M.app`）。
- `invalid_stage`：步骤不能放在这个阶段（路径是 `rules.N.steps.M.stage`），见 §9。
- `no_default_channel`：通知步骤没有指定渠道，全局又没有默认渠道（路径是 `rules.N.steps.M.channel`）。

页面在对应字段下显示翻译后的说明。找不到对应字段时，在保存按钮旁列出路径和说明。

## 6. 模板

步骤和通知的文本用 `{{name}}` 引用变量。各处可用的变量见 `load.template_vars`：

- `notify`：通知标题和正文、Bark `copy`、Webhook 正文（Webhook 正文里的值按 JSON 字符串转义）。另有 `{{headline}}`（事件的一句话说明）、`{{note}}`（规则备注）、`{{down_for}}`（中断时长）、`{{error}}`（STUN 错误）。一行里的变量全部为空时，这一行不发送
- `url`：HTTP 步骤的 URL，值会做百分号编码
- `text`：请求体、头的值、Webhook 正文
- `gist`：Gist 内容。变量同 `text`，另有 `{{secret}}`，取步骤自己的秘密字段 `secret`（例如代理密码）。内容用了 `{{secret}}` 而 `secret` 没有值时，保存报 `required`
- `shell`：SSH 命令，只含校验过的地址、端口和 ID

`script` 步骤不用模板，脚本从环境变量读取：`PUBLIC_IP` `PUBLIC_PORT` `PUBLIC_ADDR` `OLD_IP` `OLD_PORT` `RULE` `RULE_NAME` `PROTO` `LOCAL_PORT` `EVENT` `TARGET`。

## 7. 数据结构来源

| 结构 | 文件 |
|---|---|
| `Config` `General` `Channel` `Rule` `Dnat` `Alerts` `Step` `Issue` | `crates/ratatoskr-core/src/config.rs` |
| `Status` `RuleStatus` `LiveRule` `FwStatus` | `crates/ratatoskr-core/src/daemon.rs` |
| `EventRecord` `StepResult` `Mapping` | `crates/ratatoskr-core/src/state.rs` |
| `Check` `NatReport` | `crates/ratatoskr-core/src/diag.rs` |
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
- Plex：`device_key` 是关联 plex.tv 后保存的设备密钥（Ed25519 PKCS#8，base64），只由 `plex_link` 写入。它非空时连接向 plex.tv 换取服务器令牌，`token` 不用。两个都为空时按免认证网络访问。页面不能填写 `device_key`；换成其他认证方式时，页面把它的路径加入 `clear`。
- Download Station 的证书：`tls_name` 按内置根证书校验，可以和 `url` 的主机不同；`fingerprint` 是服务器公钥（SPKI）SHA-256 的 64 位小写十六进制，填了就只认这个公钥。两个都空、`url` 又是 IP 时，HTTPS 连接会失败，「检查连接」返回公钥指纹供用户确认。`http://` 不校验证书。

### 状态

`Status` 增加：

```json
{
  "apps": [{"id": "qb", "paused": false, "reason": "", "since": 0, "checked": 1767225600, "port": 40001, "error": ""}],
  "notify": {"time": 1767225600, "ok": true, "message": "Bark 已接受"}
}
```

- `paused` 为 true 时，连接因认证失败暂停，`reason` 是中文原因，`since` 是暂停时间。「检查连接」认证通过或修改连接后恢复。
- `checked`、`port`、`error` 是最近一次对账的时间、读到的端口和中文错误（`port` 可能是 `null`）。
- `notify` 是最近一次全局通知的结果；还没发过时是 `null`。

`RuleStatus` 增加 `down_since`：STUN 连续失败的开始时间，0 表示没有中断。

`EventRecord` 增加 `notice`：系统通知的处理结果（中文），例如「已通知」「已并入通知步骤」「同一失败已通知过」「离线类失败，重试仍失败才通知」，没有系统通知时为空。事件类型增加 `retry`（失败后的自动重试）和 `drift`（对账发现端口不一致）。

`StepResult` 增加 `class`：失败分类，`offline`、`auth`、`mismatch`、`setup` 或空。

### `plex_link`

1. 后端用连接已保存的设备密钥；没有就生成一把 Ed25519 密钥。
2. 后端向 plex.tv 申请关联码（`POST https://clients.plex.tv/api/v2/pins`，带设备公钥 JWK），然后把结果文件写成带进度的 `running`：`{"code": "K7QX", "url": "https://plex.tv/link/?pin=K7QX", "expires_in": 900}`。
3. 后端每 4 秒用设备密钥签的 JWT 查一次关联码。连不上 plex.tv 时继续等。
4. 用户在 plex.tv/link 输入关联码后，后端在配置锁里把 `device_key` 写进配置，让守护进程重新加载，返回 `{"linked": true}`。
5. 关联码过期（`expires_in`，限制在 60 秒到 30 分钟）时返回错误「关联码已过期，请重新关联」。

页面停止等待不会中止路由器上的进程，它等到关联码过期才退出。关联成功后页面重新 `load`，再检查连接。

服务器令牌和 plex.tv 令牌只存在内存里：plex.tv 令牌（7 天有效）按需用设备密钥续期，服务器令牌从 `GET /api/v2/resources` 里按服务器的 `machineIdentifier` 取。Plex 服务器返回 401 时，连接重新取一次令牌再试。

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

| key | code |
|---|---|
| `reach` | `ok`；`refused` `timeout` `dns` `error`（`params.message`）`http_status`（`params.status`）`bad_response` |
| `tls` | `public`（`params.name`）`pinned`；`untrusted`（`params.spki`）`pin_mismatch`（`params.spki`）；`plain_http`（status 为 `warn`） |
| `auth` | `api_key` `login` `whitelist` `plex_tv` `token` `allowed_network`；`bad_key`（`params.status`）`bad_credentials` `banned` `unauthorized`（`params.status`）`unlinked` `no_server` `not_owner` `plextv_offline`（`params.message`）`dsm`（`params.code`）；`skipped` |
| `permission` | `ok`；`not_admin` `forbidden` |
| `port` | `ok`（`params.port`） |
| `random_port` | `ok`；`on`（warn） |
| `upnp` | `ok`；`on`（warn） |
| `manual_port` | `ok`；`off`（fail） |

前一项失败时，后面依赖它的项是 `skip`。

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

- `alerts` 决定这条规则的系统通知（联动失败和恢复、STUN 中断和恢复）发往哪里：`global` 用默认渠道，`custom` 用 `channels`（不能为空），`off` 不发。
- `stage` 是 `sync`、`publish` 或 `notify`。`notify` 步骤只能在 `notify`；`gist` 只能在 `publish`；`app` 由连接决定，监听类在 `sync`，Plex 在 `publish`；`http`、`ssh`、`script` 在 `sync` 或 `publish`。不符合时报 `invalid_stage`。
- 执行顺序：`sync` 阶段的步骤，DNAT 切换，`publish` 阶段，最后 `notify` 阶段。同一阶段内按数组顺序。DNAT 只在 `follow` 模式下切换，`sync` 阶段有失败时保持原目标。
- `stop_on_failure` 为 true 的步骤失败后，跳过后面所有非通知步骤。
- 通知步骤的 `channel` 为空表示默认渠道；`title`、`body` 为空时用 `success` 模板。通知步骤只在前面的步骤全部成功时发送，按自己的 `retries` 重试。
- `review` 为 true 的步骤（从 Lucky 导入）不执行，直到页面确认后写回 false。

### 升级

守护进程启动时，在配置锁里把 schema 1 的配置转换成 schema 2，先把原文件复制为 `config.v1.json`（0600）。守护进程没有运行时，`save`、Plex 关联和 Lucky 导入在写入前做同样的转换和备份。转换规则见 PLAN §4.8「配置」。有损的地方写进日志。页面只提交 schema 2，旧页面提交 schema 1 时 `save` 报 `unsupported_schema`。

### 事件

`EventRecord.steps` 按执行顺序列出 `StepResult`，取代 `actions` 和 `dnat`。每个结果带 `stage`。DNAT 切换记成 `{"id": "dnat", "type": "dnat", "stage": "dnat"}`：成功时 `message` 是「→ 目标」，同步阶段没有全部成功时是 `skipped`。0.4.0 之前的事件只有 `actions`，读出来是没有 `stage` 的步骤结果。
