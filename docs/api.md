# 本机 HTTP API 契约（v1）

界面（WebView2 页面）与后端之间的唯一通道。服务只供本机窗口使用，不是公开 Web 服务。

## 1. 监听

- 只绑定 `127.0.0.1`。默认端口 `38417`（低于 Windows 临时端口范围 49152–65535，且不在常见保留段内）；命令行 `--port <n>` 可覆盖，测试可用 `0` 让系统分配。
- 下文 `{port}` 指实际绑定的端口号。

## 2. 会话令牌

- 每次启动用操作系统安全随机数生成 32 字节，编码为 64 位小写十六进制字符串。
- 令牌只通过首页 HTML 下发：`GET /` 返回的页面包含 `<meta name="assistant-token" content="{token}">`。不提供单独获取令牌的接口。
- 令牌防御的是网页跨站请求；它不能防御本机其他进程，这一点写入 `SECURITY.md`。

## 3. 安全检查（按顺序执行，命中即返回）

| 顺序 | 适用范围 | 条件 | 失败响应 |
| --- | --- | --- | --- |
| 1 | 所有请求 | 请求头 `Host` 必须**逐字节等于** `127.0.0.1:{port}`；缺失也算失败 | 403 `forbidden_host` |
| 2 | 所有非 GET/HEAD 请求 | 若存在 `Origin` 头，其值必须是 `http://127.0.0.1:{port}`、`http://127.0.0.1` 或 `null` 之一；不存在 `Origin` 头时通过 | 403 `forbidden_origin` |
| 3 | `/api/v1/` 下除 `GET /api/v1/ping` 以外的所有请求 | 请求头 `X-Assistant-Token` 必须与令牌相等（常量时间比较） | 403 `invalid_token`，响应体额外含 `"session_expired": true` |
| 4 | 所有带请求体的请求 | `Content-Length` 不得超过 1 048 576 字节；实际读到的字节数也不得超过该值 | 413 `payload_too_large` |
| 5 | `/api/v1/` 下的 POST | 请求体为空时视为 `{}`；否则必须是 UTF-8 JSON **对象** | 400 `invalid_request` |

- `HEAD` 与 `GET` 适用相同规则（包括 `HEAD /api/v1/ping` 免令牌），响应不含正文。
- `Host`、`Origin`、`X-Assistant-Token` 任一出现多次，按对应规则判为失败。
- 请求体超限后，服务端继续丢弃至多 8 MiB 或 5 秒的剩余数据再回 413，避免连接被重置导致客户端看不到错误。

`Origin` 接受 `http://127.0.0.1` 和 `null`，是因为 WebView2 对页面发起的请求可能改写 Origin；真正的防线是第 3 条令牌。

## 4. 通用响应头

**每一个**响应（包括错误、静态资源、404）都必须带：

```
Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'
X-Content-Type-Options: nosniff
Cache-Control: no-store
Referrer-Policy: no-referrer
X-Frame-Options: DENY
```

## 5. 错误格式

```json
{"error": {"code": "invalid_token", "message": "会话已失效，请重新打开助手页面。"}, "session_expired": true}
```

`session_expired` 只在 `invalid_token` 时出现。`Content-Type: application/json; charset=utf-8`。

`message` 只取决于 code。具体原因放在顶层附加字段中，界面可以选择显示：

- `detail`（字符串）：`invalid_request`、`not_found`、`conflict`、`disabled`、`internal` 的具体原因，例如缺少哪个字段、哪个规则 id 不存在、游戏读取失败的原因。
- `errors`（数组）：只在 `rule_invalid` 时出现，每项为 `{"path": "<JSON 路径>", "message": "<中文说明>"}`，一次列出全部错误。路径相对于请求中的规则（`rule.` 开头）、规则文档（`document.` 开头，用于导入）或保存后的文档（`rules[<下标>].` 开头）。

```json
{"error": {"code": "rule_invalid", "message": "规则校验失败。"}, "errors": [{"path": "rule.min_hits", "message": "……"}]}
```

