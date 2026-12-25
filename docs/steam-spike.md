# Steam 公开行情技术预研（M9b）

本文记录 M9b 预研的结论（`m9-spec.md` 第 3.1 节）。回答五个问题：

1. 游戏的 AppID 从哪里来；游戏是否使用 Steam 库存（物品定义）与社区市场；
2. 物品定义中的 Steam 物品定义编号存放在哪里、有多少定义有值、如何读取；
3. 能否用公开、无需密钥的接口把物品定义编号对应到社区市场的 `market_hash_name`；
4. 社区市场价格概览接口的行为；
5. 推荐方案。

按 `clean-room.md` 与 `privacy.md`，本文不含游戏文本、`market_hash_name` 或价格，只出现类型名、字段名、枚举常量名与数量。下文数据来自本机游戏（Unity 6000.3，IL2CPP，metadata v39）、以只读权限对运行中游戏的观察，以及对 Steam 公开接口的少量真实请求（D-018）。

## 0. 结论

- **AppID**：从游戏所在 Steam 库的 `appmanifest_<AppID>.acf` 读取，`installdir` 必须与游戏目录名一致，`appid` 必须与文件名中的数字一致，否则不猜测。游戏程序集中有 Steamworks.NET（`com.rlabrecque.steamworks.net.dll`）的 `Steamworks.SteamInventory`、`SteamItemDef_t`、`SteamItemDetails_t` 等类型，说明游戏接入了 Steam 库存服务。
- **物品定义编号**：物品定义（`ItemData`）有三个公开字段 `SteamItemDefId`（`int`）、`BlackMistSteamItemDefId`（`int`）与 `SteamRetired`（`bool`）。701 个物品定义中 302 个有编号（普通版本 227 个、黑雾版本 75 个，2 个标记为停用），编号互不重复。文件路线与内存路线逐项一致。
- **编号到 `market_hash_name`**：**按规范的路线不可行**。`IInventoryService/GetItemDefMeta` 不带密钥时返回 HTTP 403；`IGameInventory/GetItemDefArchive` 没有前者给出的摘要（`digest`）时返回 HTTP 400。两者都不在 Steamworks 官方文档中；官方文档中能列出物品定义（含 `market_hash_name`）的 `IInventoryService/GetItemDefs` 需要发行商密钥，客户端 SDK（`ISteamInventory::LoadItemDefinitions`）需要登录的 Steam 客户端。它们都超出 D-018 与 `privacy.md` 允许的范围。
- **价格概览**：预研期间，本机出口地址对社区市场路径（`/market/`）的所有请求都返回 HTTP 429，包括第一次请求，在约 20 分钟内分多次退避（90 秒、5 分钟等）后仍然如此；同一主机的其他路径返回 200。因此没有观察到价格概览的响应，也无法确认这个游戏是否有社区市场挂单。
- **推荐**：M9b 只交付预研结论与游戏侧的编号读取，**不交付行情功能**（`m9-spec.md` 第 3.1 节）。继续实现需要维护者在第 5 节的备选路线中作出决定，见 `pending-user.md` 的 P-008。
- **附带发现**：本机角色快照中 177 个有物品的格子全部属于没有 Steam 编号的物品定义，因此即使映射可行，也无法在这个角色上完成“快照中至少 3 件有编号的物品”的实机验收。

## 1. 方法与工具

- 探针：`crates/deskrawl-game/examples/steam_probe.rs`。

  ```
  cargo run -p deskrawl-game --example steam_probe -- [--game <游戏目录>] [--pid <PID>] [--no-live] [--samples <N>]
  ```

  输出 AppID 与构建号、物品定义上名称含 `Steam` 的字段及其序列化形状、文件路线的统计，以及（游戏运行时）内存路线的逐项核对与快照覆盖情况。默认只打印数量，输出只在控制台。
