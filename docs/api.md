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
| 400 | `first_transfer_single` | 第一次仓库搬运只允许一步，成功后才允许批量。 |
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
| 409 | `stale_preview` | 预览已过期，请重新预览后再确认。 |
| 409 | `steam_login_required` | 需要登录 Steam。 |
| 409 | `steam_not_ready` | 请先读取 Steam 库存或挂单列表（并确认能找到游戏安装目录）。 |
| 410 | `disabled` | 该功能已关闭。 |
| 413 | `payload_too_large` | 请求过大。 |
| 429 | `steam_rate_limited` | Steam 请求过于频繁，请稍后再试。 |
| 500 | `internal` | 内部错误。 |
| 500 | `write_failed` | 写操作失败。 |
| 502 | `steam_failed` | Steam 请求失败。 |

后续接口可以新增 code，但不得改变上表已有 code 的含义。

- `conflict`：`expected_revision` 与磁盘上的文档不符，或文档 `schema` 比本程序新、禁止覆盖。
- `not_connected`：需要游戏数据的接口在未连接、或连接后尚未读到快照与枚举目录时调用。
- 游戏读取失败（包括已连接的游戏进程退出）使用 `internal`，原因在 `detail` 中。
- M7 写操作的错误码见第 10.4 节；`stale_snapshot`、`write_failed`、`first_apply_single` 带 `detail`。
- `no_update`（M9a，第 11 节）带 `detail`。
- M9c 的 Steam 错误码见第 13.5 节；`steam_rate_limited` 另带 `retry_after`（秒）。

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
| POST | `/api/v1/game/connect`、`/game/disconnect`、`/game/refresh` | M6 | `{pid?}` → 202；`/game/refresh` 立即刷新快照 |
| GET | `/api/v1/game/snapshot` | M6 | 背包、仓库、角色快照 |
| POST | `/api/v1/game/launch`、`/game/close` | M10c | `{confirm:true}`：通过 `steam://rungameid/<AppID>` 启动或向主窗口发 `WM_CLOSE`（保存中拒绝） |
| GET | `/api/v1/catalog` | M5 | 装备、词条、部位、词条池；M10a 增加 `rarity_colors`（品质配色）与 `categories`（非装备细分类列表） |
| GET | `/api/v1/catalog/icon/{asset}` | M10a | 运行时提取的物品图标 PNG（需令牌，严格校验合法资源名并拒绝路径穿越，缺失返回 404） |
| GET | `/api/v1/character` | M11a | 角色已穿戴装备、基础信息与换装参考战力（见第 14 节） |
| GET | `/api/v1/rules` | M5 | 规则列表 |
| POST | `/api/v1/rules/save` | M5 | 规则对象 → `{rule}`；含命中门槛可达性校验 |
| POST | `/api/v1/rules/delete` | M5 | `{ids, equipment_key}` → `{deleted}`，全部成功或全部不变 |
| POST | `/api/v1/rules/import` | M5 | `{payload, enabled}` → `{imported}` |
| GET | `/api/v1/rules/export` | M5 | 规则文件 |
| POST | `/api/v1/rules/copy` | M11a | 已实现，见第 14 节：按装备复制规则 `{rule_id, equip_slot, name?, expected_revision}` |
| POST | `/api/v1/rules/reorder`、`/rules/capacity` | M5 | 调整规则顺序 / 设置各品质词条容量 |
| POST | `/api/v1/rules/preview` | M5 | `{rule}` → 当前快照中命中的物品 |
| GET | `/api/v1/affix-combos` | AC1 | 词条组合文档、revision 与逐组合编译状态（见第 20 节） |
| POST | `/api/v1/affix-combos/save`、`/delete`、`/copy`、`/import` | AC1 | 词条组合新增/替换、批量删除、同部位复制与导入（见第 20 节） |
| GET | `/api/v1/affix-combos/export` | AC1 | 导出词条组合 JSON 文件（见第 20 节） |
| POST | `/api/v1/affix-combos/preview` | AC1 | 纯只读词条组合预演（支持草稿，见第 20 节） |
| POST | `/api/v1/inventory/lock`、`/unlock` | M7 | 已实现，见第 10 节 |
| POST | `/api/v1/rules/apply` | M7 | 已实现，见第 10 节 |
| GET | `/api/v1/receipts`、`/receipts/{id}` | M7 | 已实现，见第 10 节 |
| GET | `/api/v1/storage`、`/storage/receipts` | M11b | 仓库页布局、分区配置与搬运回执（见第 15 节） |
| PUT | `/api/v1/storage/zones` | M11b | 校验并保存仓库分区配置（见第 15 节） |
| POST | `/api/v1/storage/transfer/preview`、`/storage/transfer/execute` | M11b | 仓库批量搬运预演与确认执行（含存档备份与回执，见第 15 节） |
| POST | `/api/v1/storage/move` | M11b | 单步搬运（需 `confirm: true`，含存档备份与回执，见第 15 节） |
| POST | `/api/v1/monitor` | M6 | `{enabled}` |
| GET/POST | `/api/v1/adapt` | M4 | 来源、当前适配、核验结果；`{action: list\|load\|verify\|generate\|unload, source?}` |
| GET/POST | `/api/v1/adapt/trust` | M4 | 信任库；`{action: add\|remove, key?}` |
| GET/POST | `/api/v1/managed`、`/managed/drag-confirm`、`/managed/executor` | M8 / M10b | 托管状态、热更新设置、拖拽确认与手动执行器探测（见第 12 节） |
| POST | `/api/v1/managed/run`、`/pause`、`/stop`、`/reset` | M8 | 已实现，见第 12 节 |
| POST | `/api/v1/market/quotes` | M9c | 已实现，见第 13 节 |
| GET/POST | `/api/v1/market/settings` | M9c | 已实现，见第 13 节 |
| GET | `/api/v1/auction/state` | M9c | 已实现，见第 13 节 |
| POST | `/api/v1/auction/preview`、`/start`、`/cancel` | M9c | 已实现，见第 13 节 |
| GET/POST | `/api/v1/steam/state`、`/steam/login`、`/steam/logout`、`/steam/inventory` | M9c | 已实现，见第 13 节；只能在独立窗口内登录，不接受账号密码参数 |
| GET/POST | `/api/v1/settings` | M6 | 助手设置 |
| POST | `/api/v1/settings/reset` | M6 | `{section}`，先备份再重置 |
| POST | `/api/v1/settings/open-folder` | M6 | 只打开固定数据目录，不接受路径参数 |
| POST | `/api/v1/settings/clear-cache` | M10c | `{confirm:true}`：仅清理主窗口 WebView2 磁盘缓存（不动凭证与用户数据）；无窗口模式返回 410 |
| GET | `/api/v1/logs` | M6 | `?category&query&before&limit` 分页 |
| GET/POST | `/api/v1/update`、`/update/check`、`/update/install` | M9a | 已实现，见第 11 节 |
| POST | `/api/v1/window/draft`、`/window/activate` | M6 | 仅窗口模式 |
| POST | `/api/v1/window/hotkey-capture` | M9a | 已实现，见第 11 节 |
| GET | `/api/v1/plan/preview` | M12a | 当前在线战斗关卡掉落计划只读预览 |
| GET | `/api/v1/farm/overview` | M12b | 累计掉落统计、等级经验与刷图推荐总览（见第 16 节） |
| POST | `/api/v1/farm/session/start` | M12b | 以现场全容器快照建立基线并开始统计（见第 16 节） |
| POST | `/api/v1/farm/session/stop` | M12b | 暂停自动统计并保留结果供查看（见第 16 节） |
| POST | `/api/v1/farm/session/reset` | M12b | 现场重取基线并继续统计（见第 16 节） |
| POST | `/api/v1/farm/calibration/reset` | M12b | 立即清空并落盘刷图耗时校准（见第 16 节） |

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
- settings 增加 `window.close_to_tray`（默认 `true`）与 `hotkeys: {"toggle_window": null}`，后者可用 `{"section": "hotkeys"}` 重置。窗口关闭时保存位置不会改变 `close_to_tray`。`close_to_tray` 为 `true` 且托盘可用时关闭窗口只隐藏到托盘；无托盘时最小化。详见 `parity-ui-spec.md` 第 1 节。
- `GET /api/v1/state` 增加 `shell: {window, tray, tray_error, hotkey, hotkey_registered, hotkey_error}`：托盘是否已创建、老板键是否注册成功；注册失败（例如被其他程序占用）时 `hotkey_error` 为中文原因，不影响启动。`--no-window` 模式下全部为 `false`/`null`。

