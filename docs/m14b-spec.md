# M14b 细化规范：游戏拍卖行上传与联动 Steam 自动出售

依据 `docs/m11-m14-plan.md`、`docs/m14b-spike.md` 与决策 D-037 起。所有上传与出售默认关闭，遵循 D-007、D-010、D-016、D-018、D-021、D-022。

## 1. 独立开关与七类名单（宿主配置）

`settings.m14` 内新增（全部 `#[serde(default)]`）：
- `auction_upload_enabled`（默认 `false`）
- `steam_auto_sell_enabled`（默认 `false`）
- `auction_allowed_categories: Vec<AuctionCategory>`（默认空数组；枚举七类：`divine_equipment` 神圣装备、`black_mist_equipment` 黑雾装备、`rune_set` 符文套装、`magnificent_rune` 宏伟符文、`legendary_rein` 传说缰绳、`reveal_stone` 开光石、`gold_bar` 金条）
- `auction_force_keep: Vec<String>`（具体商品标识列表：基础物品资源键/未混淆 `baseItemId` 或目录商品 ID，默认空）
- `steam_pricing_mode`（`"lowest_listing"` 最低在售价，或 `"highest_buy_order"` 最高求购价，默认 `"lowest_listing"`）

开关约束（在 `settings` 写入时强制规范化，且读取时也防御性检查）：
1. `steam_auto_sell_enabled == true` 必须 `auction_upload_enabled == true`（出售依赖游戏上传；若保存时上传为 false，拒绝开启并给出明确错误；若关闭上传 `auction_upload_enabled` 由 true→false，同时把 `steam_auto_sell_enabled` 置 false——满足「取消上传同时取消出售」）。
2. 上传开关 false→true 需要 `confirm_risk: true`；`steam_auto_sell_enabled` false→true 也需要 `confirm_risk: true`（文案明确涉及真实 Steam 市场资金/物品挂牌风险）。只开启游戏上传不要求 Steam 登录。
3. 开启 Steam 出售时执行（并在每次实际上架前复核）：
   - `SteamClient::check_session`（或会话状态查询）确认 Steam 登录态有效；
   - Steam 账户身份与游戏账号绑定身份一致核验（用游戏侧已绑定的 Steam ID/账户标识与 Steam Web 会话中的 steamid 比对——仓库 `steam_login.rs` / `backend` 已有身份来源时直接复用；若当前环境无法可靠取得「游戏账号绑定的 SteamID」或二者不相等，拒绝开启自动出售并如实说明，绝不跳过账号一致性检查）；
   - 保存上传前 Steam 库存基线（见三层日志第 3 层）。仅开启游戏上传时跳过以上 Steam 检查。

## 2. 七类分类与强制保留（宿主纯函数）

输入外部只读快照的 `SlotSnapshot` / `ItemSnapshot`（或实例字段）与 `ItemCatalog`：
- 提取细分类与品质：
  - 金条：`ItemCategory::GoldBar`（或 `Type == Commodity && Rarity == Legendary` 且细分类为金条）；
  - 开光石：`ItemCategory::RevealStone`（或目录结构规则唯一识别为开光石的物品，与 `item_catalog.rs` 现有 `RevealStone` 注释口径一致）；
  - 传说缰绳：`ItemCategory::Rein` 且品质为 `Legendary`（神圣品质缰绳不在该类默认项，按规则不自动归入）；
  - 符文套装：符文类且稀有度为 `RuneSet`（`ItemRarity::RuneSet = 5`）；
  - 宏伟符文：符文类且品质为 `Legendary` 或 `Divine` 且属于宏伟符文子类（复用 `deskrawl-managed::protection.rs` 中「宏伟符文（Rune + Legendary|Divine）」与「套装符文（Rune + RuneSet）」既有区分规则，避免两套定义漂移——直接抽取/调用 protection.rs 的公共判定函数，必要时在 `deskrawl-managed` 导出纯函数 `classify_auction_category` 供 app 与测试共用）；
  - 神圣装备：装备类且品质 `Divine`（`Rarity = 4`）；
  - 黑雾装备：装备类且带黑雾属性（`gen.IsBlackMist` 或快照的黑雾标记为 true 且非神圣优先——若一件同时黑雾且神圣，类别判定取固定优先级并在 spec 测试固定：优先 `black_mist_equipment` 或 `divine_equipment` 均可，定案优先 `black_mist_equipment` 若 `IsBlackMist` 为 true，否则 `divine_equipment`；若用户只勾选了其中一类而物品属于两类重叠，规则要求物品所属**全部**匹配类别均被允许才放行，避免只勾神圣时意外上传黑雾物品——采用「匹配集合 ⊆ 允许集合」的严格规则最安全，例如黑雾传说装备不被视为神圣装备故无交集，定案为互斥分类：先判黑雾装备、再判神圣装备，保证每件物品只归入唯一一类，便于用户勾选理解）。
