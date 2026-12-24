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
| 403 | `forbidden_host` | 仅限本机访问。 |
| 403 | `forbidden_origin` | 操作来源无效，请重新打开助手页面。 |
| 403 | `invalid_token` | 会话已失效，请重新打开助手页面。 |
| 404 | `not_found` | 资源不存在。 |
| 405 | `method_not_allowed` | 不支持的请求方法。 |
| 409 | `busy` | 当前操作尚未完成，请稍候。 |
| 409 | `conflict` | 文档已被修改或无法写入，请刷新后重试。 |
| 409 | `not_connected` | 尚未连接游戏，或还没有读取到快照。 |
| 410 | `disabled` | 该功能已关闭。 |
| 413 | `payload_too_large` | 请求过大。 |
| 500 | `internal` | 内部错误。 |

后续接口可以新增 code，但不得改变上表已有 code 的含义。

- `conflict`：`expected_revision` 与磁盘上的文档不符，或文档 `schema` 比本程序新、禁止覆盖。
- `not_connected`：需要游戏数据的接口在未连接、或连接后尚未读到快照与枚举目录时调用。
- 游戏读取失败（包括已连接的游戏进程退出）使用 `internal`，原因在 `detail` 中。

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
| GET | `/api/v1/events` | M6 | SSE：state、operation、log 三类事件 |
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
| POST | `/api/v1/inventory/lock`、`/unlock` | M7 | `{items:[{uid, instance_id}], scope}` → 202，含回执 |
| POST | `/api/v1/inventory/move` | M7 | `{items, target}` → 202，含回执 |
| POST | `/api/v1/monitor` | M6 | `{enabled}` |
| GET/POST | `/api/v1/adapt` | M4 | 来源、当前适配、核验结果；`{action: list\|load\|verify\|generate\|unload, source?}` |
| GET/POST | `/api/v1/adapt/trust` | M4 | 信任库；`{action: add\|remove, key?}` |
| GET/POST | `/api/v1/managed` | M8 | 托管页面数据与设置 |
| POST | `/api/v1/managed/run`、`/pause`、`/stop`、`/reset` | M8 | 托管控制 |
| POST | `/api/v1/market/quotes` | M9 | `{items}` → 公开行情 |
| GET/POST | `/api/v1/market/settings` | M9 | `{currency_id}` |
| GET | `/api/v1/auction/state` | M9 | 上架与出售状态 |
| POST | `/api/v1/auction/preview`、`/start`、`/cancel` | M9 | 预览 / 202 |
| POST | `/api/v1/steam/login`、`/logout` | M9 | 只能在独立窗口内登录；不接受账号密码参数 |
| GET/POST | `/api/v1/settings` | M6 | 助手设置 |
| POST | `/api/v1/settings/reset` | M6 | `{section}`，先备份再重置 |
| POST | `/api/v1/settings/open-folder` | M6 | 只打开固定数据目录，不接受路径参数 |
| GET | `/api/v1/logs` | M6 | `?category&query&before&limit` 分页 |
| GET/POST | `/api/v1/update`、`/update/check`、`/update/install` | M9 | `install` 需 `{saved:true}` |
| POST | `/api/v1/window/draft`、`/window/activate`、`/window/hotkey-capture` | M6 | 仅窗口模式 |
