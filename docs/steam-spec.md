# Steam 会话功能规范（M9c）

范围：登录、读取自己的 Steam 库存、公开行情（按库存中的市场名称）、上架出售、撤销挂单。按 D-018：

- 本里程碑只交付代码与离线测试，开发者不登录、不发出任何带会话的真实请求；
- 真实验收由维护者本人完成（P-002）。

这也是 P-008 的第三条路线：登录后，自己库存中每件物品都带市场名称，行情可以按这个名称查询。

## 1. 总则

- **crate 依赖**：
  - `deskrawl-steam` 依赖 core 与 store；
  - 登录窗口与 Cookie 读取属于平台功能，放在 `deskrawl-app`；
  - DPAPI 调用放在 `deskrawl-store` 的 `sys.rs`。
- **网络**：离线或网络关闭时，以下全部接口返回 410，并且不发请求。
- **限速**：全局每 3 秒最多 1 次请求；收到 429 后退避 60 秒；`User-Agent` 为 `deskrawl_auto/<版本>`。
- **敏感信息**：
  - 账号、密码、Steam Guard 代码从不经过本程序的 HTTP API，也从不写入日志；
  - 会话 Cookie 只存在 DPAPI 加密文件与内存中。日志脱敏沿用 store 的键名规则，另外加上 `steamLoginSecure`、`sessionid`。
- **主机白名单**：所有请求只发往 `steamcommunity.com`。拒绝跟随指向其他主机的重定向。

## 2. 登录与会话

- **`POST /api/v1/steam/login`**：
  - 打开一个独立的 wry 窗口，加载 Steam 社区官方登录页 `https://steamcommunity.com/login/home/`；
  - 用户在其中自行输入账号与 Steam Guard；
  - 该窗口只允许 `steamcommunity.com`、`store.steampowered.com`、`login.steampowered.com`、`help.steampowered.com` 下的地址，其他地址拦截；
  - 窗口使用独立的 WebView2 用户数据目录 `<数据目录>\runtime\steam-webview\`，与主界面隔离。
- **检测登录**：轮询该窗口 `steamcommunity.com` 的 Cookie。出现 `steamLoginSecure` 与 `sessionid` 后：
  - 从 `steamLoginSecure` 解析出 SteamID64，取 `%7C%7C` 或 `||` 之前的部分，必须是 17 位数字；
  - 关闭窗口；
  - 会话写入加密文件。
- **会话文件**：`<数据目录>\config\steam-session.bin`。
  - 内容：JSON `{schema:1, steam_id, cookies:{steamLoginSecure, sessionid}, created_at}`；
  - 加密：用 `CryptProtectData` 加密，只有当前 Windows 用户能解密；附加熵为固定字符串 `deskrawl_auto/steam-session/v1`；
  - 写入：原子写入，不做备份（敏感数据不应产生多份副本）。
  - store 新增文档类型 `SteamSession`（二进制、不备份），并更新 `store-spec.md`。
- **`POST /api/v1/steam/logout`**：
  - 删除会话文件（这是对用户明确指令的单文件删除）；
  - 清空内存会话；
  - 清空 `runtime\steam-webview\` 的 Cookie：可以删除整个目录，因为它是可再生的运行时数据。
- **`GET /api/v1/steam/state`**：返回 `{logged_in, steam_id_masked, session_valid?: bool, checked_at?}`。
  - SteamID 只显示末 4 位；
  - 会话有效性按需检查：请求库存，返回 401/403 或被重定向到登录页即为失效。
- **测试**：会话解析、SteamID 校验、DPAPI 往返（真实 DPAPI，测试数据）、脱敏。窗口流程有一个可注入 Cookie 来源的测试。

## 3. 库存

- **请求**：`GET https://steamcommunity.com/inventory/{steam_id}/{appid}/2?l=<语言>&count=1000`，带会话 Cookie。
  - 分页：`more_items` 为真时用 `last_assetid` 继续，最多 10 页；
  - AppID 来自 `steam_app_id`（M9b），`contextid` 取响应中的值。
- **解析**：
  - `assets`：`assetid`、`classid`、`instanceid`、`amount`；
  - `descriptions`：`market_hash_name`、`name`、`marketable`、`tradable`、`tags`；
  - 合并后形成 `SteamItem`。
