# M14b 只读预研记录：游戏拍卖行上传与托管联动 Steam 出售

> 洁净室声明（D-003）：本文只依据本机游戏 `GameAssembly.dll` / IL2CPP metadata 的只读反汇编与元数据、以及外部说明文档 `docs/拍卖行与Steam市场验收说明.md` 撰写，未读取任何外部助手项目的源码。

## 1. 拍卖行端点与 `CloudClient` 方法

- `CloudClient` 单例：自类型静态字段 `<nki>k__BackingField`（静态偏移 0），静态方法 `bur() -> CloudClient`（token `0x6000324`）。组件同时用自类型静态字段读取（与 `SingletonKey` 一致的规则）和 `object_alive` 核验实例存活。
- 方法（均实例方法，挂在 `CloudClient` 上）：

| 方法 | 签名（metadata） | token | VA | 用途 |
| --- | --- | --- | --- | --- |
| `byz` | `(Action<Boolean,AuctionListResponse,String>) -> Void` | `0x6000397` | `0x1806a6c90` | 拉取服务器拍卖列表 |
| `bzd` | `(String, String, Action<Boolean,AuctionActionResponse,AuctionErrorResponse>) -> Void` | `0x600039b` | `0x1806a7120` | 拍卖动作请求（`"/auction/upload"` / `"/auction/cancel"` / `"/auction/bind"`） |
| `bza` / `bzb` / `bzc` | `(String, Action<Boolean,AuctionActionResponse,AuctionErrorResponse>) -> Void` | `0x6000398` 等 | `0x1806a6fd0` 附近 | 三参变体（组件不使用） |

字符串字面量确认：`"/auction/upload"`、`"/auction/cancel"`、`"/auction/bind"`、`"/auction"`、`"auctionList"`、`"auction_disabled"`、`"auction_full"`，UI 文案含 `UI.Auction.OnlineOnly`、`NoUpgraded`、`NotTradable`、`ClaimFirst` 等。

## 2. 原生上传提交与本地收尾链（`AuctionUI` 反汇编证据）

### 2.1 提交端 `AuctionUI::goj`（VA `0x180591e90`）

- 检查槽位/身份后从 `AuctionUploadSlotUI` 取 `uid` 字符串（`[slotUI+0x48]`，非空且长度 >0）。
- 调 `gw::dyk(uid)`（`0x180827250`）得 `gen`，取 `[gen+0x50]`（`gen.InstanceId` 字符串）。
- 经 `0x180514ac0` 取 `CloudClient` 实例，构造回调闭包后调用 `bzd(endpoint, instanceId, callback)`：
  - `rcx` = CloudClient，`rdx` = 端点字符串，`r8` = `gen.InstanceId` 字符串，`r9` = 回调委托，`[rsp+0x20]=0`。
  - `bzd` 返回类型为 `Void`，立即返回不阻塞；`goj` 在 `0x180592122` 调用后直接函数返回。
- 若 `uid` 为空有分支 `0x18059213c` 直接调 `gok`（本地仅展示/无实例编号物品的特殊路径），工具**不走该分支**：只允许 `gen.InstanceId` 非空商品上传（与外部验收说明「无独立实例编号的商品注明原因跳过，不伪造编号」一致）。

### 2.2 成功后的本地处理 `AuctionUI::gok`（VA `0x180592160`）

- 参数 `rcx = AuctionUI this`，`rdx = ItemData`（`rbp`）。
- 检查 `[this+0xa8]`（当前已挂/上传槽数）`>= 8` 则走 `0x18059248d` 满名额提示分支；**原生名额上限确证为 8**。
- 正常分支调用 `Inventory::fug(ItemData, Int32=1)`（`0x18054d3d0`，按 `ItemData` 移除）→ `dq::ccz(itemData, 0)` → `SaveSystem::eua(false)`（`0x180853120`）→ 清上传槽 UI 与发通知。
- 注意：`fug(ItemData, Int32)` 按 `ItemData` 基础资源匹配，同一基础装备若背包有多件可能移除非目标实例。因此工具本地收尾**不用 `fug`**，改用 `SaveSystem::euu`（`0x18085fae0`）按 `InventorySlot.ItemUid` 谓词精确匹配移除：
  - 自建 `Func<String,Boolean>` 委托，谓词跳板把传入 `String*`（`[str+0x10]` 长度、`[str+0x14]` UTF-16 字符）与静态槽预存的**目标 `slot.ItemUid`** 逐字符比较，相等返回 `1` 否则 `0`（纯内存比较，不调用 `gw::dyk`）。
  - `euu` 内部对匹配槽执行 `gw::dyl(uid)` + `InventorySlot::ftr(slot, 0)` 并返回移除件数（`Int32`）。
  - 组件在 `euu` 返回后：若 `removed > 0` 调 `SaveSystem::eua(false)` 一次；随后用 `Inventory` 的 `(String)->Boolean` 只读检查方法 `fuo`（`0x18054e4a0`，反汇编确认是 `Array.FindIndex` + `setne` 的存在性检查，不修改背包）复核该 `uid` 已不在背包。
  - `euu` 同步执行，返回后立即可释放谓词委托 GC 句柄，无跨回调滞留。