- 游戏侧只用已有的只读方法：metadata 与资源文件解析（M3a、M5b），以及 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION` 的进程读取（M3b）。
- 网络请求用 PowerShell 的 `Invoke-WebRequest` 手工发出：
  - `User-Agent` 为 `deskrawl_auto/0.1.0`，不带 Cookie、API 密钥或任何账号信息；
  - 相邻请求至少间隔 3 秒，收到 429 后至少退避 60 秒；
  - 响应只保存在 `%TEMP%`，预研结束后删除。

  全部请求如下：

  | 时间（UTC+8） | 请求 | 结果 |
  | --- | --- | --- |
  | 08:4x | `GET https://api.steampowered.com/IInventoryService/GetItemDefMeta/v1/?appid=<AppID>` | 403 |
  | 之后 4 秒 | `GET https://api.steampowered.com/IGameInventory/GetItemDefArchive/v0001/?appid=<AppID>` | 400 |
  | 之后 4 秒 | `GET https://steamcommunity.com/market/search/render/?appid=<AppID>&norender=1&start=0&count=100&…` | 429 |
  | 退避 90 秒 | 同上 | 429 |
  | 退避 5 分钟 | 同上 | 429 |
  | 退避 65 秒 | `GET https://steamcommunity.com/market/priceoverview/?appid=<AppID>&currency=23&market_hash_name=<虚构名称>` | 429 |
  | 之后 5 秒 | `GET https://steamcommunity.com/robots.txt` | 200 |
  | 约 3 分钟后（09:01） | 市场搜索（同上） | 429 |
  | 约 2 分钟后（09:03） | 市场搜索（同上） | 429 |

  没有登录，没有访问本机 Steam 客户端的配置、会话或缓存文件。

## 2. 问题一：AppID 与 Steam 库存

### 2.1 AppID

- `deskrawl-game::install` 已有读取 `buildid` 的代码，M9b 在同一处新增 `steam_app_id`：
  - 游戏目录必须形如 `<库>/steamapps/common/<目录名>`；
  - 在 `<库>/steamapps` 下的全部 `appmanifest_*.acf` 中，找出 `installdir` 与目录名相同（不区分大小写）的清单；
  - 恰好一个匹配，`appid` 是 1–10 位十进制数字并且不超过 `u32`，还必须与文件名中的数字一致，才返回；否则返回 `None`。
- 本机得到的 AppID 与构建号都是非空的十进制数。AppID 是公开信息，但与游戏绑定，本文不写出。

### 2.2 游戏是否使用 Steam 库存

- 游戏程序集引用 Steamworks.NET，其中有 `Steamworks.SteamInventory`、`SteamInventoryResult_t`、`SteamItemDef_t`、`SteamItemInstanceID_t`、`SteamItemDetails_t` 等库存服务类型。
- 物品定义带有 Steam 物品定义编号与“停用”标志（第 3 节）。这与 Steam 库存服务的物品定义（`itemdefid`）相符。Steamworks 文档的库存模式说明规定，非创意工坊物品的 `itemdefid` 小于 1,000,000，本机编号范围在此之内。
- 是否有社区市场挂单：未能观察（第 5 节）。

## 3. 问题二：物品定义编号

### 3.1 字段

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `SteamItemDefId` | `System.Int32` | 普通版本的 Steam 物品定义编号 |
| `BlackMistSteamItemDefId` | `System.Int32` | 黑雾版本的编号；装备实例的 `IsBlackMist` 为真时使用 |
| `SteamRetired` | `System.Boolean` | 游戏把该定义标记为已停用 |

三个字段都是公开实例字段，没有 `NonSerialized` 标志，位于物品定义字段列表的末尾。子类（宝石、符文、随机装备）继承这三个字段。`catalog-spike.md` 第 2.4 节提到的 `SteamItemDefId` 就是第一个字段。

### 3.2 文件路线（采用）

- 沿用 M5b 由 metadata 推导的序列化布局，从资源文件中定位这三个字段，写入物品目录 `ItemCatalog.steam_item_defs`（以资源名为键）。不大于 0 的编号视为没有。
- 第一版只找到 126 个定义的编号，另有 283 个无法定位：宝石与符文脚本在目标字段之前有元素形状无法推导的词条数组（元素含第三方防篡改类型），之后又有多个数组或形状未知的字段，前后两个方向都走不通。
- 改进：元素形状无法推导的数组记为“不透明数组”，存储的元素数为 0 时只占 4 字节，可以越过。改进后全部 701 个定义都能定位，显示名的统计与改进前完全相同。规则写入 `game-types.md`。