| HTTP | code | message（固定中文） |
| --- | --- | --- |
| 400 | `invalid_request` | 请求格式无效。 |
| 400 | `rule_invalid` | 规则校验失败。 |
| 400 | `first_apply_single` | 第一次应用只允许一项，成功后才允许批量。 |
| 403 | `forbidden_host` | 仅限本机访问。 |
| 403 | `forbidden_origin` | 操作来源无效，请重新打开助手页面。 |
| 403 | `invalid_token` | 会话已失效，请重新打开助手页面。 |
| 403 | `online_character` | 当前是在线角色，设置中未允许对在线角色写入。 |
| 404 | `not_found` | 资源不存在。 |
| 405 | `method_not_allowed` | 不支持的请求方法。 |
| 409 | `busy` | 当前操作尚未完成，请稍候。 |
| 409 | `conflict` | 文档已被修改或无法写入，请刷新后重试。 |
| 409 | `no_update` | 没有可安装的更新。 |
| 409 | `not_connected` | 尚未连接游戏，或还没有读取到快照。 |
| 409 | `stale_snapshot` | 快照已更新，请先查看最新的预览。 |
| 410 | `disabled` | 该功能已关闭。 |
| 413 | `payload_too_large` | 请求过大。 |
| 500 | `internal` | 内部错误。 |
| 500 | `write_failed` | 写操作失败。 |

后续接口可以新增 code，但不得改变上表已有 code 的含义。

- `conflict`：`expected_revision` 与磁盘上的文档不符，或文档 `schema` 比本程序新、禁止覆盖。
- `not_connected`：需要游戏数据的接口在未连接、或连接后尚未读到快照与枚举目录时调用。
- 游戏读取失败（包括已连接的游戏进程退出）使用 `internal`，原因在 `detail` 中。
- M7 写操作的错误码见第 10.4 节；`stale_snapshot`、`write_failed`、`first_apply_single` 带 `detail`。
- `no_update`（M9a，第 11 节）带 `detail`。

## 6. 静态资源

- 资源在编译期内嵌进二进制（`rust-embed`），运行时不读磁盘。
- `GET /` 返回 `index.html`，`Content-Type: text/html; charset=utf-8`，把页面中的占位符 `{{ASSISTANT_TOKEN}}` 替换为令牌、`{{APP_VERSION}}` 替换为版本号。
- `GET /assets/<文件名>` 返回其他资源。只允许以下扩展名，其他一律 404：

| 扩展名 | Content-Type |
| --- | --- |
| `.js` | `text/javascript; charset=utf-8` |
| `.css` | `text/css; charset=utf-8` |
| `.svg` | `image/svg+xml` |
| `.png` | `image/png` |
| `.ico` | `image/x-icon` |
| `.woff2` | `font/woff2` |

- 文件名含 `..`、反斜杠、`%2e`/`%2f`/`%5c`（大小写不敏感）或任何不在内嵌清单里的名称，返回 404。

## 7. 单实例

启动时先探测 `http://127.0.0.1:{port}/api/v1/ping`（不走系统代理，超时 1 秒）。响应 JSON 中 `app == "deskrawl_auto"` 时认为已有实例在运行：新进程请求旧实例激活窗口（`POST /api/v1/window/activate`，需令牌，因此改用 Windows 命名事件，见 M6）后退出。

M1 只需提供探测函数：返回 `Some(PingInfo)` 或 `None`，任何网络错误、超时、非 200、JSON 不符都返回 `None`。

M6 起 `deskrawl_auto` 按 `app-spec.md` 第 1.3 节判定单实例：以数据目录的单写者锁为准，通过命名事件激活旧实例，启动时不再探测端口。同一端口上已有其他实例（数据目录不同）时，绑定失败并报端口被占用。`probe` 仍保留为库函数。

## 8. M1 实现范围

| 方法 | 路径 | 令牌 | 请求 | 响应 200 |
| --- | --- | --- | --- | --- |
| GET | `/` | 否 | — | 首页 HTML |
| GET | `/assets/<file>` | 否 | — | 静态资源 |
| GET | `/api/v1/ping` | 否 | — | `{"app":"deskrawl_auto","api":1,"version":"<版本>","pid":<进程号>}` |
| POST | `/api/v1/shutdown` | 是 | `{}` | `{"ok":true}`；响应发送完毕后触发服务优雅退出 |