## 3. 原生可交易校验 `gpc` 与 `ItemData::clc`（完整覆盖外部规则）

`AuctionUploadSlotUI::gpc(ItemData, String uid) -> Boolean`（static，VA `0x1805952E0`，token `0x6001500`）：

1. `item` 非空且 `[item+0x10]` 非空，`uid` 非空且 `uid.Length > 0`；
2. 调 `gw::dyk(uid)` 得 `gen`，`gen` 非空且 `gen.InstanceId`（`[gen+0x50]`）非空且长度 > 0；
3. 尾跳 `ItemData::clc(item, gen, false)`（VA `0x1807a0f00`）。

`ItemData::clc` 反汇编逐指令确认的检查：
- `gen.InstanceId` 非空非空串（再次确认）；
- 类别/品质白名单（`ItemData.Type` @`0x20`、`ItemData.Rarity` @`0x24`）：
  - `Type==3`（Equipment）且 `Rarity==4`（Divine 神圣）；
  - 消耗/卷轴分支 `Type==2` 且 `Effect`@`0x38` 条件与品质限制；
  - `Type==5`（Rune）且 `Rarity==3`（Legendary）或 `Rarity==5`（RuneSet 符文套装）；
  - `Type==7`（Commodity）且 `Rarity==3`（金条等传奇商品）；
  - 以及 `Type==3 && Rarity==3`（传说品质，含黑雾分支 `EquipSlot`@`0xa8 != 11`、`IsBlackMist`@`0x69` / `BlackMistReveal`@`0x70` 判断）。
- 尾部统一硬性拒绝条件（逐条核对偏移）：
  - `cmp [rdx+0x20], 0; jg fail`：`gen.UpgradeLevel`@32 ≤ 0（未强化）；
  - `cmp [rdx+0x38], 0; jg fail`：`gen.SocketCount`@56 ≤ 0（无孔）；
  - `cmp [rdx+0x78], 0; sete al`：`gen.Bound`@120 == false（未绑定）。
- **完全不读取 `gen.Locked`@73**：与外部验收说明「上传忽略锁定状态（不上锁也不自动解锁）」完全一致。

因此组件上传前置只需调用 `gpc(slot.Item, uid)` 一次即可原生覆盖「有实例编号、类别品质可交易、未强化、无孔、未绑定」，锁定状态不动；宿主侧再叠加「七类允许类别默认全空 + 具体商品强制保留名单优先于类别 + 已穿戴排除 + 仅背包物品（组件按背包格索引读取）」。

## 4. 相关 DTO 字段布局（未混淆字段名与偏移）

`GeneratedItemData`（部分）：
- `ItemLevel`@16、`Rarity`@20、`UpgradeLevel`@32、`UpgradeAttempts`@36、`SocketCount`@56
- `IsAncient` bool@72、`Locked` bool@73、`InstanceId` String@80（类上唯一实例 `System.String` 字段）
- `IsBlackMist` bool@105、`Bound` bool@120

`LedgerEntry`（`AuctionListing` 的父类）：
- `instanceId` String@16、`baseItemId` String@24、`rarity` String@32、`itemLevel` Int32@40
- `ancient` bool@44、`blackMist` bool@45、`modifiers`@48、`sockets` Int32@56、`gems` String[]@64

`AuctionListing : LedgerEntry`：
- `listedAt` Int64@72、`cancelIn` Int32@80、`pending` bool@84、`received` bool@85