## 12. M8：托管模式

流程与决定以 `managed-spec.md` 为准；状态与轮次回执的存储见 `store-spec.md` 第 11 节。托管模式只读取游戏并锁定要保留的物品，批量处理默认由用户在游戏中亲自按按钮完成；打开 `auto_execute` 且条件满足时由进程内执行器调用游戏的批量方法（`managed-spec.md` 第 4 节，执行器接入见 M8c-4）。从不模拟输入。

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
  "settings": {"action": "deposit", "salvage_rarity": null, "await_timeout_minutes": 10, "max_cycles": 0, "time_budget_minutes": 0, "auto_execute": false},
  "state": {"status": "awaiting_user", "reason": null, "stop": null, "cycles": 0, "rounds": 1, "round": {...}, "last_plan": {...},
            "manual": {"kind": "auto_execute_off"}, "not_started": 0, "...": "..."},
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

- `settings`：`action` 为 `salvage`（全部分解，需 `salvage_rarity`，取枚举目录中的品质）、`sell`（全部出售）或 `deposit`（全部存入，默认）；`await_timeout_minutes` 1–60；`max_cycles` 0–10000、`time_budget_minutes` 0–10080，0 表示不限；`auto_execute`（布尔，默认 `false`，缺省按 `false`）：由执行器自动执行批量动作（`managed-spec.md` 第 4 节）。未知字段被拒绝。
- `state.status`：`idle`、`checking`、`observing`、`planning`、`executing`、`awaiting_user`、`executing_bulk`、`verifying`、`paused`、`rolling_back`、`stopped`。`stop`：`cycle_limit`、`time_budget`、`user_stopped`、`rolled_back`、`rollback_incomplete`、`critical`、`failed`、`executor_not_started`、`executor_failed`、`executor_refused`、`executor_unknown`。
- `state.manual`：最近一次提交点没有自动执行的原因，`null` 或 `{"kind": …}`，`kind` 为 `auto_execute_off`、`online_not_allowed`、`first_apply_deposit_only`、`executor_unavailable`（另有 `reason: {"kind": "not_implemented" | "other", "detail"?}`）、`drag_not_confirmed`。`state.not_started`：执行器连续未开始执行的次数（到 3 停止）。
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
- 自动执行（M8c-5）新增的字段，旧回执中没有时按缺省读：
  - 顶层 `check_game`：最近一次自动执行结果为 `unknown`，需要用户在游戏中检查背包与仓库；
  - `round.commit.auto`（是否自动执行）与 `round.commit.manual`（同 `state.manual`）；
  - `round.plan.execution`：执行方式说明（打开自动执行时才有，例如首次只允许存入的原因）；
  - `round.bulk`：每次 `perform` 一条 `{at, action, rarity, mode, outcome, returned, before_signature, after_signature, exception, detail, receipt}`，`outcome` 为 `ok`、`no_op`、`not_started`、`failed`、`unknown`、`refused`，`perform` 出错时为 `null`；`receipt` 是执行回执编号；
  - `round.verification.warnings`：执行器返回的件数与读回不一致等警告，不改变结论。

### 12.3 状态与事件

- `GET /api/v1/state` 增加 `managed: {state, round, step, reason, cycles}`。
- SSE 增加 `managed` 事件，数据同 `state.managed`，在托管状态变化时推送。
- 操作日志类别 `managed`。
- 程序重启时，运行中或暂停的状态恢复为暂停（原因说明需重新检查），其余恢复为未运行；不会自动继续。

## 13. M9c：Steam 会话、行情与上架

行为以 `steam-spec.md` 为准，本节是接口契约。金额一律为最小货币单位的整数（所有货币都按 ×100 计）。离线（`--offline`）或 `network.enabled` 为假时，除 `GET /steam/state`（不带 `check`）、`POST /steam/logout` 与 `GET/POST /market/settings` 外的接口都返回 `410 disabled`，且不发出任何请求。

### 13.1 会话