- 排除顺序：
  1. 非背包格（仓库仅手动上架可用；自动上传只看背包）、空槽；
  2. 已穿戴（在装备槽/仆从装备 uid 集合中）；
  3. 强制保留名单命中（`force_keep` 含物品的 `base_item_key`/目录资源名或具体商品标识）——**优先于任何允许类别**，即使类别已勾选也保留；
  4. 细分类不属于七类允许集合中的对应类（默认集合为空 → 一个候选都没有）；
  5. 原生可交易硬条件预筛（组件提交前还会用 `gpc` 最终复核）：`InstanceId` 非空、`gen` 存在、`UpgradeLevel == 0`、`SocketCount == 0`、`Bound == false`；**不检查 `Locked`（锁定不上锁也不解锁）**；
  6. 上传名额检查：当前服务器未完结 listing 数 + 本地已落盘在途数 < **8**，达到 8 个名额上限停止本批。
- 对无独立 `InstanceId` 的堆叠金条/开光石：跳过并在候选报告 `skipped_reason: "no_instance_id"`，绝不伪造实例编号。

## 3. 组件侧拍卖上传原语与本地收尾

### 3.1 `AuctionUploadStart`（协议 `Command` 23）

参数：`{ slot_index, uid, instance_id }`（字符集 `[A-Za-z0-9_-]`）。
组件依次执行（任一步失败返回对应 `Outcome`，绝不继续）：
1. 通用 M14 写前置（线程、M14 槽与 adapter 摘要匹配、save_busy == false、游戏 `Playing`、区域 == Town、`gm_scene_busy == false`、云请求未决为 false、`save_character_mode` 可读）。
2. 通道 3 静态槽必须为空闲（否则 `Refused(Reentrant)`）。
3. 从 `Inventory` 单例读 `inventory_slots`：`slot_index < array_len`，`slot` 非空存活；读 `InvSlotUid` 字符串与 `uid` 完全相等（否则 `Refused(ItemNotFound)`）；读 `InvSlotItem` 非空（背包槽天然不是穿戴槽，但 `gpc` 内部 `clc` 也会再核对）。
4. 调 `item_by_uid`（`gw::dyk`）传 `uid` 得 `gen`：非空；读 `gen_instance_id` 字段字符串非空且与参数 `instance_id` 完全相等（否则 `Refused(ItemNotFound)`——确保传给服务器的编号正是组件实读到的编号）。
5. 调 `auction_tradable`（`gpc`）传 `(slot.Item, uid_string)`：返回 `Value::Bool(true)` 才继续；返回 false 返回 `Refused(LockedOrProtected)`（`returned_b = 1` 标识可交易检查未通过），托管异常返回 `Failed(ManagedException)`。**锁定状态不改写**。
6. 构造 `"/auction/upload"` 托管字符串（组件内部硬编码常量，允许 `/`——`string_new_utf8` 内部使用不受 `string_new_ascii` 字符集限制，调用点仅限编译期常量）、`instance_id` 托管字符串、通道 3 的 `Action<Boolean,AuctionActionResponse,AuctionErrorResponse>` 委托（trampoline 读取 `ok` bool、`AuctionActionResponse.mailUnclaimed` 偏移与 `AuctionErrorResponse.error` 字符串及 `cancelIn`——偏移均在发起时由组件从已核对 `FieldHandle` 经 `il2cpp_field_get_offset` 写入槽配置）。
7. 调 `CloudClient::bzd(endpoint_str, instance_id_str, delegate)` **一次**（`ReturnKind::Void`）。托管异常立即清理通道并返回 `Failed(ManagedException)`；正常返回后返回 `Outcome::Ok`，`returned_a` 按通道 3 是否已同步完成写 1 或 0。