`/api/v1/` 下其他路径：安全检查通过后返回 404 `not_found`。已存在的路径用错方法返回 405。

## 9. 后续接口（契约草案，实现时再细化字段）

所有接口都需要令牌。耗时操作返回 `202 {"operation_id": "<uuid>"}`，进度经 `GET /api/v1/events`（Server-Sent Events）推送，也可轮询 `GET /api/v1/state`。

| 方法 | 路径 | 里程碑 | 说明 |
| --- | --- | --- | --- |
| GET | `/api/v1/state` | M6 | 连接状态、当前操作、监控与托管概况 |
| GET | `/api/v1/events` | M6 | SSE：state、operation、log 等事件；M7 增加 `receipt` |
| POST | `/api/v1/game/connect`、`/game/disconnect` | M6 | `{pid?}` → 202 |
| GET | `/api/v1/game/snapshot` | M6 | 背包、仓库、角色快照 |
| POST | `/api/v1/game/launch`、`/game/close` | M7 | `{confirm:true}` → 202 |
| GET | `/api/v1/catalog` | M5 | 装备、词条、部位、词条池 |
| GET | `/api/v1/rules` | M5 | 规则列表 |
| POST | `/api/v1/rules/save` | M5 | 规则对象 → `{rule}`；含命中门槛可达性校验 |
| POST | `/api/v1/rules/delete` | M5 | `{ids, equipment_key}` → `{deleted}`，全部成功或全部不变 |
| POST | `/api/v1/rules/import` | M5 | `{payload, enabled}` → `{imported}` |
| GET | `/api/v1/rules/export` | M5 | 规则文件 |
| POST | `/api/v1/rules/copy` | M5 | `{source_key, target_key, rule_ids?, replace?, expected_target_ids?}` → `{copied, skipped, replaced}` |
| POST | `/api/v1/rules/preview` | M5 | `{rule}` → 当前快照中命中的物品 |
| POST | `/api/v1/inventory/lock`、`/unlock` | M7 | 已实现，见第 10 节 |
| POST | `/api/v1/rules/apply` | M7 | 已实现，见第 10 节 |
| GET | `/api/v1/receipts`、`/receipts/{id}` | M7 | 已实现，见第 10 节 |
| POST | `/api/v1/inventory/move` | 待定 | `{items, target}` → 202，含回执；M7 不实现（`write-spec.md`） |
| POST | `/api/v1/monitor` | M6 | `{enabled}` |
| GET/POST | `/api/v1/adapt` | M4 | 来源、当前适配、核验结果；`{action: list\|load\|verify\|generate\|unload, source?}` |
| GET/POST | `/api/v1/adapt/trust` | M4 | 信任库；`{action: add\|remove, key?}` |
| GET/POST | `/api/v1/managed` | M8 | 已实现，见第 12 节 |
| POST | `/api/v1/managed/run`、`/pause`、`/stop`、`/reset` | M8 | 已实现，见第 12 节 |
| POST | `/api/v1/market/quotes` | M9b | `{items}` → 公开行情；预研后暂缓，未实现（`steam-spike.md`、P-008） |
| GET/POST | `/api/v1/market/settings` | M9b | `{currency_id}`；同上，未实现 |
| GET | `/api/v1/auction/state` | M9 | 上架与出售状态 |
| POST | `/api/v1/auction/preview`、`/start`、`/cancel` | M9 | 预览 / 202 |
| POST | `/api/v1/steam/login`、`/logout` | M9 | 只能在独立窗口内登录；不接受账号密码参数 |
| GET/POST | `/api/v1/settings` | M6 | 助手设置 |
| POST | `/api/v1/settings/reset` | M6 | `{section}`，先备份再重置 |
| POST | `/api/v1/settings/open-folder` | M6 | 只打开固定数据目录，不接受路径参数 |
| GET | `/api/v1/logs` | M6 | `?category&query&before&limit` 分页 |
| GET/POST | `/api/v1/update`、`/update/check`、`/update/install` | M9a | 已实现，见第 11 节 |
| POST | `/api/v1/window/draft`、`/window/activate` | M6 | 仅窗口模式 |
| POST | `/api/v1/window/hotkey-capture` | M9a | 已实现，见第 11 节 |