### 3.3 内存路线（核对）

- 探针读取存档系统字典中的 701 个物品定义对象，按 M3a 的字段偏移直接读三个字段。
- 与文件路线逐项比较：302 个有编号的定义全部一致，没有只出现在一侧的定义。
- 因为文件路线不需要游戏运行，而且已经与内存逐项一致，实现只用文件路线；内存路线只留在探针中作为核对手段。

### 3.4 分布

| 物品类型常量 | 定义数 | 有编号 |
| --- | --- | --- |
| `Material` | 31 | 0 |
| `Consumable` | 104 | 25 |
| `Equipment` | 258 | 99 |
| `RandomEquipment` | 12 | 0 |
| `Rune` | 241 | 176 |
| `Gem` | 42 | 0 |
| `Commodity` | 13 | 2 |

- 合计 302 个有编号的定义：普通版本 227 个，黑雾版本 75 个，其中 2 个标记为停用。302 个编号互不相同。
- 本机角色的快照中有 177 个有物品的格子，类型为 `Consumable`、`Equipment`、`Rune`、`Gem`。它们的物品定义都没有编号，其中没有黑雾物品。

## 4. 问题三：编号到 `market_hash_name`

### 4.1 官方文档

- Steamworks 文档的库存模式说明（Steam Inventory Schema）给出了物品定义的字段：`itemdefid`、`name`（英文名，可带 `name_<语言>` 本地化）、`marketable`、`tradable` 等。
- `IInventoryService/GetItemDefs` 的官方示例响应中，每条物品定义还带有 Steam 生成的 `market_name` 与 `market_hash_name`。示例中两者都等于 `name`。但该接口需要发行商密钥，文档要求它只能在安全的服务器上调用。
- `IInventoryService` 与 `IGameInventory` 的官方页面都**没有**列出 `GetItemDefMeta` 或 `GetItemDefArchive`。客户端取得物品定义的官方方式是 `ISteamInventory::LoadItemDefinitions` 与 `GetItemDefinitionProperty`，需要在登录的 Steam 客户端内运行。

### 4.2 实测

| 接口 | 不带密钥的结果 |
| --- | --- |
| `IInventoryService/GetItemDefMeta/v1/?appid=<AppID>` | HTTP 403，没有摘要 |
| `IGameInventory/GetItemDefArchive/v0001/?appid=<AppID>` | HTTP 400（缺少 `digest`） |

`GetItemDefArchive` 需要 `GetItemDefMeta` 给出的摘要。前者又需要密钥，所以这条路线不是“公开、无需密钥”的。因此无法回答归档的格式与大小；按 `<数据目录>\runtime\` 中以摘要为键缓存的设计也就无从实现。

### 4.3 其他来源

| 来源 | 是否无需密钥 | 问题 |
| --- | --- | --- |
| 发行商密钥调用 `GetItemDefs` / `GetItemDefMeta` | 否 | 密钥属于发行商，不能随客户端分发；用户自备的普通 Web API 密钥是否可用未验证，而且 M9b 规范要求不用密钥 |
| 登录的 Steam 客户端（SDK 或客户端协议中的同名服务方法） | 否 | 需要账号会话，属于 M9c 范围，并且要接触用户的 Steam 客户端 |
| 本机 Steam 客户端缓存 | — | 需要读取用户的 Steam 客户端文件，不允许 |
| 社区市场搜索（`/market/search/render/?norender=1`） | 是（未写入官方文档） | 返回挂单的 `hash_name` 与物品描述，但预研期间持续 429，无法确认描述中是否带有 `itemdefid`，或是否只能按名称比对 |
| 以游戏的英文显示名作为 `market_hash_name` | 是 | 依据只有官方示例中“`market_hash_name` 等于 `name`”，而游戏文本与 Steam 物品定义名称是否一致、黑雾版本如何命名都未验证，属于猜测 |

## 5. 问题四：价格概览接口

- 规范指定的接口是 `GET https://steamcommunity.com/market/priceoverview/?appid=<AppID>&currency=<货币编号>&market_hash_name=<名称>`。它不在 Steamworks 官方文档中。
- 预研期间，本机出口地址对 `/market/` 路径的请求全部返回 429，包括当天第一次请求；同一主机的其他路径（`robots.txt`）返回 200，本机没有配置代理。因此：
  - 这是按地址对市场路径的限流，在本机请求之前就已经生效，原因不明；
  - 没有观察到成功响应的字段、货币格式或错误响应；
  - 无法测出限速阈值。规范中“每 3 秒最多 1 次请求、429 后退避 60 秒”是保守的下限：本次观察表明，一旦触发限流，60 秒的退避可能远远不够。