### 3.2 `M14Query::AuctionListStart` / `AsyncPoll` / `AsyncClear`

- `AuctionListStart`（query kind 5）：调用 `CloudClient::byz`（回调类型 `Action<Boolean,AuctionListResponse,String>`），使用**通道 2**。前置只要求线程/适配包匹配/`save_system_busy != Some(true)`（读列表可在非主城或云忙时执行——但为避免并发堆积，通道 2 非空闲同样拒绝 `Reentrant`，宿主在已有在途拉取时直接轮询通道 2 而不重复 `Start`）。回调跳板纯内存读 `ok`、`listResp`（若非空：`enabled` 与 `listings` 数组——遍历最多 64 项，每项从 `AuctionListing` 读 `instanceId`（`LedgerEntry` 字段偏移）、`baseItemId`、`rarity`、`cancelIn`、`pending`、`received`，字符串 UTF-16→UTF-8 有界拷贝进固定字节缓冲）或第 3 参错误字符串。结果由 `AsyncPoll` channel=2 序列化为 `Response.result` JSON：
  `{"state":"done","ok":true,"enabled":true,"listings":[{"instance_id":"...","base_item_id":"...","rarity":"...","cancel_in":0,"pending":false,"received":false}]}`
  （条数上限 64 时同时写 `"truncated":true/false`；JSON 尺寸远低于 16 KiB 上限：64 条 × 约 180 字节 ≈ 11.5 KiB，字段长度均截断到 48 字符以内保证最大尺寸受控：instance_id 最长 64、base_item_id 最长 48、rarity 最长 24，单条最坏约 300 字节 × 64 = 19.2 KiB 可能超 16 KiB——定案：**单次回传分页或最多 40 条**，40 × 300 = 12 KiB < 16 KiB；若 `listings` 实际长度 > 40，跳板记录总数 `total_count`（`returned_b`）并只复制前 40 条，宿主若需要全量可分页或按在途 `instance_id` 核验：由于服务器名额上限为 8 个活跃槽位，正常活跃 listings 远小于 40；为稳妥起见只读核验按 `instance_id` 精确匹配，若 `truncated=true` 且未找到目标实例则在结果中明确 `truncated=true`，宿主将其视为「未完全确认」继续只读等待而不判失败重发）。最多 40 条写入 `AsyncPoll` 回传。
- `AsyncPoll`（query kind 6，`channel` 1/2/3）：只读静态槽，返回 `returned_a`（0 在途 / 1 完成且 ok=true / 2 完成但 ok=false / 3 槽空闲 / 4 超时）；结果 JSON 写入 `Response.result`。超时阈值组件内置 120 秒（以发起时 `monotonic_ms` 存在 `ExecutorState.m14_rt.channel_started_ms[channel]` 比较，只在 Poll 时检查，不阻塞）。
- `AsyncClear`（query kind 7，`channel` 1/2/3）：释放该通道 GC 句柄并清零槽数据与起始时间，返回 `Ok`。

### 3.3 `AuctionLocalRemove`（协议 `Command` 24）

- 通用写前置（含仅主城）。不占用通道 1–3（同步执行）。
- 校验 `Inventory` 中 `slot_index` 处槽位 `ItemUid` 等于 `uid`：若**已不存在该 uid**（先扫描整个背包槽数组确认是否还有任何格子的 `ItemUid == uid`）：
  - 若背包中已经没有任何格子带该 `uid`：返回 `Outcome::NoOp`（`returned_a = 0`，说明原物品已从背包消失，幂等不重复删），不调 `euu`/`eua`。
  - 若 `slot_index` 处的格子不是目标 uid 但背包其它格有目标 `uid`：重新定位到真正含目标 `uid` 的格下标（确保只删目标实例）。