- **与游戏物品对应**：
  - 若描述的 `app_data` 或标签中能取得物品定义编号，就与 `ItemCatalog::steam_item_def`（M9b）关联，并显示游戏中文名；
  - 取不到时只显示 Steam 名称，不做猜测。
- **接口**：`GET /api/v1/steam/inventory`，返回物品列表与 `fetched_at`，内存缓存 5 分钟；带 `?refresh=1` 时强制刷新。

## 4. 行情

- **请求**：`GET https://steamcommunity.com/market/priceoverview/?appid=..&currency=..&market_hash_name=..`。不需要会话，但只对库存中出现过的 `market_hash_name` 查询。
- **解析**：`success`、`lowest_price`、`median_price`、`volume`。价格字符串按货币格式解析为最小货币单位的整数：去掉货币符号与千位分隔符，识别小数分隔符。不同货币各有单元测试。
- **缓存与查询方式**：结果缓存 10 分钟；只在用户请求时查询。
- **接口**：
  - `POST /api/v1/market/quotes`：`{market_hash_names:[…]}`，每次最多 20 个；
  - `GET/POST /api/v1/market/settings`：`{currency}`，默认 23。

## 5. 出售与撤单

### 5.1 费用

- Steam 社区市场显示的是买家支付价。卖家实得价与买家支付价的换算：
  - 买家支付价 = 卖家实得 + Steam 手续费 + 游戏手续费；
  - 每项费用 = `max(1, floor(卖家实得 × 费率))`，单位为最小货币单位。
- 费率可配置：`settings.market.steam_fee`，默认 0.05；`settings.market.publisher_fee`，默认 0.10。
- 由买家价反推卖家实得：取满足“换算出的买家价不超过目标买家价”的最大卖家实得。
- 这个计算放在 core，作为纯函数，并做属性测试。

### 5.2 预览与上架

- **`POST /api/v1/auction/preview`**：`{items:[{assetid, buyer_price}]}`，每次 1–20 项，金额为整数、单位为最小货币单位。
  - 返回每项的卖家实得、两项手续费与合计；
  - 同时附上行情中位价供对照：低于中位价 50% 的项目标记 `warning: far_below_median`。
- **`POST /api/v1/auction/start`**：`{items, confirm:true, expected_total}`，返回 202。
  - `expected_total` 必须等于预览给出的卖家实得合计，否则返回 409，code 为 `stale_preview`；
  - 逐项 `POST https://steamcommunity.com/market/sellitem/`，表单字段为 `sessionid`、`appid`、`contextid`、`assetid`、`amount=1`、`price=<卖家实得>`，并带 `Referer: https://steamcommunity.com/profiles/{steam_id}/inventory/`；
  - 任一项失败，其余项标为 `skipped`；
  - 响应中 `requires_confirmation` 为真时，该项结果为 `awaiting_mobile_confirmation`，界面提示用户在 Steam 手机令牌中确认。本程序不实现手机确认。
- **首次出售**：同一数据目录第一次 `start` 只允许 1 项，沿用 M7 的规则。

### 5.3 挂单与撤单

- **`GET /api/v1/auction/state`**：请求 `https://steamcommunity.com/market/mylistings?count=100`，解析 JSON 中的 `listings` 与 `listings_to_confirm`，返回挂单列表。
- **`POST /api/v1/auction/cancel`**：`{listing_ids:[…], confirm:true}`，返回 202。逐项 `POST https://steamcommunity.com/market/removelisting/{id}`，表单字段为 `sessionid`。

### 5.4 回执

每次 `start`、`cancel` 都生成回执，沿用 M7 的格式与目录，`action` 为 `sell` 或 `cancel_listing`。回执中只记录 assetid、价格与结果，不含 Cookie 与 SteamID 全文。

## 6. 前端

- **新增“Steam”标签页**，包括：
  - 登录状态与登录/退出按钮；
  - 库存列表（可筛选可出售的物品）；
  - 行情查询；
  - 出售预览表（可逐项填写买家价，或一键填入“最低价减 1”，并显示卖家实得与警告）；
  - 二次确认对话框，显示合计；
  - 挂单列表与撤单；
  - 回执链接。