| 方法 | 路径 | 请求 | 响应 |
| --- | --- | --- | --- |
| GET | `/api/v1/steam/state` | `?check=1` 时请求一次库存（`count=1`）检查会话 | 状态对象（见下） |
| POST | `/api/v1/steam/login` | `{}` | 打开独立登录窗口，返回状态对象；无窗口模式 `410 disabled` |
| POST | `/api/v1/steam/logout` | `{}` | 关闭登录窗口、删除会话文件、清空内存会话与 `runtime\steam-webview\`；状态对象另带 `session_file_removed`、`webview_cleared` |

状态对象：`{logged_in, steam_id_masked, session_valid, checked_at, session_error, login_window_open, login_error, offline, inventory_fetched_at, wallet_verified, wallet_currency, wallet_currency_label, wallet_error, wallet_checked_at, wallet_rates, account_match, account_match_detail}`。`steam_id_masked` 只保留末 4 位；`session_error` 为会话文件存在但无法解密或格式不符的原因（文件保留，以未登录运行）；`GET /api/v1/steam/state?check=1` 同时核验钱包币种与动态费率。SSE 增加 `steam` 事件，数据同状态对象。

### 13.2 库存与行情

- `GET /api/v1/steam/inventory`（`?refresh=1` 强制刷新，否则内存缓存 5 分钟）→ `{app_id, fetched_at, cached, truncated, total, pages, items}`。`items[]` 为 `{assetid, contextid, classid, instanceid, amount, market_hash_name, name, marketable, tradable, item_def, tags, game_asset, game_black_mist, game_name}`；`game_*` 只在 `item_def` 能在物品目录的 Steam 编号中找到时非空。AppID 取自游戏安装目录的应用清单，取不到时 `409 steam_not_ready`。
- `POST /api/v1/market/quotes`：`{market_hash_names:[1–20 个]}`，名称必须出现在已读取的库存中 → `{currency, quotes:[{market_hash_name, success, lowest_price, median_price, volume, lowest_price_text, median_price_text, fetched_at, cached} | {market_hash_name, error}]}`。结果按 `(货币, 名称)` 缓存 10 分钟；遇到限速、离线或重定向后，其余名称不再请求，标记同一错误。
- `GET /api/v1/market/settings` → `{currency, steam_fee, publisher_fee}`；`POST` 接受其中任意字段（`currency` 1–255，费率 0–0.5），保存到 `settings.market` 并返回新值。

### 13.3 出售

- `POST /api/v1/auction/preview`：`{items:[{assetid, buyer_price}]}`（1–20 项，assetid 不重复且在已读取的库存中、可出售）→ `{items:[{assetid, market_hash_name, name, requested_buyer_price, buyer_price, seller_price, steam_fee, publisher_fee, median_price, warning}], total_seller, total_buyer, currency, app_id, rates, first_sale}`。`buyer_price` 是按费率取整后实际的买家价（不超过请求值）；`median_price` 只取缓存的行情；`warning` 为 `far_below_median` 或 `null`。
- `POST /api/v1/auction/start`：`{items, confirm:true, expected_total, expected_currency}` → `202 {operation_id, receipt_id}`，操作种类 `steam_sell`。`expected_currency` 与 `expected_total` 须等于重新计算的币种与 `total_seller`，否则 `409 stale_preview`；本数据目录还没有成功上架的出售回执时只允许 1 项（`400 first_apply_single`）。
- 逐项提交，结果 `listed`、`awaiting_mobile_confirmation`、`failed`；任一项失败后其余为 `skipped`。完成后清空库存与挂单缓存。

### 13.4 挂单与撤单

- `GET /api/v1/auction/state` → `{app_id, fetched_at, listings:[{listing_id, assetid, app_id, seller_price, fee, buyer_price, market_hash_name, name, awaiting_confirmation}]}`，只含本游戏的挂单。
- `POST /api/v1/auction/cancel`：`{listing_ids:[1–20 个], confirm:true}` → `202 {operation_id, receipt_id}`，操作种类 `steam_cancel`。ID 必须出现在最近一次读取的挂单中（否则 `400`；从未读取时 `409 steam_not_ready`）。任一项失败后其余为 `skipped`。

### 13.5 回执与错误

- 回执与 M7 同目录、同 ID 格式，`GET /api/v1/receipts` 一并列出：`{schema, id, mode:"apply", source:"steam", action:"sell"|"cancel_listing", steam:{account:<打码 SteamID>, app_id, currency}, items:[{action:{kind:"sell", assetid, buyer_price, seller_price, steam_fee, publisher_fee} | {kind:"cancel_listing", listing_id}, outcome, error, started_at, finished_at}], summary, outcome, persistence:"not_applicable", error, started_at, finished_at}`。不含 Cookie、完整 SteamID、物品名称或 `contextid`。开始时写出 `outcome: "running"`、各项 `pending` 的回执，每项完成后重写。Steam 回执不计入 M7 的首次写入限制（`writes.applied_before`）。
- 错误码：`steam_login_required`（未登录，或 Steam 返回 401/403/重定向到登录页，此时状态中 `session_valid` 变为 `false`）、`steam_not_ready`、`stale_preview`、`steam_rate_limited`（429 后 60 秒内不再请求，`retry_after` 为剩余秒数）、`steam_failed`（网络错误、非预期状态码、无法解析、被 Steam 拒绝或重定向到白名单以外，`detail` 中给出接口名与 Steam 的提示，不含 Cookie）。
- 日志类别 `steam`：`login_opened`、`logged_in`、`login_failed`、`logged_out`、`session_invalid`、`inventory_fetched`、`quotes_fetched`、`sell_item`、`cancel_item`、`batch`、`webview_clear_failed`；账号只记打码的 `account`。

## 14. M11a：角色已穿戴装备、换装参考战力与按装备复制规则

行为以 `m11a-spec.md` 为准，本节是接口契约。

### 14.1 `GET /api/v1/character`

需要已连接（否则 `409 not_connected`）。响应：

- `hero`：`{class, primary_stat, level, max_hp, current_hp, max_mana, current_mana}`；`class` 为 `{value, name, label}`（`HeroClass` 位标志数值），`primary_stat` 为 `{value, name}`（如 `Strength`），读不到时为 `null`。
- `slots`：13 个槽位，按 `AllSlots` 顺序：`{slot, slot_value, uid, name, asset, category, owner, definition, instance_state, instance, power}`；空槽只有 `{slot, slot_value, uid:null, item:null}`。`owner` 为 `character` 或 `minion`（部位为 `Minion`）；`definition` 为 `{item_type, equip_slot, base_rarity, classes}`（前三项为 `{value, name, label}`）；`instance` 为 `{item_level, rarity, locked, upgrade_level, is_ancient, is_black_mist, affixes}`，词条为 `{stat:{value,name}, stat_label, kind:{value,name}, value}`；`power` 为 `{offense, defense, total, counted, uncounted}`。
- `candidates`：背包/仓库中可换装的候选装备 `{container, index, name, asset, category, owner, comparisons}`；`comparisons[]` 为 `{slot, current, candidate, delta}`；部位 `Ring` 分别与 `Ring1`、`Ring2` 两个槽位独立比较。
- `issues`：各部分读取失败的原因；`disclaimer`：参考战力仅供参考、不模拟特殊装备效果的中文说明。
- 规则筛选新增可选字段 `filter.equip_owner`：`character`、`minion` 或 `null`/省略（不限）；旧规则文档不需要迁移。

### 14.2 `POST /api/v1/rules/copy`

请求 `{rule_id, equip_slot, name?, expected_revision}`，响应 `{rule, revision}`：复制来源规则追加到末尾，新 id 依次为 `<来源 id>-copy`、`-copy2`…；`filter.equip_slots` 设为 `[equip_slot]`，`filter.equip_owner` 为 `character`（`Minion` 时为 `minion`）；`name` 缺省为 `来源名称（equip_slot）`。找不到来源规则 `400 invalid_request`；校验失败 `400 rule_invalid`；`expected_revision` 不匹配 `409 conflict`。日志类别 `rules`，事件 `rule_copied`。

## 15. M11b：搬运、仓库分区与批量执行

行为以 `m11b-spec.md` 第 5 节为准。分区配置保存在 settings 文档的 `storage.zones`（schema 1）；也可通过 `GET/POST /settings` 读写，设置页按区块重置支持 `storage`。

### 15.1 `POST /api/v1/storage/move`

经执行器客户端投递一条 `MoveSlot` 命令并前后只读快照核对。

- 请求：`{direction, from, to, count}`。`direction` 为 `inventory-to-storage`、`storage-to-inventory` 或 `storage-to-storage`；`from`、`to`、`count` 为非负整数且 `count > 0`；`storage-to-storage` 要求 `from != to`。字段缺失或取值不符 `400 invalid_request`。
- 同步错误：未连接 `409 not_connected`；在线角色且设置未允许 `403 online_character`；托管运行中或已有操作在运行 `409 busy`。
- 响应（`200`），前置检查不通过时也为 `200` 且 `outcome` 为 `refused`：

  - `outcome`：`ok`、`no_op`（游戏返回 `false`）、`not_started`、`refused`、`failed`、`unknown`；`detail` 为中文说明或 `null`；
  - `direction`、`from`、`to`、`count`：回显请求；
  - `preconditions[]`：按顺序的检查项 `{check, ok, detail}`；可能出现的检查名：`save_state`、`allow_online`、`executor_ready`、`moves`、`drag_confirmed`、`mouse_left_up`、`snapshot_before`、`slot_state`、`arm`、`unchanged_after_arm`、`command`；
  - `verified`：`{state, detail}`；`state` 为 `ok`（读回与计划一致）、`unchanged`（`no_op` 且容器未变）、`mismatch`（读回与计划不一致）、`unavailable`（读回不可用或容器不可读）、`not_checked`（未执行或结果未知）；
  - `component`：`{version, main_thread_ok, elapsed_us, exception}`，未与会话通信时为 `null`；
  - `close`：`{unload_ok, module_gone, detail}`，未打开会话时为 `null`；
  - `changes[]`：前后快照差异 `{container, index, before, after}`，`before`/`after` 为 `{asset, item_type, count, has_uid, slot_locked}` 或 `null`；超过 100 条时截断并置 `changes_truncated: true`；
  - `check_game`：`outcome` 为 `unknown` 时为 `true`。

- 日志：类别 `storage`，事件 `move`。

### 15.2 `GET /api/v1/storage`

只读返回仓库页布局与分区配置。

- 未连接返回 `409 not_connected`；读取仓库页失败返回 `500 internal`（`detail` 说明原因）。
- 响应（`200`）：`{layout, zones, revision, online, allow_online, drag_confirmed}`。
  - `layout`：`StorageState` `{capacity, page_size, page_count, selected_page, pages[{index, unlocked, used, free}], issues}`；
  - `zones`：`SlotCategory` 名称（`material`、`consumable`、`equipment`、`rune`、`gem`、`commodity`）到页号（0 起）的映射；默认全部指向第 0 页；
  - `revision`：settings 文档当前修订号（供 `PUT /storage/zones` 乐观并发控制）；
  - `online`：缓存中的角色在线标记（未知时为 `null`）；`allow_online`、`drag_confirmed` 为当前设置/会话标记。

### 15.3 `PUT /api/v1/storage/zones`

合并更新分区配置并持久化到 settings 文档（未提交的类别保持原值）。

- 请求：`{zones, expected_revision?}`。`zones` 必须是非空对象，键为合法 `SlotCategory` 名称、值为非负整数页号。
- 保存时校验页号在实时 `StorageState.pages` 中存在；未解锁页不在保存时拦截，而在预演与执行前按 `PageLocked` 拒绝。无法读取页布局时返回 `500 internal`；页不存在或参数错误返回 `400 invalid_request`；`expected_revision` 不符返回 `409 conflict`。
- 响应（`200`）：`{zones, revision}`（合并后的完整 `zones` 与新修订号）。
- 日志：类别 `storage`，事件 `zones_updated`。

### 15.4 `POST /api/v1/storage/transfer/preview`

按方向与所选源格生成搬运计划（只读实时快照，不写游戏、不打开执行器会话）。

- 请求：`{direction, indices, include_locked?}`。
  - `direction`：`deposit`（背包 → 仓库，按 `zones` 分区）、`withdraw`（仓库 → 背包，忽略 `zones`）、`reshelve`（仓库 → 仓库重分区）；
  - `indices`：源格下标数组（1–4096 个、互不重复，必须指向当前非空格子，否则 `400 invalid_request`）；
  - `include_locked`：可选布尔值，默认 `true`（手动选择允许锁定格）；为 `false` 时锁定源格被跳过并列入 `skipped_locked`，全部被跳过返回 `400`。
- 分区校验由 `plan_transfer` 完成：所选类别未配置分区、目标页不存在或未解锁（`ZoneMissing` / `PageUnknown` / `PageLocked`）均返回 `400 invalid_request` 并在 `detail` 写明原因。
- 不可堆叠口径一致性：静态定义 `max_stack = 1` 或无 uid（不可合并）但格内 `count > 1` 的源格，因 `plan_transfer` 会生成整格多于一堆的单步而单步校验仅允许每次 1 件，在预演与执行计划阶段直接返回 `400 invalid_request`，提示改用单步接口按每次 1 件处理（实机符文存在静态 `max_stack=1` 而格内数量为 2 的情况）。
- 响应（`200`）：`{direction, move_direction, captured_at, zones, plan, skipped_locked, plan_hash}`。
  - `move_direction`：协议方向（`inventory-to-storage`、`storage-to-inventory`、`storage-to-storage`）；
  - `plan`：`{direction, moves[{from, to, count, key, category, page, merge}], leftovers[{from, count, reason}], moved_count, move_steps}`；`moves` 顺序即建议执行顺序；目标页满不借用其它页，剩余写入 `leftovers`（`reason = target_page_full`）；`reshelve` 已在目标页的源格自动跳过；
  - `zones`：本次计划实际使用的分区映射（`withdraw` 为空对象）；
  - `plan_hash`：对 `{direction, moves, leftovers}` 规范序列化后的 SHA-256（64 位小写十六进制），供 `execute` 核对预演未过期。

### 15.5 `POST /api/v1/storage/transfer/execute`

按预演计划执行批量搬运：预演复核 → 确认 → 完整备份存档目录 → 逐条执行 15.1 的单步流程（每步 `Arm` + `MoveSlot` + `Unload` + 前后只读快照核对）→ 写出回执与日志。整个过程持托管驱动锁与单一操作槽，步骤之间不再重抢锁。

- 请求：`{direction, indices, include_locked?, confirm, plan_hash}`。`confirm` 必须为 `true`，`plan_hash` 为预演返回的 64 位十六进制哈希；否则 `400 invalid_request`。
- 同步错误（不写回执）：未连接 `409 not_connected`；托管运行中或操作槽占用 `409 busy`；在线角色未允许 `403 online_character`；计划参数/分区不合法或计划步骤为空 `400 invalid_request`；本数据目录此前没有已成功并读回一致的搬运步骤且 `plan.move_steps > 1` 时 `400 first_transfer_single`（首次单步限制）；当前快照或分区算出的 `plan_hash` 与请求不一致 `409 stale_preview`（`detail` 说明需重新预演）。
- 正常与业务中止均返回 `200` 回执 JSON（`TransferReceipt`）：
  - 全局前提（执行器就绪含城镇/非保存中、拖拽确认、鼠标左键松开）在备份前检查：不通过时不建备份、不打开会话，写出 `outcome: "refused"` 回执并返回。
  - 完整备份使用存储层 `backup_game_saves`（复制全部存档目录、写入带 SHA-256 的 `manifest.json`）；备份失败时不执行任何搬运，回执 `outcome: "cancelled"`、`backup: null`。
  - 回执字段：`{schema: 1, kind: "storage_transfer", id, created_at, finished_at, direction, move_direction, zones, plan_hash, planned_steps, completed_steps, planned_count, moved_count, skipped_steps, moves, leftovers, steps[{step, from, to, count, page, merge, outcome, verified, detail, ok}], backup: {id, path, files, bytes}|null, outcome, pause_reason, detail, check_game}`。
  - `outcome` 取值：`ok`（全部计划步骤成功且读回一致、无剩余）、`paused`（计划步骤全部成功，但目标页满有 `leftovers`；`pause_reason = "target_page_full"`，`detail` 提示“暂停等待”）、`partial`（完成部分步骤后因失败/读回不一致停止，未执行的 `skipped_steps` 如实记录）、`refused`（备份后第 0 步即被拒绝或未完成）、`cancelled`（备份失败取消）、`unknown`（任一步结果未知或读回不可用，`check_game = true`）。`pause_reason` 还可能是 `step_failed` 或 `readback_mismatch`。
  - 执行中任一步不满足 `outcome == "ok" && verified.state == "ok"` 立即停止，后续步骤不再投递。
  - 回执保存到数据目录的存储回执目录（`logs/receipts/<id>.json`，与既有回执同一存储位置），因此也可经 `GET /api/v1/receipts` 与 `GET /api/v1/receipts/{id}` 读取（`kind = "storage_transfer"`，不影响 M7 `applied_before` 统计）。
- 日志：类别 `storage`；单步事件 `move`，整体事件 `transfer` / `transfer_refused` / `transfer_cancelled`；写出 `receipt` SSE 事件并发布快照与操作状态事件。
- 持久化边界：与 15.1 相同，只核对游戏内存只读快照；不主动改写存档落盘文件，存档落盘由游戏自身保存机制完成。

### 15.6 `GET /api/v1/storage/receipts`

返回最近的仓库搬运回执（`kind == "storage_transfer"`，新到旧）。查询参数仅接受可选 `limit`（1–100，默认 20）；非法参数 `400 invalid_request`。响应 `{receipts: [...]}`（内容损坏的回执不会列入）。

## 16. M12b：刷图统计、耗时校准与刷图推荐

全部接口只读访问游戏（常驻句柄权限 `0x1010`），不读写游戏存档，不改 `Inner.snapshot` / `snapshot_at`、不发 `snapshot` SSE，不触发 `backend.snapshot()`。累计掉落统计与局耗时计时由独立的后台循环每 2 秒采样一次（仅在已连接状态下读取），用户切换前端页签不影响统计。

会话与校准数据只保存在助手内存或 `<数据目录>/runtime/map_efficiency.json`：校准文件仅包含 `schema`（=1）、`metadata_sha256`、`game_build` 以及 `{map_key, difficulty_name, mythic_tier, samples_ms, updated_at_ms}` 记录列表（每张地图保留最近 30 个有效样本），不保存物品本地化文本、日志正文或角色名。新增校准样本后最多每 30 秒原子落盘一次；手动清空立即写盘。

### 16.1 `GET /api/v1/farm/overview`

可选查询参数（非法值或未知参数返回 `400 invalid_request`）：
- `mode`：`efficiency`（默认，单位时间效率）或 `fixed`（固定时长完整通关收益）；
- `metric`：`xp`（默认）或 `gold`；
- `fixed_secs`：整数秒，默认 `3600`，范围 `60..=86400`；
- `default_duration_secs`：未校准地图默认耗时秒数，默认 `120`，范围 `5..=7200`；
- `xp_gain`：角色经验加成小数，默认 `0.0`，范围 `-0.99..=100.0` 且必须有限；仅作用于非计划经验估算，不乘在物化计划经验上；
- `include_ineligible`：`true` 或 `false`，默认 `false`（只返回 `eligible == true` 地图，不可推荐地图仍计入 `summary` 与 `blocked_summary`）。

未连接游戏返回 `409 not_connected`（若此前后台循环已缓存样本，断连瞬间可回退缓存样本渲染）。响应（`200`）：
- `session`：`DropSummary` 字段（`state`：`idle`/`running`/`stopped`、`started_at_ms`、`last_sample_ms`、`samples_count`、`total_gained_uids`、`total_held_uids`、`last_error`、`category_rows`、`rarity_rows`、`asset_rows`），外加 `log_counts`（处置通知类别计数，不读文本）、`language`、`timer_tracking`。
- `player`：`{level, current_xp, xp_to_next, max_level, is_max_level}`（等级哈希校验失败时数值为 `null`）。
- `difficulty`：`{value, name, label, base_exp_multiplier, min_mythic_difficulty, min_mythic_difficulty_name, is_demo}`。
- `context`：`{area, game_state, character_mode, map_key, map_loaded, run_active, active_run}`（`active_run` 为 `{map_key, planned_xp, planned_gold, potion_charges}` 或 `null`）。
- `calibration`：`{file_name: "runtime/map_efficiency.json", calibrated_maps, total_samples, persisted}`。
- `params`：实际生效的查询参数回显。
- `summary`：`{total_maps, eligible_maps, blocked_summary, xp_basis_notes}`。
- `maps`：排序后的地图数组（`eligible` 优先，再按 `mode`/`metric` 降序，同分按 `map_key` 升序），每项含 `map_key`、`name`（本地化表 60 秒缓存查名，回退去尾数字资产键）、`map_type`、`is_mythic_map`、`mythic_tier`、`mythic_max_unlocked_tier`、`eligible`、`ineligible_reasons`、`notes`、`prereq_exact`、`prereq_any`、`is_unavailable`、`is_locked_in_demo`、`time_gate_unknown`、`requirements`（`{item_asset, item_name, icon_asset, rarity_color, required, owned, sufficient}`）、`material_ok`、`xp_per_run`、`xp_basis`（`planned` / `encounter_template` / `level_formula`）、`xp_basis_label`、`gold_per_run`、`gold_basis`、`gold_estimated`、`duration`（`{calibrated, sample_count, median_duration_ms, avg_duration_ms, effective_duration_ms, note}`，校准采用样本中位数）与 `runs_per_hour`、`xp_per_hour`、`gold_per_hour`、`complete_runs_in_fixed`、`xp_in_fixed`、`gold_in_fixed`。
- `issues`：最近只读样本的非致命中文提示数组。

### 16.2 统计会话控制

- `POST /api/v1/farm/session/start`：要求已连接（否则 `409 not_connected`）；立即现场采集一次全容器快照作为基线（不复用后台缓存），`layout_ok == false` 返回 `409 conflict`。带 `uid` 实例首见去重（基线实例不计入新增），无 `uid` 条目按 `asset` 总量差分净留存统计。返回完整 `overview` JSON。
- `POST /api/v1/farm/session/stop`：置为 `stopped`，停止后续自动更新但保留统计结果；不要求游戏仍处于连接状态。返回完整 `overview` JSON。
- `POST /api/v1/farm/session/reset`：现场重取基线并继续 `running`；未连接或 `layout_ok == false` 返回错误。返回完整 `overview` JSON。

### 16.3 `POST /api/v1/farm/calibration/reset`

清空内存中全部校准样本并重置当前局计时，立即把空 `records` 写回 `runtime/map_efficiency.json`（绑定当前物品目录的 `metadata_sha256`/`game_build` 指纹）。不要求连接游戏。返回完整 `overview` JSON。

## 17. M14 合成、成长预设、神秘商人规划与拍卖联动（M14a / M14b）

挂于 `/api/v1/m14/...`。配置存于 `settings.m14`（`deny_unknown_fields`），所有写开关默认 `false`，拍卖 `auction_allowed_categories` 默认 `[]`。风险确认文案包含：「合成概率失败会消耗材料，且产出不保留强化、词条与孔位；每次真实写入前会自动完整备份存档目录」。日志与 pending 文件位于 `<数据目录>/runtime/` 与 `<数据目录>/runtime/auction/`（不入仓库、不写游戏派生数据到项目目录）。

- `GET /m14/overview?refresh=0|1` → `{ settings, risk_text, execution_mode_merchant: "plan_only", connected, actions_m14_available, gates, pending: {state:"absent"|"present"|"corrupted",...}, recipes, recipes_error, talent_state, life_skill_state, merchant_state, state_error }`。`refresh=1` 时经 `M14Query::CubeRecipes` 重新拉取只读配方并做内存缓存。
- `PUT` / `POST /m14/settings`（`PUT`/`POST /m14/auction/settings` 等价，均可用于 M14b 开关与名单）：请求 `{ settings: {部分字段}, confirm_risk }`（也接受把 M14 字段与 `confirm_risk` 平铺在顶层）。任一风险开关 `false→true` 或 `merchant_enabled` 开启时 `confirm_risk` 必须为 `true`，否则 `400 invalid_request`；未知字段返回 400。关闭 `auction_upload_enabled` 会自动把 `steam_auto_sell_enabled` 置 `false`；开启 `steam_auto_sell_enabled` 要求上传同时开启、Steam 会话有效、游戏账号与 Steam 账号一致，且先成功落盘初始库存基线，否则拒绝。
- `POST /m14/cube/run`：`{ kind: "gem"|"rune"|"equip", confirm_risk: true, max_batches?: 1..=10, target_from?: string, force_keep_uids?: string[], verify_window_ms?: 0..=120000 }`。要求对应类别开关已开启且 `confirm_risk: true`。每批顺序：运行时门 → **先完整备份存档**（失败 `409 conflict` 且不装钩子/不投递）→ 原子写 `m14-cube-pending.json` → 单次投递 `CubeTransmute`（claim 5s / done 10s）。`NotClaimed` 或前置 `Refused` 安全删 pending；超时/Unknown/异步在途只轮询 `AsyncPoll(1)` 与背包快照，绝不重发；未闭环 pending 存在时再次 `/run` 只核验旧记录拒绝叠加（`status: "pending_unresolved"` 或 `"recovered_previous"`）；损坏 pending 返回 `409` 且不覆盖。
- `POST /m14/growth/run`：`{ scope: "talent"|"life_skill", confirm_risk: true, class_key?: string }`。要求对应成长开关开启。天赋只加不减（`talent_plan[class_key]` 中 key 重复次数为目标点数，缺省 `class_key` 按 `hero_<hero_class>` 回退 `default`），生活技能严格核对 `gold >= cost + reserve_gold`（`gold` 不可读返回 409 拒绝写入）。每次单步写前独立完整备份并重读实时 `can_add`/`can_learn` 与价格，任一步非预期立即停止（最多 70 步/次）。
- `POST /m14/pending/clear`：`{ kind: "cube", confirm_risk: true }` → `{ cleared, intent_id?, ... }`。仅当只读快照确认 9 件材料全部仍在背包才清除；任一材料消失返回 `409 conflict` 并提示走自动只读核验。
- `GET` / `POST /m14/merchant/plan`：只读规划，返回恒含 `execution_mode: "plan_only"` 的 `merchant_plan` 结果（`status`：`ok`/`not_triggered`/`need_tidy`/`rejected`、容量、触发线、保留线、批次列表 `batches`（每批 ≤10 件）与原因）。`shards`/`relic_tier`/`unlocked`/`quotes` 可由请求指定，报价未指定时读取只读 `MerchantState`。不发送任何原生购买请求。
- `GET /m14/auction/status` → 上传/出售开关与名单、三层日志未闭环计数、`frozen` 与 `frozen_reason`（日志损坏时为 `true`）、`baseline_age_ms`、缓存的服务器拍卖列表、当前背包候选七类归属与 `eligible`/`skipped_reason`、Steam 状态摘要。
- `POST /m14/auction/run`：`{ confirm_risk?: bool, max_items?: 1..=8, verify_rounds?: 1..=45, verify_interval_ms?: 0..=2000 }`。自动循环要求 `auction_upload_enabled: true`；单次手动执行可用 `confirm_risk: true` 授权，但绝不放开空七类名单或强制保留名单。开始时先只读恢复核验旧 pending（`local_remove_attempted` 已 true 的记录绝不重调移除）；恢复后仍有未闭环记录（`blocked_by_open_pending > 0`）则不发起新的自动上传。每件上传前独立备份并先落 `intent` 记录。
- `POST /m14/manual-auction/preview`：`{ slots: [背包下标整数 | {container:"inventory"|"storage", index}], also_sell_steam: bool, ttl_ms?: 0..=60000 }`。不读取也不修改自动开关/七类名单/强制保留名单；仍要求主城、托管暂停、排除穿戴与原生不可交易物品（不改锁定）。仓库项返回 `need_retrieve_from_storage: true` 与先取回提示且不进入可提交集。`also_sell_steam: true` 时先核验 Steam 会话/账号与行情报价，核验失效直接拒绝预览（400），绝不静默改成 `false`。返回服务端保存的 `preview_id` 与物品明细（含 `expires_at_ms`）。
- `POST /m14/manual-auction/submit`：`{ preview_id, confirm_risk: true, verify_rounds?, verify_interval_ms? }`。校验预览存在、未过期（60 秒）、未取消、账号指纹一致并先完整备份；逐件复核当前背包 uid/instance_id 与可交易性（变化则跳过该件不影响其余件），以 `consumed_uids` 防同一预览重复提交；执行途中 Steam 核验失效立即中止后续同时出售（不静默降级为纯游戏上传）。已发送请求只走三层日志核验。
- `POST /m14/manual-auction/cancel`：`{ preview_id }` → `{ cancelled: true, stopped_unsubmitted, note }`。仅停止后续未提交批次；已发送的请求继续由三层日志只核验，不强行撤销已上服务器挂牌。

## 17. M15 对照补齐接口（v2.0.2 对齐第一批）

- `POST /inventory/unlock-all`：`{mode: "dry_run"|"test"|"apply", expected_snapshot, scope?: "all"|"inventory"|"storage"}`。把所选范围内全部已锁定格子（背包与仓库合计，最多 50 格/批）生成解锁批次，响应同写入接口（`operation_id`、`receipt_id`）。无锁定格子返回 400 `invalid_request`；`expected_snapshot` 过期返回 409 `stale_snapshot`；首次 `apply` 仍受“只允许一项”约束。
- `POST /rules/apply` 新增可选 `scope`（缺省 `all`），仅对所选容器范围内的命中格子生成锁定计划。
- `GET /inventory/export?scope=all|inventory|storage&format=json|csv`：导出当前快照物品清单（容器、格号、uid、资源名、显示名、类型、部位、数量、等级、品质、强化、远古/黑雾、锁定、规则判定与规则 id、品类），`Content-Disposition: attachment`。
- `GET /ledger?kind=&limit=`：物品流转台账（从新到旧）。`kind` 可为 `gain` / `remove` / `consume` / `lock` / `unlock`（缺省全部），`limit` 1–2000。连接后首份快照作为基线，后续监视刷新按差分追加条目并落盘到 `<数据目录>/runtime/item-ledger.jsonl`；条目字段：`time`、`kind`、`item`（本地化名称或资源名）、`count`、`source {container,index}`、`target`、`result`。
- `POST /monitor` 与 `settings.monitor` 新增 `auto_lock_new`（默认 `false`）：开启后监视循环按刷新间隔采样（即使 `enabled=false` 也会为持续监控采样），新获得的装备 uid 命中已启用规则（判定 `match` 且规则动作 `lock`）且未锁定时自动发起锁定批次；基线在连接/首次观察时建立，已有装备不会被处理（与原工具一致）；首次 `apply` 只处理 1 格，其余新增保持待处理状态在下一轮继续。开启后 `GET /state.monitor.auto_lock_new` 可读。

## 18. M15 对照补齐第二批（2026-12-27）

- **合成高级选项（`settings.m14`）**：`cube_skip_rune_bases`（符文基础资源键数组，仅符文合成生效，命中的符文不作材料）、`cube_rule_matched_participate`（默认 `false`：命中已启用规则的物品排除；`true` 时参与）、`cube_consume_locked`（默认 `false`：`true` 时规划允许锁定物品作为材料；生效需 `confirm_risk`）、`cube_max_output_rarity`（最高产出品质常量名，超出上限或无法解析 `to` 品质的配方跳过）。`POST /m14/cube/run` 在批次包含锁定物品且 `cube_consume_locked=true` 时**不合成、不解锁**，返回 `batches[].status = "needs_unlock"`、`locked_indices` 与 `unlock_items`（`{container:"inventory", index}`）；调用方须逐项 `POST /inventory/unlock`（`mode:"apply"`，首次仍单件）后再重跑。前端已按此自动串行：确认后逐件解锁并重跑一次。
- **深度托管新增（`ManagedSettings.deep`）**：`return_on_full_chests`（0 关闭，1–200；需同时 `auto_open_chests=true`；战斗中背包宝箱格数达阈值即回城开箱，整理后继续同一地图）、`world_boss_difficulty`（`Option<String>`，进入世界首领图前切到该难度；被拒走原有冷却回退）、`equip_upgrade.slot_prefs`（`{ "<EquipSlotId 常量名>": { mode: "unrestricted"|"legendary_only"|"skip", legendary_base?: string, allow_transition?: bool } }`；`legendary_only` 时仅接受暗金，可指定基础资源键，`allow_transition=true` 允许未命中装备临时过渡）。合法键为 `Weapon`/`Helm`/`Chest`/`Pants`/`Boots`/`Belt`/`Ring1`/`Ring2`/`Necklace`/`Shoulder`/`Gloves`/`Back`。读取旧文档时把 `Legs`/`Amulet`/`Bracers`/`Cloak` 分别迁移为 `Pants`/`Necklace`/`Gloves`/`Back`（见 `parity-ui-spec.md` 第 3 节）。
- **适配包（`settings.adapt.auto_check`，默认 `false`）**：开启且 `network.enabled` 时，启动 30 秒后及每 5 分钟对 `adapt.sources[0]` 尝试校验并加载最新包（`https:` 在离线模式跳过，正在运行其他操作时跳过）；`GET /adapt` 新增 `has_previous` 与 `previous {id,revision,source}`；`POST /adapt` 新增 `action: "rollback"`（与上一套包互换，不联网、不重新校验）。
- **后台自动整理（`settings.storage`）**：`auto_organize`（默认 `false`）、`auto_organize_interval_secs`（2–60，默认 2）、`equip_free_threshold`（0 关闭，0–80；背包剩余空格 ≤ 该值时存入装备）、`equip_scope`（`all`|`locked`|`unlocked`）。后台按间隔在连接、空闲、托管未运行时执行一次只读预算 + 受控搬运：宝石/符文（未锁定）与符合条件的装备存入其分区页（复用 `/storage/transfer` 的预演哈希、备份与回执链路），每次日志记录 `storage/auto_organize`；无可搬运项不写入。
- **Steam 改价重挂与追踪节奏（前端）**：Steam 页“我的挂单”中勾选 1 个挂单后填写新买家价并点击“改价重挂所选”：先 `/auction/cancel`（确认），再轮询 `/steam/inventory?refresh=1` 等待同一 assetid 回到库存（最长 60 秒、每 2 秒），随后 `/auction/preview` 展示新价实得并确认后 `/auction/start`。另提供默认关闭的“自动刷新挂单（每 5 秒）”开关，并展示追踪节奏参考（挂单约 5 秒 / 成交确认约 15 秒 / Steam 库存约 30 秒 / 底价约 1 分钟 / 成功价缓存 10 分钟）。
- **设置页快捷预设（前端）**：仓库分区新增“按类型快捷分区”（按当前已解锁页就近填充，未保存）；托管深度面板新增品质处置快捷预设（普通/优秀出售其余分解、全部存入仓库、全部保留），仅填充控件，仍需保存设置。

## 19. 待办清单第一、二项（2026-12-27 晚）

- **观星（`ManagedSettings.deep`）**：`observe_stars`（默认 `false`）、`observe_categories`（数组，允许 `divine`/`black_mist`/`four_affix_legendary`/`rule_legendary`/`rune`/`gem`/`chest`/`legendary_rein`/`gold_bar`，空数组=全部）、`observe_miss_action`（`reenter_same` 默认 / `switch_map`）、`observe_switch_map_id`（`switch_map` 且为空时用 `secondary_map_id`）。语义：入图稳定进入 `InCombat` 时记录当前背包高价值物品基线与本局地面拾取轮数；结算面板出现前若 `ground_drops > 0` 先分批 `PickupGround`（最多 8 轮）；结算时重算高价值物品并与基线比较（新增键或同键数量增加=命中）。未命中：不递增 `cycles`、不切换双图游标、`observe_missed_runs += 1`，回城整理后 `ContinueSameMap` 重进当前图（`switch_map` 且目标为可用普通图时改刷目标图）。神话图与未开启 `observe_stars` 时行为不变。`DeepRuntime` 输出新增 `observe_missed_runs`（其余观察状态不持久化，uid 只以摘要作基线键）。
- **手动上架自动取回仓库物品（`POST /m14/manual-auction/preview` / `submit`）**：预览新增可选 `auto_retrieve_storage`（默认 `false`，保持旧“仓库项仅提示先取回”行为）。为 `true` 时仓库格若未锁定且非空则为 `eligible: true`、`need_retrieve_from_storage: true`、备注“提交时将自动从仓库取回背包后再上架”，并照常计算 Steam 报价估计；锁定仓库项仍为 `storage_locked` 不可提交。预览记录新增 `auto_retrieve_storage` 字段。`submit` 在提交上传前，对该预览中 `eligible && need_retrieve_from_storage` 的仓库格执行 `withdraw` 搬运（复用预演哈希、备份、回执；仅 `outcome == "ok"` 才继续，否则返回 409 并附回执信息）；取回后逐件复核时允许以背包实例的 `instance_id` 为准（仍要求 `tradable`）；响应新增 `withdraw_receipt`。
- 前端“合成与拍卖”页手动上架区新增“自动取回仓库物品后再上架”勾选（默认勾选），预览载荷随 `auto_retrieve_storage` 变化；`manualPreviewCounts` 把可提交的仓库项计入 `eligible`。

## 20. 词条组合规则体系（AC1，规范见 `affix-combo-spec.md`）

文档存于 `<数据目录>/config/affix-combos.json`（`DocumentKind::AffixCombos`，`schema: 1`），按 `(equip_slot, asset?)` 装备分组组织多个命名组合，每组合含 `main`（全中）、`sub` + `sub_min_hits`（默认全中）、`pool` + `pool_min_hits`（默认 0 不约束）三池条件与 `action`（`lock` / `mark`）、`rarities`（品质过滤）。所有写接口核对 `expected_revision`（SHA-256 前 16 位十六进制），不符返回 409 `conflict`；日志 category 为 `affix_combos`。

| 方法 | 路径 | 请求体 / 说明 |
| --- | --- | --- |
| GET | `/api/v1/affix-combos` | `{document, revision, status: [{id, valid, errors}], document_status}`；未连接时 `valid` 为 `null` |
| POST | `/api/v1/affix-combos/save` | `{group: {equip_slot, asset?}, combo: {...}, expected_revision}` → `{combo_id, created, document, revision}`；`combo.id` 缺省自动生成 `combo-N`，已存在同组则原位替换，跨组同 id 返回 400；已连接时校验常量名可解析 |
| POST | `/api/v1/affix-combos/delete` | `{ids?: [...], groups?: [{equip_slot, asset?}], expected_revision}`（至少一项非空）→ `{deleted, document, revision}`；不存在的 id/分组返回 404；自动清理空分组 |
| POST | `/api/v1/affix-combos/copy` | `{source_ids?: [...], source_group?: {...}, targets?: [{equip_slot, asset?}], mode: "append"|"replace", expected_revision}` → `{copied, created_groups, document, revision}`。只复制到同 `equip_slot` 的目标分组，否则 400；`targets` 为空时按当前快照自动收集同部位其它资源名分组（需已连接快照与枚举目录）；`append` 分配新 id，`replace` 清空目标组后写入 |
| POST | `/api/v1/affix-combos/import` | `{document: <AffixComboDoc JSON>, mode: "append"|"replace", expected_revision}` → `{imported, renamed: [{from, to}], revision}`；导入文档先独立校验（错误路径带 `document.` 前缀），`append` 合并同分组并对冲突 id 自动改名 |
| GET | `/api/v1/affix-combos/export` | JSON 附件下载（`filename="affix-combos.json"`），正文为纯 `document` 对象 |
| POST | `/api/v1/affix-combos/preview` | `{ids?: [...], draft?: {group: {...}, combo: {...}}}`（两者不能同时非空；`ids` 显式列表可预览含禁用项的指定组合；`ids` 未传时只选启用组合）→ `{captured_at, snapshot_complete, selected, combos}`。纯只读（未连接返回 409 `not_connected`）；每组合最多列出 500 个命中/未知装备实例（超出 `truncated: true`，计数仍统计全部），`items[]` 含 `{container, index, uid, uid_digest, locked, name, asset, equip_slot, rarity, verdict, reasons}` |

- 命中项写锁定不新增后端原语：前端收集预览中 `action == "lock"`、`verdict == "match"`、`!locked` 的去重格子（最多 50 项并提示截断），复用 `/inventory/lock`（`dry_run` 预演 → 用户确认 → `apply`，含存档备份与回执）。
- `/state` 的 `documents` 新增 `affix_combos` 状态（`ok` / `corrupt` / `too_new`）；文档损坏启动时以空默认运行且绝不自动覆盖原文件。
- 前端新增“词条组合”标签页（`tab-combos` / `panel-combos`），纯逻辑在 `assets/combos-logic.js`，界面在 `assets/view-combos.js`。

## 21. M16 宝石 10 合 1 制作与技能预设（规范见 `m16-spec.md` 第 7 节，D-051）

组件协议新增 `ArmM16`（27）、`M16Query`（28）、`M16CraftRecipe`（29）、`M16EquipSkill`（30），使用 `actions.json` 独立 `m16` 段（当前 **11 方法 / 5 单例 / 18 字段**，含 M16b 扩展），与 M13/M14 白名单互不影响。宿主默认仅允许本地（离线）角色写入（宿主查 `save_state.online` + 组件查 `save_character_mode` 双重门禁），手动写操作必须 `confirm_risk: true`。日志 category 为 `m16`。

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/v1/m16/craft/recipes` | query：`output_asset?`、`max_times?`（1–10）、`reserve_gold?`；返回 `{gem_10in1_recipes, all_recipe_count, gold, target_output, plan, pending, enabled, risk_text}`。只读。 |
| POST | `/api/v1/m16/craft/run` | `{output_asset, times: 1..=10, reserve_gold?, confirm_risk: true, expected_revision?}`。首次备份先于装钩子/开会话；每次 `count=1` 独立备份并写 `runtime/m16-craft-pending.json`，外部只读数量核验通过才闭环删除。非 Ok/超时只核验不重发；结果不确定保留 pending 并返回 `pending_unresolved`。存在未闭环 pending 时再次调用返回 409。 |
| POST | `/api/v1/m16/craft/pending/clear` | `{confirm_risk: true, intent_id}` → 人工核对后清除匹配 pending（附清除时刻外部数量核验快照）。 |
| GET | `/api/v1/m16/skills` | 只读技能书目录（`abilities`）、当前 4 槽 `current_slots`、`player_level`、`plan` 与 `settings`。 |
| GET / POST | `/api/v1/m16/skills/presets` | 读/保存 `settings.m16`。POST 请求 `{settings?: <部分字段补丁>, expected_revision?, confirm_risk?}`（也可把补丁字段放顶层），返回 `{settings, revision}`。开启 `skill_auto_preset_enabled` 必须同时 `confirm_auto: true` 且 `skill_preset_enabled: true`。 |
| POST | `/api/v1/m16/skills/apply` | `{preset_name?, confirm_risk: true}` → 手动应用指定预设（须当前完全可执行）或按等级自动选最高可执行预设；逐步独立备份与回读核验，任一槽失败即停，绝不发送空技能卸下。 |