- 目标 `uid` 仍在背包时：创建谓词通道（用独立临时通道 4 创建 `Func<String,Boolean>` 委托，`target_uid` UTF-16 码元预存静态槽），调用 `SaveSystem::euu(pred)` **一次**（`ReturnKind::Int32`）。调用结束立即在 RAII/作用域尾部释放通道 4 GC 句柄并复位通道 4（即使 `euu` 抛托管异常也要释放——用 guard 结构 Drop 释放）。
  - 若 `euu` 抛托管异常：返回 `Failed(ManagedException)`，宿主视为结果未知、只读核对背包不重发。
  - 若 `removed == 0`：不调 `eua`，回读背包确认目标 `uid` 是否已消失；已消失返回 `NoOp`，仍存在返回 `Unknown`。
  - 若 `removed > 0`：调用 `cube_save`（`SaveSystem::eua(false)`，`Arg::Bool(false)`，`Void`）一次；随后用 `inventory_has_uid`（`Inventory::fuo`）复核目标 `uid`：返回 `false` 则返回 `Outcome::Ok`（`returned_a = removed`），仍 `true` 则返回 `Outcome::Unknown`（宿主只读核对，绝不自动重发移除）。

## 4. 强制三层防重落盘日志

存放目录：`<应用数据目录>/runtime/auction/`（与仓库隔离，D-009 派生数据不入库）。统一写盘规则：**临时文件 + flush + rename 原子替换**；**任何网络/游戏写请求发送前必须先落盘成功**；文件 JSON 解析失败/校验失败/IO 写失败时，**立即冻结一切自动上传与自动出售**（返回错误并置运行告警标志，要求人工检查文件），绝不跳过日志继续发请求。重启恢复时只根据日志与实时只读证据做核验，不根据物品同名猜测对应关系。

### 4.1 第一层：`auction-pending.json`（游戏上传在途）

结构（schema=1）：
- `records: Vec<PendingUpload>`，每条：
  - `intent_id`（UUID/单调唯一字符串）、`item_uid`（背包 `ItemUid`）、`instance_id`（服务器实例编号）、`slot_index_at_plan`、
  - `state`：`"intent"`（已落盘准备发送）→ `"sent_unknown"`（已投递或投递超时/异常）→ `"server_confirmed"`（服务器列表出现实例）→ `"done"` / `"rejected"`、
  - `server_list_seen: bool`、`local_item_gone: bool`、`created_at_ms`、`updated_at_ms`、`attempt_note`。

状态推进（全部只核验、**任何分支都不重新发送 `AuctionUploadStart` 给同一个 `intent_id`**）：
1. 准备上传某候选：检查该 `instance_id` 不在 pending 文件中非 `done`/`rejected` 的记录内，且服务器最新列表中无该 `instance_id`（防重复）。写一条 `state="intent"` 记录落盘。
2. 投递 `AuctionUploadStart`：
   - 返回 `NotClaimed` 或明确 `Refused`（组件保证未调用 `bzd`）：将记录标 `rejected`（原因记录），该实例若之后仍在背包且未上传可视为未发生；为绝对防重，**同一进程内对该 `intent_id` 不重发**，下一轮新候选另建 `intent_id`（`NotClaimed`/前置 `Refused` 未发网络请求，用新 `intent_id` 重新计划同一物品在下一轮是安全的，因为服务器列表也确认无此实例）。
   - 返回 `Ok`（含同步/异步）、`TimedOut`、`Unknown` 或 IO 错误：一律把记录更新为 `sent_unknown` 并落盘，进入核验循环（每次轮询间隔 ≥ 2 秒，最多例如 90 秒一轮观察窗，之后转为后台慢核验，绝不重发）。