- **背包页**：物品详情中，若该物品在 Steam 库存中有对应项，显示“在 Steam 中查看行情”。

## 7. 验收

- **离线测试**（全部使用本机 HTTPS 模拟服务器与虚构数据，不访问真实 Steam）：
  - 库存分页与合并；
  - 价格解析（至少人民币、美元、欧元三种格式）；
  - 费用换算的属性测试，正反两个方向一致；
  - 上架成功、需要手机确认、失败后其余项跳过；
  - `stale_preview`、首次只允许 1 项；
  - 撤单；
  - 会话失效检测；
  - 离线时不发请求；
  - 重定向到白名单以外的主机时拒绝；
  - 日志中不出现 Cookie。
- **手动**：开发者可以打开登录窗口并截图，确认加载的是 Steam 官方页面与窗口隔离，但**不得登录**。
- 真实登录、库存、上架与撤单的验收记入 P-002，由维护者完成。
- 质量门槛全绿，`node --test` 通过。

## 8. 实现说明与偏差

按本规范实现时，以下各处无法照字面实现或需要补充细节，采用最接近且更安全的做法：

- **会话文档**：`SteamSession` 不是 `DocumentKind` 的变体，而是单独的 `SecretDocument`（`store-spec.md` 第 12 节），因为它不是文本、不迁移、不备份、读取要解密。
- **Cookie 读取**：用 wry 的公开接口 `WebView::cookies_for_url("https://steamcommunity.com/")`（内部即 WebView2 的 Cookie 管理器），每秒轮询一次；没有新增 unsafe 代码。登录窗口不注入脚本，开发者工具关闭，新窗口一律拒绝，导航只允许第 2 节四个主机的 `https://`（默认端口、不带用户信息）。
- **离线范围**：第 1 节“离线时不发请求”的落实方式是：离线或网络关闭时，状态（不带 `check`）、退出登录与市场设置仍可用，其余 Steam 接口返回 410，且客户端在每次请求前再查一次开关。
- **限速**：收到 429 后不等待重试，立即返回 `steam_rate_limited` 并在 60 秒内拒绝所有请求；行情查询遇到限速后其余名称不再请求。
- **价格单位**：所有货币都按“×100 的最小单位”解析与提交（与社区市场接口一致），包括没有小数的货币。
- **物品对应**：物品定义编号只取描述中 `app_data.def_index`（或 `itemdefid`），不从标签猜测。
- **预览依据**：预览与上架使用内存中最近一次读取的库存（不论是否超过 5 分钟）；中位价只取已缓存的行情，不为预览额外发请求。上架完成后库存缓存失效，需要重新读取。
- **首次出售**：“同一数据目录第一次只允许 1 项”只统计 Steam 出售回执中已上架（含等待手机确认）的项，与 M7 的写入回执互不影响。
- **撤单**：与出售相同，任一项失败其余为 `skipped`；只接受最近一次读取的挂单中的 ID。
- **回执**：不记录物品名称与 `contextid`；账号只记打码 SteamID。出售与撤单占用全局操作槽（`steam_sell`、`steam_cancel`），与游戏写入互斥。
- **新错误码**：除 `stale_preview` 外，新增 `steam_login_required`、`steam_not_ready`、`steam_failed`、`steam_rate_limited`（`api.md` 第 13 节）。
- **日志脱敏**：键名规则另加 `steamid`、`steam_id`，因此日志中的账号字段命名为 `account`。
- **退出登录**：登录窗口仍开着时 WebView2 可能暂时占用 `runtime\steam-webview\`，删除失败会在窗口关闭后重试（最多约 2 秒）；仍失败时记 `webview_clear_failed` 日志，下次退出登录时再删。
- **前端**：“最低价减 1”在已查询行情的项上作为按钮提供；“回执链接”以提示“结果见回执页”代替；背包详情的“在 Steam 中查看行情”在物品有资源名时即显示，切换到 Steam 页后按该物品（含黑雾状态）筛选库存，而不是预先判断 Steam 库存中是否有对应项（库存可能尚未读取）。
- **手动验收**：登录窗口截图时页面上的登录二维码已遮盖（二维码是一次性登录凭证）；截图后关闭窗口并删除了临时数据目录。