## 6. 问题五：推荐

### 6.1 本次交付

- `deskrawl-game`：`steam_app_id`；物品目录的 `steam_item_defs`（缓存 schema 升为 3）；不透明数组；`steam_probe` 探针。
- `deskrawl-core`：`SteamItemDefs` 与 `ItemCatalog::steam_item_def(asset, black_mist)`：黑雾物品只取黑雾编号，其余只取普通编号，不回退。
- 不新增 `deskrawl-steam` crate、`/api/v1/market/*` 接口、`market.currency` 设置与前端按钮。`privacy.md` 的承诺不变：程序本身仍然不向 Steam 发出任何请求。

### 6.2 继续实现的备选路线（需要维护者决定，P-008）

1. **社区市场搜索作为映射来源**（推荐先验证）：在限流解除的网络环境下，按 AppID 分页读取市场搜索结果（每页 100 条，遵守限速），确认：
   - 是否有挂单；
   - 物品描述中是否带有能对应 `itemdefid` 的字段。若有，映射是确定的，可以按 AppID 缓存在 `<数据目录>\runtime\` 中，并设有效期；
   - 若只能按英文名称比对，需要维护者接受“名称比对，比对不上时显示‘未上架或无法对应’”的语义。
2. **用户自备 Steam Web API 密钥**调用 `GetItemDefMeta` 与 `GetItemDefArchive`：需要先验证普通用户密钥是否可用，并修改 `m9-spec.md` 与 `privacy.md`（密钥须用 DPAPI 保存、日志脱敏）。这与本阶段“无需密钥”的要求冲突。
3. **推迟到 M9c**：登录 Steam 后从会话取得物品定义。需要账号，按 D-018 由维护者本人验收。

无论选哪条路线，价格概览接口都要先在未被限流的网络上验证响应格式；实机验收还需要一个快照中至少有 3 件有编号物品的角色。

### 6.3 若继续实现时的设计要点（供参考）

- `deskrawl-steam` 只依赖 core 与 store：AppID、物品定义编号由 app 从 `deskrawl-game` 取得后传入。
- 全局限速器：每 3 秒最多 1 次请求，429 后至少退避 60 秒，并把退避截止时间报告给界面；离线或总开关关闭时直接返回 410，不创建 HTTP 客户端。
- 只用 HTTPS，只允许 `steamcommunity.com` 主机，不跟随重定向，不带 Cookie，`User-Agent` 为 `deskrawl_auto/<版本>`；复用 `deskrawl-updater` 已验证过的 reqwest + rustls（ring）配置，不新增依赖。
- 价格字符串按原样显示（含货币符号与千位分隔符），不做数值换算；10 分钟内存缓存以（AppID、货币、`market_hash_name`）为键。

## 7. 参考资料

只参考了 Steamworks 官方文档，所有代码均为独立编写：

- Steamworks 文档：Web API 概览、`IInventoryService` 接口、`IGameInventory` 接口、Steam Inventory Schema（库存模式）、`ISteamInventory` 接口。
- 本仓库 `docs/catalog-spike.md`、`docs/game-types.md` 中 M3a、M3b、M5b 的读取方法。