3. 核验循环（只读）：
   - 拉服务器列表（`byz` 通道 2，拉取本身也遵循通道空闲才发；拉取超时/失败用退避重试**拉取**是只读安全的，但不得重发 `upload`）；
   - 读本地只读快照检查原 `item_uid` 是否还在背包；
   - `server_list_seen` = 服务器列表 `listings` 中存在 `instance_id` 且 `!received`（或存在记录即算已见，结合 `received` 字段如实记录）；若服务器返回明确上传失败错误码（`AuctionUploadStart` 同步回调 `ok=false` 或 `AsyncPoll` 返回 `returned_a=2` 且 `error` 为明确业务拒绝如 `auction_disabled`/`auction_full`/`NotTradable`）→ 标 `rejected` 落盘闭环（同时再次确认服务器列表无此实例）；
   - 若 `server_list_seen == true` 且本地背包已无 `item_uid`：双条件满足，标 `done` 并落盘。若 `server_list_seen == true` 而本地背包仍有 `item_uid`：调用一次组件 `AuctionLocalRemove`（或若本工具服务器已确认而本地残留）——**注意顺序与幂等**：`AuctionLocalRemove` 内部若背包已无该 uid 返回 `NoOp` 幂等安全，且同一 pending 记录对本地移除也只尝试一次（落盘字段 `local_remove_attempted: true`），若移除返回 `Unknown` 后续只读核验不再重复调用；双条件满足后闭环标 `done`；
   - 双确认达成且 `done` 落盘后，若开启了 `steam_auto_sell_enabled` 且本次上传前 Steam 基线有效，推进第二层 `auction-upload-intents.json`；否则仅清理/归档 pending。
4. 进程启动/下一轮开始时：发现任何非 `done`/`rejected` 的 pending 记录，**优先恢复核验它们**（只读拉服务器列表 + 读背包），在所有未决记录闭环或确认结果前，不发起新的自动上传（手动明确排除该实例除外）。

### 4.2 第二层：`auction-upload-intents.json`（上传 → Steam 资产衔接）

- 每条：`{ intent_id, instance_id, base_item_id, rarity, item_level, steam_def_hint, expected_qty: 1, created_at_ms, baseline_ts_ms, steam_inventory_baseline: { asset_id_count_map 摘要或精确 assetid 集合文件引用 } , state: "awaiting_steam"|"claimed"|"sold"|"abandoned" }`。
- 只有 `auction-pending.json` 中**双确认 `done`**且是在开启 Steam 出售且账号核验通过的上传才会进入第二层 `awaiting_steam`。
- 衔接方式：Steam 库存拉取（`SteamClient::inventory`）与上传前保存的基线（`auction-pending` 发起时或在开启 Steam 出售时刷新的基线，基线超过 **600 秒**则必须重新拉一次「当前未上传前基线」——若上传已发生无法还原上传前基线，则本次衔接**放弃猜测**标 `abandoned` 并记录原因，绝不把别人送的同名资产误当本次上传资产）对比 `assetid` 集合：
  - 新增资产中**精确匹配** `instance_id`/`baseItemId` 对应的 Steam 资产且**仅新增 1 件可归属**（无多重歧义）才认领，把 `assetid` 写入 intent 记录并原子落盘转 `claimed`；
  - 出现 **0 个**匹配新增 → 保持 `awaiting_steam` 等待下一轮（有超时，例如 30 分钟未匹配则标 `stalled` 等待人工）；
  - 出现 **≥ 2 个**匹配候选或数量超额 → **不猜测**，标 `ambiguous` 停止自动出售该批次并提示人工核对。

### 4.3 第三层：`steam-sale-journal.json`（库存基线与卖单日志）