## 10. M7 写操作：锁定与解锁

流程、模式与安全要求以 `write-spec.md` 为准，应用层约定见 `app-spec.md` 第 8 节。本节是接口契约。

### 10.1 接口

| 方法 | 路径 | 请求 | 响应 |
| --- | --- | --- | --- |
| POST | `/api/v1/inventory/lock`、`/inventory/unlock` | `{"mode": "dry_run"\|"test"\|"apply", "items": [{"container": "inventory"\|"storage", "index": <格子>, "uid_digest": "<16 位十六进制>"\|null}]}` | 202 `{"operation_id", "receipt_id"}` |
| POST | `/api/v1/rules/apply` | `{"mode", "expected_snapshot": "<快照 captured_at>"}` | 202 `{"operation_id", "receipt_id"}` |
| GET | `/api/v1/receipts` | `?limit=1–200（默认 50）&before=<回执 ID>` | `{"receipts": [回执…]}`，新到旧 |
| GET | `/api/v1/receipts/{id}` | — | 回执；不存在为 404 `not_found` |

- `items`：1–50 项，同一格子不得重复；`uid_digest` 取自快照中该格子的 `uid_digest`，没有 uid 的格子传 `null`。
- `test` 只接受恰好一项：写入、读回、恢复原值，不置待保存标志、不备份。
- `rules/apply` 按当前规则与快照计算锁定计划（只含命中、需要执行的锁定，`Unknown` 不执行），超过 50 项时只执行前 50 项并在回执 `truncated` 中给出余数。快照的 `captured_at` 与 `expected_snapshot` 不同时返回 `stale_snapshot`；已启用规则中有无效规则时返回 `conflict`；计划为空时返回 `invalid_request`。
- 校验顺序：请求格式、已连接、`test` 的项数、没有进行中的操作、写入结构与游戏状态可读、在线角色是否允许、第一次 `apply` 是否只有一项。通过后才创建回执与操作；单项的前置检查结果记在回执中，不作为 HTTP 错误。
- 写操作是种类为 `write` 的操作，`operation` 事件带 `receipt`（回执 ID）。操作结束时回执已写出；整批结果不是 `ok` 时操作状态为 `failed`。
- 回执 ID 不合规、`receipts` 查询含未知参数或取值越界时返回 `invalid_request`。

### 10.2 回执

文件位于数据目录 `logs/receipts/<id>.json`（`store-spec.md` 第 10 节），不会自动删除。不含内存地址，uid 只保存摘要。

```json
{
  "schema": 1, "id": "20261225T080000000Z-1a2b3c4d", "mode": "apply", "source": "manual", "action": "lock",
  "game": {"pid": 1234, "game_build": "…", "adapter_id": "…", "character_mode": 0, "online": false},
  "allow_online": false,
  "backup": {"id": "…", "path": "…", "files": 2, "bytes": 4096},
  "items": [{
    "action": {"kind": "set_lock", "container": "inventory", "index": 0, "target": true},
    "subject": {"asset": "…", "name": "…", "uid_digest": "…", "field": "instance"},
    "preconditions": [{"check": "character_mode", "ok": true, "detail": null}],
    "before": false, "written": true, "readback": true, "restored": null, "dirty_marked": true,
    "persistence": "persisted", "outcome": "ok", "error": null,
    "started_at": "…", "finished_at": "…"
  }],
  "truncated": 0, "summary": {"ok": 1},
  "outcome": "ok", "persistence": "persisted", "persistence_checked_at": "…",
  "error": null, "started_at": "…", "finished_at": "…"
}
```