### 21.1 神秘商人自动购买（M16b，D-052 撤销 D-041 只读限制；D-053 实机定稿修正）

`M16Actions` 扩展为 **11 方法 / 5 单例 / 18 字段**（D-053 实机定稿：`merchant_unit_price` 为 `Static` `hzw`，`merchant_buy_execute` 为 `Singleton` `iae`，`merchant_show` 为 `MerchantUI.Show`、`merchant_balance` 为 `hzz`；单例新增 `merchant_ui` 与 `inventory`；字段新增 `mui_currency_item`、`inv_material_dict`、`di_merchant_stock`、`di_merchant_currency`），新增 `CommandKind::M16MerchantBuy = 31` 与 `settings.m16.merchant_buy_enabled`（默认 `false`）。仅本地离线角色可购买。离线神秘商人真实商品在 NPC `DialogueInteractable.MerchantStock`（10 个 `RandomEquipment` 部位盲盒），货币为 `MerchantCurrencyOverride`（`SoulShard`）；云端 `SaveSystem.oyh`（`MerchantState`）仅作回退。组件购买前核对 `MerchantUI.qtx`（`mui_currency_item`）：不符时先从匹配货币的 `DialogueInteractable` 调原生 `MerchantUI.Show` 同步货币上下文并复核，仍不符则拒绝，**绝不退而错扣金币**；随后用 `hzw(item)` 校验单价上限、`hzz()` 校验余额充足，再单次调用原生购买核心 `iae(item, 1)`（盲盒内部原生分派离线 `LootManager` 摇装，不走十连 `hzy` 或云端 `gambleDraw` 队列 `iak`）。原生 `iae` 在线拒绝，在线购买不开放。

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/v1/m16/merchant/overview` | query：`currency_asset?`（`SoulShard` 等或省略走金币）；优先用 M16 `M16QueryKind::MerchantShops`（code 3）分页拉取场景 NPC 商店报价并按 `(base_item_id, price)` 去重（空或失败时回退 `MerchantState`）；`budget` 对材料货币通过外部只读 `Inventory` 材料计数字典（`pmt`，`Dictionary<ItemData, Int32>`）读取，金币读 `PlayerData.Gold`。只读。 |
| POST | `/api/v1/m16/merchant/run` | `{currency_asset?: String|null, reserve_amount?: i64>=0（默认 0）, max_count?: 1..=20（默认 1）, max_unit_price?: i64（默认 1000000）, quotes?: 可选显式报价覆盖, confirm_risk: true, expected_revision?}`。纯函数 `plan_merchant_buy_steps` 按预算扣除保留线后截断件数；首次备份先于装钩子/开会话；每次单件独立备份并写 `runtime/m16-merchant-pending.json`（记录货币前值、目标商品数量与背包占格前值），投递一次后外部快照核验货币减少且（目标商品增加或背包占格增加）才闭环删 pending 继续（盲盒模板不在背包时按占格增量判定）；非 Ok/超时只核验不重发，不确定保留 pending 冻结（重复请求 409）。 |
| POST | `/api/v1/m16/merchant/pending/clear` | `{confirm_risk: true, intent_id}` → 人工核对后清除匹配购买 pending。 |

前端在“合成与拍卖”页底部展示“宝石 10 合 1 制作”、“战斗技能预设”和“神秘商人自动购买”三个卡片（`view-m16.js` / `m16-logic.js`）。真机验收步骤见 `docs/pending-user.md` P-012、P-013。