`AuctionListResponse`：
- `ok` bool@16、`enabled` bool@17、`listings` **`AuctionListing[]`** @24（引用数组，非 `List<T>`：长度在 `[arr+0x18]`，元素指针在 `[arr+0x20]` 起，跳板内可直接纯内存遍历，单次最多有界复制 64 条到结果槽）

`AuctionActionResponse`：
- `ok` bool@16、`listings` `AuctionListing[]`@24、`mailUnclaimed` Int32@32

`AuctionErrorResponse`：
- `error` String@16、`detail` String@24、`cancelIn` Int32@32

## 5. 外部验收规则要点（规范实现依据）

来源：外部 `docs/拍卖行与Steam市场验收说明.md`（仅读文档）与本仓库 `m11-m14-plan.md` M14b。

1. 两个开关独立且默认关闭：游戏拍卖行自动上传、Steam 自动出售；允许上架类别七类（神圣装备、黑雾装备、符文套装、宏伟符文、传说缰绳、开光石、金条）默认全空；具体商品「强制保留名单」优先于类别；解锁物品不自动改变类别授权。
2. 上传与出售联动：Steam 出售依赖游戏上传开启；取消上传同时取消出售；只开启游戏上传不要求 Steam 登录。同时开启 Steam 出售须核验 Steam 登录有效且 Steam 账号与游戏账号一致，并保存上传前 Steam 库存基线。
3. 上传候选限制：仅背包单件有原生 UID 与 `gen.InstanceId` 的商品，同时上传槽名额最多 8（已挂 + 在途 ≤ 8）；跳过已穿戴、强制保留、绑定、强化、有孔与身份不完整项；不伪造实例编号。上传前再调 `gpc`。
4. 定价：按「最低在售价」或「最高求购价」（买方含手续费总价），用 M10c 核验的真实钱包币种与动态费率（`deskrawl-core::market`）反算卖方到账价；无法精确换算则跳过，不擅自降价。遵守 Steam 限速与 429 退避（复用 `SteamClient` 的 `backoff_remaining` / `is_offline` 等）。
5. 三层防重落盘日志（原子写入、先落盘后发送、异常/重启只核验绝不重发、日志损坏即停止写入）：
   - `auction-pending.json`：上传在途记录，须「服务器列表出现 `instance_id`」与「游戏原实例从背包消失」双重确认才闭环；本地移除用 `euu` + `eua` 精确执行。
   - `auction-upload-intents.json`：上传实例 → Steam 预期资产衔接记录，防重启后误把别的同名资产当成本次上传产出。
   - `steam-sale-journal.json`：Steam 库存基线（10 分钟 / 600 秒有效）+ 精确增量匹配 + 卖单状态；多重/超额增量不猜测；卖单只有正向证据（`listings` 出现对应卖单或余额/资产正向证据）才转已挂牌，手机确认返回 `pending` 不算成交。
6. 手动多选「上架交易所（可选同时挂 Steam）」：不依赖也不修改自动上传开关、类别名单与自动保留名单；仅主城、托管已暂停且无其他物品操作；预览有有效期，提交前复核物品身份/账号/场景/报价；取消只停止后续提交，已发送只核验不重发；手动勾选同时挂 Steam 时登录/账号核验失效则取消同时出售并清旧预览，不静默降级为仅游戏上传。

## 6. Steam 侧复用点（本仓库已有实现）

- `deskrawl-steam::SteamClient`：`inventory`、`check_session`、`wallet_info`、`quote`、`sell`、`listings`、`cancel`、`backoff_remaining`、`is_offline`。
- `deskrawl-core::market`：`FeeRates`、`FeePolicy`、`buyer_price_with_policy`、`seller_price_with_policy`（支持 0% 费率与币种最小步长量化）。
- `deskrawl-core::item_catalog`：`ItemCatalog.item_categories`（资源名 → 细分类）与 `ItemCategory`；七类映射在宿主侧集中判定（黑雾装备依据实例 `IsBlackMist`/黑雾分类标记，神圣装备 `Rarity=Divine` 且装备类，符文套装/宏伟符文按符文细分类与品质，传说缰绳 `Rein + Legendary`，开光石 `RevealStone`，金条 `GoldBar`）。