- `source`：`manual`（背包页）、`rules`（锁定计划）或 `managed`（托管模式，第 12 节；这类回执多一个 `managed_round` 字段，为轮次 ID）；`subject.field`：`instance`（有 uid 的装备实例）或 `slot`（没有 uid 的格子）。
- `preconditions[].check`：`character_mode`、`playing`、`not_saving`、`game_state`、`target`（格子内容与意图一致）。
- 单项 `outcome`：`planned`（`dry_run` 通过）、`ok`、`no_op`（已是目标值）、`refused`（前置检查未通过或写入前的值已变化，未写入）、`failed`、`rolled_back`（读回不符，已写回原值）、`skipped`（前面的项失败，未执行）。
- 整批 `outcome`：`ok`、`refused`、`failed`、`cancelled`（备份失败，整批未执行）；`summary` 为各单项结果的计数。
- `persistence`：`not_applicable`、`pending`、`persisted`（观察到待保存标志变回 0）、`unknown`。批次结束时为 `pending` 的回执会在 90 秒内被改写为 `persisted` 或 `unknown`，并推送 `receipt` 事件。
- `GET /api/v1/receipts` 中无法解析的回执文件显示为 `{"id", "corrupt": "<原因>"}`。

### 10.3 状态、事件与设置

- `GET /api/v1/state` 增加 `write_allowed`、`write_blockers`（中文原因列表，为空时 `write_allowed` 为真）与 `writes: {online, allow_online, applied_before}`。`online` 在未连接或无法读取时为 `null`；`applied_before` 在本次运行第一次发起 `apply` 之前为 `null`（尚未扫描回执），界面按“未应用过”处理。
- `GET /api/v1/game/snapshot` 中有 uid 的格子附 `uid_digest`。
- SSE 增加 `receipt` 事件：`{"id": "<回执 ID>", "persistence": "persisted"|"unknown"}`，回执的持久化状态被改写时推送。
- settings 增加 `writes: {"allow_online": false}`，可用 `{"section": "writes"}` 重置。把 `allow_online` 从 `false` 改为 `true` 时，`POST /api/v1/settings` 的请求体必须同时带 `"confirm_allow_online": true`，否则返回 `invalid_request`；开启会记一条操作日志。

### 10.4 错误码

| HTTP | code | 场景 |
| --- | --- | --- |
| 403 | `online_character` | 当前是在线角色且 `writes.allow_online` 为 `false`（含 `dry_run`） |
| 409 | `stale_snapshot` | `rules/apply` 的 `expected_snapshot` 不是当前快照 |
| 500 | `write_failed` | 写入结构无法识别或游戏状态无法读取；单项写入失败记在回执中 |
| 400 | `first_apply_single` | 本数据目录中还没有成功的 `apply`，而请求的项多于一项 |

## 11. M9a：更新、托盘与老板键

流程与校验以 `m9-spec.md` 第 1、2 节为准，发布与验证方式见 `release.md`。本节是接口契约。

### 11.1 更新接口

| 方法 | 路径 | 请求 | 响应 |
| --- | --- | --- | --- |
| GET | `/api/v1/update` | — | 见下 |
| POST | `/api/v1/update/check` | `{}` | 202，响应体同 `GET /api/v1/update`（`status` 为 `checking`） |
| POST | `/api/v1/update/install` | `{"saved": true}` | 202 `{"operation_id"}` |

```json
{
  "current": "0.1.0", "repository": "owner/name", "auto_check": false,
  "last_check": "2026-12-25T08:00:00Z", "latest": "0.2.0",
  "status": "available", "message": "发现新版本 0.2.0",
  "available": {"version": "0.2.0", "notes": "……", "published_at": "2026-12-24T00:00:00Z"}
}
```