- `baseline: { captured_at_ms, steamid, items: Map<assetid, def_fingerprint>, wallet_currency }`，有效期 **600 秒**（超过 600 秒不得用于推断本次上传的新增资产，需重新建立基线）。
- `orders: Map<assetid, SaleOrder>`，每条：`{ assetid, def_id, expected_net, currency, state: "planned"|"submitting"|"pending_confirm"|"listed"|"sold"|"cancelled"|"failed_verified", listing_id: Option<String>, created_at_ms, updated_at_ms, note }`。
- 状态机（**只有正向证据才迁移状态**）：
  1. 定价：按 `steam_pricing_mode` 用 `SteamClient::quote` 拉取市场报价——最低在售价（买方含手续费总价）或最高求购价（若求购模式用买方总价或卖方到手口径以 `market.rs` 函数约定为准：统一取报价的买方支付总价 `buyer_price`），用 `wallet_info()` 真实币种与 `FeePolicy` 动态费率经 `seller_price_with_policy` 反算卖方到账价；若报价缺失、币种不一致、价格 ≤ 0 或无法精确换算（反算后回验买方总价误差超出允许步长）→ **跳过不降价**，记录原因。
  2. 上架前防重：检查 `steam-sale-journal.json` 中该 `assetid` 是否已有非 `failed_verified`/`cancelled`/`sold` 的记录；已有则绝不重复 `sell`（转只读核验）。也检查 `SteamClient::listings` 是否已有同资产在售（若是则直接记 `listed` 并写 `listing_id`，不再发 `sell`）。
  3. 原子落盘把该 `assetid` 状态置 `submitting`（附定价参数）后才调用 `SteamClient::sell`。
  4. 调用返回：
     - 明确成功且返回明确可标识的挂牌证据 → 仍需用 `listings` 正向确认（或返回值带确定 `listingid` 时记 `listed` 并附带 `verified_by` 证据）；若处于手机确认（Steam Guard confirmation）状态返回成功但资产未立即上市场 → 标 `pending_confirm`，**不算成交也不算已挂牌**，下一轮用 `listings` 与库存共同核验（若已被手机确认上架，`listings` 出现对应 `assetid` 才转 `listed`）。
     - 429 或限速/退避信号 → 按 `SteamClient::backoff_remaining` 或默认指数退避（例如 60s/120s/300s，封顶 15 分钟）延后所有后续上架；当前 `assetid` 记录标回可核验状态但**不自动立即重发**，只有只读确认市场上**没有**该 `assetid` 卖单后才允许在退避结束后作为新一轮上架尝试（每次重发上限严格受控，例如同一 `assetid` 最多 2 次明确失败后的重试且必须有只读「未上架」证据；`submitting` 状态若进程崩溃/超时后恢复，**一律只读核验 `listings` 和库存，绝不重发**——若 `listings` 没有该资产且库存中该资产仍在且资产已不在Steam确认中，保守标记 `stalled` 交由人工确认而非自动重发，满足「异常/重启后只核验、绝不重复提交」）。
     - 若已售出正向证据（`listings` 不再含该卖单且钱包余额增加/资产不在库存或历史确认）→ 标 `sold`（保守口径：`listings` 消失且资产不在库存即记 `listed_gone`，只有明确售出证据才标 `sold` 文案；回执中如实区分）。
  5. 限速：两次 Steam 写请求之间最小间隔（如 ≥ 2 秒），并尊重 `backoff_remaining` 与 `is_offline`（离线/429 时立即停止发起新请求，只做本地状态整理）。

## 5. 手动多选「上架交易所（可选同时挂 Steam）」

不依赖也不修改自动上传开关、七类允许名单、强制保留名单（但仍**排除绑定/已强化/有孔/不可交易/已穿戴**的原生规则——手动选择也不能突破原生可交易底线，前端在候选列表中默认只列出 `gpc` 通过或宿主预筛通过的可交易物品并展示不可选项原因）。

流程：
1. `POST /m14/manual-auction/preview`：输入 `{ slots: [背包或仓库容器槽位引用], also_sell_steam: bool }`。
   - 门禁：仅主城、深度托管已暂停且未运行物品操作、`begin("executor")` 槽空闲；若 `also_sell_steam == true` 先核验 Steam 登录有效、账号一致、报价可用；**核验失效则拒绝本次预览**（或清掉旧预览并返回错误，不静默把 `also_sell_steam` 改成 false 后生成纯游戏上传预览）。
   - 对每个选中物品做只读身份核对与预筛（若来自仓库：须先取回背包——规范写明边界：**预览只接受当前背包格或已取回物品；对仓库物品明确返回 `need_retrieve_from_storage: true` 与原因，不自动搬运**，因为仓库搬运是独立可逆写操作，需用户先执行仓库取回；若复用 M11b 搬运原语自动取回也可以，但为控制范围，本期手动上架目标为背包物品，仓库物品在界面上展示但提交时提示先取回背包——定案在 spec 与 UI 明示：支持背包多选直接上架；仓库多选给出「先取回背包」指引）。
   - 生成服务端保存的 `preview_id`（存内存缓存或 `runtime/m14-manual-preview.json`，含精确物品身份：`slot_index`、`uid`、`instance_id`、基础物品键、数量、价格预估（若 also_sell_steam）、`account_fingerprint`、`created_at_ms`、`expires_at_ms`（默认 60 秒有效）、`also_sell_steam` 快照）。
2. `POST /m14/manual-auction/submit`：输入 `{ preview_id, confirm_risk: true }`。
   - 检查预览存在、未过期、未提交过、账号指纹一致、仍在主城、托管暂停、鼠标未拖拽、先完整备份存档目录（`backup_game_saves`）。
   - 逐件串行处理选中的物品：每件独立走第 4 节三层日志（第一层 pending 记录 `source: "manual"` 标记），同时挂 Steam 时进入二、三层；预览标记 `consumed_items` 集合防止同预览重复提交同一件物品。
   - 提交前逐件复核：背包该格 `uid`/`instance_id` 未变、仍满足原生可交易；任一件身份不符跳过该件并如实记入结果，不影响其余件（已提交的绝不回滚猜测）。
3. `POST /m14/manual-auction/cancel`：`{ preview_id }`——取消该预览后续未提交批次/排队任务（置内存取消标志并落盘状态）；**已发送的请求只走三层日志核验，不重发也不强行撤销已上服务器挂牌**（若用户要取消已挂牌，属于拍卖行下架操作，不在本期范围，文案说明「取消仅停止后续未提交项」）。
4. 手动勾选 `also_sell_steam` 在执行途中 Steam 登录核验失效：立即停止后续同时出售任务并清除内存/预览中的剩余 Steam 出售计划（已提交到 Steam 的订单由三层日志核验，未提交的清空并报告用户）。

## 6. API 路由（M14b）

- `GET /m14/auction/status`：上传/出售开关、七类名单与强制保留名单、当前服务器拍卖列表（只读缓存，刷新走 `byz`）、三层日志未闭环条目摘要、Steam 会话与报价可用状态、当前候选与跳过原因预览。
- `PUT /m14/auction/settings`（或与 `/m14/settings` 合并）：修改 M14b 开关与名单，执行第 1 节联动与 `confirm_risk` 校验。
- `POST /m14/auction/run`：`{ confirm_risk: bool, max_items?: u32 }` 手动触发一轮自动上传（仍严格服从七类允许名单默认空与强制保留，以及开启状态或 `confirm_risk` 单次授权——定案：自动循环执行仅在开关开启时发生；手动 `/run` 单次执行要求相应开关开启或显式 `confirm_risk` 且仅上传/出售当前配置允许类别，绝不因手动触发就放开空类别名单）。
- `POST /m14/manual-auction/preview`、`POST /m14/manual-auction/submit`、`POST /m14/manual-auction/cancel`：见第 5 节。

## 7. 离线测试要求