- `status`：`idle`（尚未检查）、`checking`、`up_to_date`、`available`、`unavailable`（最新版本缺资产或资产过大，原因在 `message`）、`downloading`、`installing`、`restarting`、`failed`（原因在 `message`，中文）。`available` 只在发现可安装的新版本时出现；`latest` 为最近一次检查看到的最新正式版本号（没有正式版本时为 `null`）。
- 检查不占用耗时操作槽位；正在检查或安装时再次请求返回 `busy`。离线（`--offline` 或 `network.enabled = false`）或 `update.repository` 为空时返回 410 `disabled`，不发出任何请求。
- 安装是种类为 `update_install` 的耗时操作：下载到 `<数据目录>\runtime\update\<版本>\`，验证 `SHA256SUMS.sig`、zip 的 SHA-256 与条目后替换可执行文件所在目录中的文件。缺少 `saved: true` 时返回 `invalid_request`；离线返回 410 `disabled`；尚未发现可安装的版本返回 409 `no_update`；有其他操作进行中返回 `busy`。
- 安装成功后操作为 `done`，`status` 为 `restarting`，服务随即优雅退出，程序以相同参数启动新版本。任何一步失败都不替换文件（替换中途失败时按相反顺序恢复），操作为 `failed`，`status` 为 `failed`，下载的文件保留。
- 检查与安装各记一条操作日志（类别 `update`）；新版本启动后删除上一版本留下的 `*.old-<版本>` 文件，也记一条日志。
- SSE 增加 `update` 事件，数据与 `GET /api/v1/update` 相同，在更新状态变化时推送。`GET /api/v1/state` 增加 `update: {status, available}`（`available` 为可安装的版本号或 `null`）。
- settings 增加 `update: {"repository": "", "auto_check": false}`，可用 `{"section": "update"}` 重置。`repository` 为空或 GitHub 的 `owner/name`；`auto_check` 为真时启动 30 秒后检查一次，之后每 24 小时一次。

### 11.2 托盘、老板键与组合键捕获

| 方法 | 路径 | 请求 | 响应 |
| --- | --- | --- | --- |
| POST | `/api/v1/window/hotkey-capture` | `{}` | 200 `{"hotkey": "Ctrl+Alt+D"}`；超时 `{"hotkey": null, "reason": "timeout"}`；按 Esc 取消 `{"hotkey": null, "reason": "cancelled"}` |

- 捕获最多等待 10 秒，只返回组合键，不修改 settings；界面把结果填入表单，由用户保存。
- 组合键必须至少有一个修饰键（Ctrl、Alt、Shift、Win）；只按单键、只用 Shift 修饰字母/数字/空格、或主键不受支持时返回 400 `invalid_request`，原因在 `detail`。已有一次捕获在进行时返回 `busy`；`--no-window` 模式返回 410 `disabled`。
- 主键：`A`–`Z`、`0`–`9`、`F1`–`F24`、`Space`、`Insert`、`Delete`、`Home`、`End`、`PageUp`、`PageDown`、`Left`、`Up`、`Right`、`Down`。规范写法按 `Ctrl+Alt+Shift+Win+主键` 排列；保存 settings 时不区分大小写，并改写为规范写法。
- settings 增加 `window.close_to_tray`（默认 `false`）与 `hotkeys: {"toggle_window": null}`，后者可用 `{"section": "hotkeys"}` 重置。窗口关闭时保存位置不会改变 `close_to_tray`。
- `GET /api/v1/state` 增加 `shell: {window, tray, tray_error, hotkey, hotkey_registered, hotkey_error}`：托盘是否已创建、老板键是否注册成功；注册失败（例如被其他程序占用）时 `hotkey_error` 为中文原因，不影响启动。`--no-window` 模式下全部为 `false`/`null`。

## 12. M8：托管模式

流程与决定以 `managed-spec.md` 为准；状态与轮次回执的存储见 `store-spec.md` 第 11 节。托管模式只读取游戏并锁定要保留的物品，批量处理由用户在游戏中亲自按按钮完成；不模拟输入、不调用游戏函数。

### 12.1 接口

| 方法 | 路径 | 请求 | 响应 |
| --- | --- | --- | --- |
| GET | `/api/v1/managed` | — | 见下 |
| POST | `/api/v1/managed` | `{"settings": {...}}` | 同 `GET`；运行中返回 409 `conflict`，设置无效返回 `invalid_request` |
| POST | `/api/v1/managed/run` | `{}` | 同 `GET`；从未运行开始新的一次运行，或从暂停继续（重新检查并重新计划）；停止后需先重置 |
| POST | `/api/v1/managed/pause` | `{}` | 同 `GET`；只在运行中有效 |
| POST | `/api/v1/managed/stop` | `{"rollback": false}` | 同 `GET`；`rollback: true` 时先解锁本轮托管锁定的物品（只在提交点之前允许） |
| POST | `/api/v1/managed/reset` | `{}` | 同 `GET`；只在暂停或停止时有效，回到未运行 |

状态不允许的命令返回 409 `conflict`。

```json
{
  "document_status": "ok",
  "settings": {"action": "deposit", "salvage_rarity": null, "await_timeout_minutes": 10, "max_cycles": 0, "time_budget_minutes": 0},
  "state": {"status": "awaiting_user", "reason": null, "stop": null, "cycles": 0, "rounds": 1, "round": {...}, "last_plan": {...}, "...": "..."},
  "step": "请在游戏中按“全部存入”（预计处理至多 3 件）",
  "preview": {
    "available": true, "game": {"game_state": "Playing", "area": "Town", "...": "..."},
    "save": {"online": false, "playing": true, "saving": false},
    "readiness": null, "write_refusal": null, "applied_before": true,
    "summary": "…", "plan": {...}, "plan_error": null
  },
  "receipts": [轮次回执…],
  "limits": {"max_locks_per_round": 50, "await_timeout_minutes": [1, 60], "max_cycles": 10000, "time_budget_minutes": 10080}
}
```

- `settings`：`action` 为 `salvage`（全部分解，需 `salvage_rarity`，取枚举目录中的品质）、`sell`（全部出售）或 `deposit`（全部存入，默认）；`await_timeout_minutes` 1–60；`max_cycles` 0–10000、`time_budget_minutes` 0–10080，0 表示不限。未知字段被拒绝。
- `state.status`：`idle`、`checking`、`observing`、`planning`、`executing`、`awaiting_user`、`verifying`、`paused`、`rolling_back`、`stopped`。`stop`：`cycle_limit`、`time_budget`、`user_stopped`、`rolled_back`、`rollback_incomplete`、`critical`、`failed`。
- `preview` 每次请求时只读读取一次游戏并生成计划，不写入。未连接时为 `{"available": false, "error"}`。当前角色在线且未开启 `writes.allow_online`、或写入不可用时，`write_refusal` 为中文原因，`summary` 以“若允许，将锁定 N 件；”开头。
- `receipts`：最近 10 份轮次回执，新到旧。
- `document_status`：`ok`、`corrupt` 或 `too_new`。后两种以默认值运行且不写盘；`POST /api/v1/managed` 会（先备份损坏的文件再）覆盖损坏的文件，版本过新的文件拒绝覆盖。

### 12.2 写入与回执

- 每次锁定沿用第 10 节的写入流程：一项一份 `apply` 回执，`source` 为 `managed`，带 `managed_round`。同一轮的锁定共用一次游戏存档备份。在线角色未允许、写入不可用时不写入、不生成回执，状态机暂停。
- 每轮结束、暂停或停止时写出轮次回执 `managed-<轮次 ID>.json`（与 M7 回执同一目录，`GET /api/v1/receipts` 不列出，`GET /api/v1/receipts/managed-<轮次 ID>` 可读取）：

```json
{
  "schema": 1, "id": "managed-20261225T080000000Z-1a2b3c4d", "status": "stopped", "reason": null, "stop": "cycle_limit",
  "critical": false, "mode": "live", "game_build": "…",
  "round": {"id": "…", "number": 1, "plan": {...}, "steps": [...], "locked": [...], "commit": {...}, "pauses": [...],
            "rollback": [...], "verification": {"checked": 1, "missing": [], "processed": 3}, "outcome": "completed"},
  "written_at": "…"
}
```

- `round.outcome`：`completed`、`nothing_to_do`、`stopped`、`rolled_back`、`rollback_incomplete`、`critical`。`critical` 为真表示托管锁定的物品在核验时不见了，状态机停止且不会自动继续。

### 12.3 状态与事件

- `GET /api/v1/state` 增加 `managed: {state, round, step, reason, cycles}`。
- SSE 增加 `managed` 事件，数据同 `state.managed`，在托管状态变化时推送。
- 操作日志类别 `managed`。
- 程序重启时，运行中或暂停的状态恢复为暂停（原因说明需重新检查），其余恢复为未运行；不会自动继续。