- 三层日志：原子写入模拟故障、日志损坏冻结写入、重启恢复只核验不重发（构造假 `ExecSession` / 假 Steam 客户端计数器断言 `upload` / `sell` 调用次数为 0 或精确 1）、`local_remove_attempted` 幂等、基线 600 秒过期拒绝猜测、多重增量标 `ambiguous` 不猜测。
- 开关与名单：七类默认空零上传、强制保留优先于勾选类别、锁定物品可上传且不被改锁、关闭上传联动关闭 Steam 出售、仅开上传不要求 Steam 登录、Steam 账号不一致拒绝出售。
- 定价与限速：币种步长/费率换算失败跳过、429 退避与最小间隔、手机确认 `pending_confirm` 不转成交/挂牌（仅 `listings` 正向证据才转）。
- 手动预览：不读改自动开关/名单、过期拒绝、提交前身份/场景/托管状态复核、取消只停后续、Steam 核验失效取消同时出售并清预览。
- 组件：上传参数预检失败拒绝（uid 不匹配、instance_id 不匹配、`gpc` false、名额/槽忙）、本地移除 `euu` 返回 0 幂等、`removed>0` 后调 `eua` 并回读 `fuo`。

## 8. 实现落点与补充约定（宿主 `app/m14b.rs`）

- 代码落点：纯分类与候选预筛在 `deskrawl-core/src/auction.rs`（`AuctionCategory` 七类枚举、`evaluate_auction_candidate`）；宿主三层日志、Steam 联动与手动多选上架在 `deskrawl-app/src/app/m14b.rs`，共用 `deskrawl_store::write_json_atomic` 做「同目录临时文件 + `sync_all` + `MoveFileExW` 原子替换」。
- Steam 网关抽象：引入可注入的 `M14SteamApi` trait（`wallet_session`/`fetch_inventory`/`quote_buyer_price`/`listings`/`sell`/`backoff_ms`/`is_offline`），生产实现 `ProdM14SteamGateway` 直接调用 `App.steam_client`（内部核对真实会话、账号一致性与钱包费率），测试注入假网关精确统计 `sell` 次数。开启 `steam_auto_sell_enabled` 时同样走该网关核验并在写设置前落盘初始库存基线。
- 未闭环记录阻塞新自动上传：手动 `/m14/auction/run` 每轮开始先 `reconcile_all_open_uploads` 只读恢复核验旧 pending；若恢复后仍存在非 `done`/`rejected` 的 `auction-pending` 记录（`blocked_by_open_pending > 0`），本轮**不再发起新的自动上传**。手动多选上架（`manual`）不受自动循环阻塞限制，但同一 `instance_id` 在三层日志已有非 `rejected` 记录时仍拒绝重复上传。
- `local_remove_attempted` 一次上限：服务器已见实例而本地残留时，先把 `local_remove_attempted=true` 与 `server_confirmed` 原子落盘，再调用一次 `AuctionLocalRemove`；若结果 `Unknown` 或本地仍残留，后续只读核验**不再重复调用**本地移除。
- `highest_buy_order` 报价口径：公开 `SteamClient::quote` 使用的 `priceoverview` 接口仅返回最低在售价与中位价，不提供最高求购价。故当 `steam_pricing_mode = "highest_buy_order"` 且报价源返回无求购价时，**跳过本次上架并记入 `price_skips`，绝不静默降级使用最低在售价**。
- 手机确认与最小间隔：`SellOutcome::AwaitingMobileConfirmation` 记为 `pending_confirm`，仅当 `listings` 返回 `assetid` 匹配且 `awaiting_confirmation == false` 时才转 `listed`；`submitting` 状态跨轮/重启恢复时若 `listings` 无正向卖单则转 `stalled` 交人工，绝不重发 `sell`。两次 Steam 写请求间隔不足 2 秒（按单调时钟）时本轮记 `deferred_min_interval` 留待下一轮，不 sleep 空耗请求。
- 手动预览参数与返回：`POST /m14/manual-auction/preview` 的 `slots` 元素支持背包下标整数（`u32`）或 `{"container":"inventory"|"storage","index":n}`；仓库项在预览 `items` 中返回 `eligible:false`、`need_retrieve_from_storage:true` 与「请先取回背包」原因，不进提交队列。`ttl_ms` 可选（默认 60_000，上限 60_000，测试可传 0 验证立即过期拒绝）。提交结果包含 `consumed_uids` 去重跳过项。
