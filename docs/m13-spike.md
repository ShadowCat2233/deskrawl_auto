# 深度托管与原生动作扩展技术预研（M13）

本文记录 M13 预研的结论，覆盖蓝图 `m11-m14-plan.md` 要求的原生动作（地面物品拾取、马车收取、满批自动开箱并跳过锁定宝箱、主动回城、进入指定关卡、切换难度、自动换装并严格排除神圣装备）以及托管编排所需的死亡回退、神话重刷/跨层、世界首领配额与断线自动重连的原生入口、前置状态与回读核验条件。

按 `clean-room.md` 与 `privacy.md`，本文不含游戏文本、本地化字符串、字符串字面量原文、存档内容或地图/物品名称实例，也不出现内存偏移数值、混淆类型名、混淆方法名与混淆字段名（元数据方法令牌值与函数地址同样不写），只出现未混淆的类型名与字段名、枚举常量名、函数签名、结构识别规则与职责描述。下文数据来自本机游戏（Unity 6000.3，IL2CPP，metadata v39）的 `GameAssembly.dll` 静态反汇编与以只读权限对运行中游戏的观察（D-015）。预研全程未修改游戏内存、未调用任何写入函数。

## 0. 结论

- **七类原生动作均能只调用游戏现成的非泛型托管方法闭环完成**，且与游戏自身按钮/交互走同一底层路径。所有对象解析（地图 `MapData`、物品 `ItemData`、槽位字符串 `uid`、实例 `GeneratedItemData`）都放在组件同一次主线程回调内完成并立即使用，**不跨回调缓存任何游戏对象指针**；宿主只传强类型标量与受限字符集字符串，权威结果一律由宿主只读回读裁决。
- **预研纠正了多处容易误判的语义**（若沿用直觉会直接丢货、删角色或死循环）：
  - 回城切换/取消方法在传送读条中会**取消读条**，托管不能用；托管默认走“取当前城镇或 `DefaultTown` 发起城镇传送”的 `() -> Boolean` 回城入口（战斗图内原生走读条，不绕读条）。
  - 马车两个 `List<LootDrop>` 实例字段中，只有被无参 `() -> IReadOnlyList<LootDrop>` 方法直接返回的那个是**真实载货列表**；另一个是每帧从地面重建的**附近待吸入候选临时缓冲**。现有 `game_state.rs` 把多个同类列表相加得到 `carriage_items` 会把候选缓冲算进去，M13 实现时必须修正为只读真实载货列表。
  - 马车上两个无参 `() -> Void` 方法分别是“停止协程并清空载货/卸货飞行列表（直接丢货）”与“回城时把载货抛撒到城镇地面（卸货协程）”，**都不是把货物收进背包**，严禁当作马车收取调用。
  - 开箱原生方法**不检查锁定标志**（既不查 `InventorySlot.Locked` 也不查实例 `Locked`），“跳过锁定宝箱”必须由组件侧显式过滤。开箱成功后重置全局冷却，单次回调连开多件必失败，因此设计为单步原语由宿主按冷却间隔驱动。
  - 底层进图方法一开始就写入 `GameManager.ActiveMap`（早于场景切换与波次/计划装载完成），**不能把 `ActiveMap` 单独变化当成进图完成**；本地角色没有服务器 `RunPlan`（M12a 已实机证实），也不能把 `RunPlan` 非空当进图必要条件。
  - `GameManager` 上几个无参布尔门禁语义完全不同：“是否在城镇”（区域等于 `Town`）、“切图/场景切换忙”、“在线云请求未决（`CharacterMode == Online` 且云客户端待处理计数大于 0）”，不能混用。
  - 自动换装链的清格方法**不检查锁定且整格清空**；换装前必须核对源格未锁定、`Count == 1` 与 `ItemUid` 匹配。换装辅助检查里有两个布尔语义是反的：一个“返回 true 表示黑雾未揭示不可穿”，一个“返回 true 表示同名传奇戒指双戴冲突不可穿”。
  - 主菜单角色界面上有一个签名相近的 `(CharacterMode, Int32) -> Void` 方法实际是**删除角色槽位**，绝非进入游戏；真正加载已有角色进游戏的是 `GameManager` 的实例 `(Boolean, CharacterMode, Int32) -> Void` 方法，且第一参必须传 `false`（`true` 是创建新角色）。
- **死亡失败回退与回城后的二次拾取**：死亡界面“复活”按钮底层为 `GameManager` 实例无参 `() -> Void` 复活重开本局方法（若当前是神话图且在线材料/配额不足会自动改走死亡回城）；“返回城镇”按钮底层为 `GameManager` 实例无参 `() -> Void` 死亡回城方法（方法体尾跳启动回城协程，死亡回城会触发原生马车把货物抛撒到城镇地面，因此死亡回城恢复后应先执行地面拾取再做背包/品质整理）。
- **神话裂隙两条关键入口**：指定层数入图用 `GameManager` 实例 `(MapData, Int32) -> Void` 方法（内部先查层数解锁，把层数钳制到 `1..=100` 写入 `WaveManager` 目标层数字段后走统一底层进图；与原生神话传送门交互落地时执行的是同一层数装载与入图逻辑，跳过了先在城镇放置临时传送门物体的视觉步骤）；结算重刷/下一层用 `MythicCompletionUI` 实例 `(Boolean) -> Void` 方法（内部调用 `WaveManager` 的 `(Boolean) -> Boolean` 核心方法并在成功时关闭结算面板，避免直接调核心方法导致结算面板残留遮挡）。
- **断线自动重连原生链可闭环且默认关闭**：在线会话就绪由主菜单会话就绪静态判定方法（读 `CloudClient` 上三个会话布尔字段任一非零）判定，云请求未决判定保持为 false；不依赖 `NetworkStatusWidget`（其连接状态是实例嵌套枚举字段而非静态字段，且其静态状态计算函数内部会调 Steamworks 接口检查，不作为组件读取路径）；槽位存在性用 `SaveSystem` 实例 `(CharacterMode, Int32) -> SaveSlotRecord` 方法非空校验；确认 `GameState == MainMenu` 后调 `GameManager` 实例 `(Boolean, CharacterMode, Int32) -> Void` 方法（`newCharacter = false`）。配置必须显式开启并显式给出 `CharacterMode` 与角色槽位序号，带指数退避与最大尝试次数封顶。

## 1. 方法与工具

- **只读探针扩展**：`crates/deskrawl-game/examples/m13_probe.rs` 新增 `vadis --vas <十六进制地址列表> [--len <窗口字节数>]` 子命令（用于查看被链接器 ICF 折叠/共用函数体或无独立元数据方法头代码块的内部地址原始字节，连续 4 个 `int3` 停止），配合既有 `disasm`、`callers`、`consts`、`layout`、`layoutall` 子命令。探针运行只申请 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`（`0x1010`）。
- **线性反汇编的两个坑**：
  - 方法尾部落在第一个 `ret` 之后的条件分支，线性工具按地址顺序输出，`jne/je` 跳转目标可能向后跳到更前面的块；判断分支归属必须以跳转目标地址为准，不能按打印顺序脑补。
  - ICF 会把函数体相同的 getter/setter 折叠到同一地址，`callers` 打印的方法名可能是折叠别名；对非独立方法头的内部代码地址调用（如难度 setter 主体被直接调用其内部地址）要用 `vadis` 直接读目标地址指令确认其写入的具体静态字段。
- **字段定位一律按名称/类型查运行时 `offset` 映射**：`layout.json` 含静态字段与否顺序不同，不能与类型字段列表按下标对齐；文档与代码均按“未混淆字段名 + 类型 + 非静态非 const”查精确偏移，静态字段从 `Il2CppClass` 的静态字段区按声明类型/索引读取。
- **IL2CPP 托管调用 ABI（与 `deskrawl-executor` 现有 `invoke` 对齐）**：
  - 值类型与枚举参数传指向值的指针；`Boolean` 参数按 1 字节布尔值准备（低字节为 `0/1`）；引用类型参数直接传对象指针（空引用传 `0`），`il2cpp_runtime_invoke` 的参数指针数组对应槽位放该指针值（引用类型槽位不要写成对象指针的地址）。
  - 引用类型返回值 `result` 即托管对象指针，**不可 `unbox`**；`Nullable<EquipSlotId>` 返回值是装箱对象，`unbox` 后按 `{byte has_value at 起始字节, Int32 value at 随后对齐位置}` 读取（小端下读取 8 字节无符号整数右移 32 位得 `value`，最低字节非零表示 `has_value`）。
  - 静态方法 `instance` 传 `0`；调用前后检查 `il2cpp` 异常指针非空则视为失败并清空异常，不重试。
- **基础布局（按字段职责名描述，不列偏移数值）**：
  - `List<T>`：读 `items` 数组引用、`_size` 整数计数与 `_version`；枚举快照前先读 `_size`，校验 `0 <= _size <= items 数组长度` 且设置合理上限（如 `256`），元素从引用类型数组数据区逐个读取。
  - 引用类型数组（`SZArray`）：长度读数组长度字段，元素为连续 8 字节引用槽。
  - `System.String`：字符数读字符串长度 `Int32` 字段（范围限制 `0..=256`），后续为 UTF-16LE 码元；组件内部对字符串做精确内容/非空比较可用字符数与逐码元比较，或复用已解析的字符串对象引用做指针相等比较（如 `ItemUid` 在同一背包格内未变时对象引用不变，但仍建议以字符内容比较为准）。
  - `UnityEngine.Object` 原生活性：托管对象非 `0` 且其原生对象指针字段 `m_CachedPtr` 非 `0`；GameObject 激活检查用 `UnityEngine.GameObject.get_activeInHierarchy`（签名 `实例 () -> Boolean`）。

## 2. 共享只读状态与“忙”门禁语义

| 状态/门禁 | 类型与结构识别规则 | 精确语义与托管用途 |
| --- | --- | --- |
| 游戏状态 | `GameManager` 单例（静态无参返回 `GameManager` 的 getter）上唯一的 `GameState` 类型实例字段 | `MainMenu` 或 `Playing`；`MainMenu` 是重连与主菜单判断门禁 |
| 当前区域 | `GameAreaManager` 单例（静态无参返回自身类型 getter）上唯一的 `GameArea` 类型实例字段（自动属性 backing 字段） | `Combat`、`Town`、`Fishing` |
| 是否在城镇 | `GameManager` 实例无参 `() -> Boolean` 方法：内部取 `GameAreaManager` 单例并返回其 `GameArea` 字段是否等于 `Town` | **只是“在城镇”判断**，不是切图忙；入图/开箱等前置可直接用 `GameArea` 字段判断 |
| 切图/场景切换忙 | `GameManager` 静态无参 `() -> Boolean` 方法（已逐指令核对：读取 `GameManager` 单例上一个 `Boolean` 实例忙字节，为 1 时**先调用弹“区域切换忙”提示的方法再返回 true**，为 0 时返回 false）；开箱方法与地图详情面板 Travel 按钮都在动作前调用它 | **组件与宿主都不要直接调用这个静态方法以免弹提示**；直接只读它检查的 `GameManager` 实例布尔忙字段（定位规则：反汇编该静态方法，取 `cmp byte ptr [reg + disp], 0` 后的 `disp` 并核对 `layout.json` 对应字段类型为 `System.Boolean`）。返回 true（字段为 1）时拒绝发起入图/开箱/层数切换 |
| 在线云请求未决 | `GameManager` 静态无参 `() -> Boolean` 方法：先取 `SaveSystem` 单例检查 `CharacterMode` 实例字段是否等于 `Online`，再检查 `CloudClient` 单例某整型计数字段是否大于 0；旁边有弹“区域切换忙”提示的静态无参方法 | 单机恒为 false；在线有未同步/待处理云请求时返回 true，传送发起与神话结算入口都会因它拒绝。只读主机状态建议采集该条件（读 `CloudClient` 计数与 `CharacterMode`），组件内可直接调用该静态方法（纯只读无副作用） |
| 未收拾战利品 | `GameManager` 静态无参 `() -> Boolean` 方法：存在未收拾战利品时返回 true 并弹提示（被地图详情面板 Travel 与神话传送门交互调用） | 会弹提示，**组件优先用只读地面掉落列表非空/计数代替弹窗检查**，避免托管时反复弹提示；若必须调用该方法注意其提示副作用 |
| 存档忙 | 沿用 M8c 已接入的 `actions.json` 中 `reads.save_busy`（`SaveSystem` 加载/保存忙布尔） | 所有组件写入前统一自查，忙则立即拒绝（D-024） |
| 传送读条中 | `TownPortalSystem` 上被传送发起方法写入、被无参 `() -> Boolean` getter 直接返回的 `Boolean` 实例字段（目标 `TownData`、`MapData`、`FishingMapData` 三个引用字段与读条布尔在同一张表，字段类型各自唯一） | true 表示正在传送读条；`ReturnTown` 前先判已在城镇且非读条则报无操作成功；切场稳定确认要求该字段为 false |
| 当前选中难度与上限 | 静态难度持有类（`Assembly-CSharp.dll` 中拥有恰好 3 个静态字段、类型依次为 `WorldDifficulty`、`WorldDifficulty`、`Nullable<WorldDifficulty>`，且具备对应静态无参 getter 与 `(WorldDifficulty) -> Void` setter 的静态工具类） | 第 0 个静态字段为当前选中难度，第 1 个为可用最高难度上限；进图、传送资格与地图界面均读第 0 个字段 |
| 地图完成集合 | `SaveSystem` 上的 `HashSet<string>` 完成键集合（见 `m12b-spike.md` 第 3 节，键为地图资产名加难度/层数分隔后缀） | 只读判断地图前置完成与神话层数解锁的底层依据；组件侧优先调游戏现成只读查询方法 |

枚举常量（实现时用 `enum_constants` 按常量名解析数值，禁止写死整数）：

- `WorldDifficulty`：`Normal`、`Nightmare`、`Inferno1`（共 3 个常量）；`WorldDifficultyMask`：`None`、`Normal`、`Nightmare`、`Inferno1`、`All`。
- `ItemType`：`Material`、`Consumable`、`Equipment`、`RandomEquipment`、`Rune`、`Gem`、`Commodity`（未鉴定随机装备是 `RandomEquipment`，`EquipmentManager` 部位匹配拒绝它，必须先鉴定）。
- `ItemRarity`：`Common`、`Uncommon`、`Rare`、`Legendary`、`Divine`、`RuneSet`（前 5 档 `Common..Divine` 对应普通到神圣装备品质；`RuneSet` 为套装符文品质，不属于装备 5 档处置）。
- `ItemEffect`（`ItemData.Effect` 字段的类型）：`None`、`UnlockSlave`、`OpenChest`、`TempBuff`（开箱筛选要求 `Effect == OpenChest`）。
- `CombatMapType`：`Normal`、`Mythic`、`Training`、`Treasure`、`WorldBoss`、`Heroic`。
- `GameArea`：`Combat`、`Town`、`Fishing`；`GameState`：`MainMenu`、`Playing`；`CharacterMode`：`Local`、`Online`。
- `AutoRunMode`：`Off`、`Rerun`、`NextStage`（M13 托管不依赖游戏下拉框自动模式，由宿主状态机显式决策重刷或下一层）。
- `HeroClass` 位掩码：`None`、`Barbarian`、`Mage`、`Hunter`、`Monk`、`All`（职业适用判断为当前英雄职业掩码与装备 `UsableClasses` 按位与不为 0）。
- `EquipSlotId`：`Weapon`、`Helm`、`Chest`、`Pants`、`Boots`、`Belt`、`Ring1`、`Ring2`、`Necklace`、`Shoulder`、`Gloves`、`Back`、`Minion`；`EquipSlotType`：`None`、`Weapon`、`Helm`、`Chest`、`Pants`、`Boots`、`Belt`、`Ring`、`Necklace`、`Gloves`、`Shoulder`、`Back`、`Minion`。**两者顺序不同（尤其 `Shoulder`/`Gloves`），不可强转**，必须调部位换算方法。
- `NetworkStatusWidget+ConnectionStatus`（嵌套枚举）：`NoInternet`、`SteamDisconnected`、`CloudDisconnected`、`Connected`。

## 3. 地面物品拾取

### 3.1 原生入口与实例定位

- **单件拾取方法**：`LootDrop` 实例无参 `() -> Void` 方法，结构识别规则：`LootDrop` 上无参、返回 `Void` 且方法体同时调用 `Inventory` 的入包方法 `(ItemData, Int32, String) -> Boolean` 与对象销毁 `UnityEngine.Object.Destroy` 的方法（唯一）。
- **整批拾取原生入口**：`LootManager`（`UnityEngine.MonoBehaviour` 子类）：
  - 静态无参 getter 签名 `() -> LootManager`，返回单例（其 backing 字段为 `LootManager` 类上唯一的自类型静态非 const 字段）。
  - 实例无参 `() -> Void` 全图拾取方法：结构识别为该单例类中读取 `LootManager` 上 `List<LootDrop>` 缓存列表与/或 `GameManager` 地面掉落列表、检查掉落 GameObject `activeInHierarchy` 并循环调用上述单件拾取方法的唯一方法。`LootManager` 自身有一个 `List<LootDrop>` 缓存字段（在单例字段列表中按偏移/用途识别，但调用整批拾取无需宿主手工枚举它）。
- **外部按键包装方法（不建议调用）**：`LootManager` 上另一个无参 `() -> Void` 按键入口会先检查 `GameState == Playing`、UI 模态与拖拽等条件再调内部拾取逻辑；托管直接调内部全图拾取方法（或快照地面列表逐个调单件拾取）更干净，且开箱/回城后也能在城镇调用。

### 3.2 单件拾取方法原生分支行为（逐分支核对）

1. 开头门禁：掉落上的“已拾取”布尔字段（该单件拾取方法开头读取并置位的 `LootDrop` 实例布尔字段）已为 true 直接返回；`SaveSystem` 单例忙布尔（与存档/加载中忙检查同字段）为 true 直接返回。
2. 物品掉落分支：调用 `Inventory` 入包方法 `(ItemData, Int32, String) -> Boolean`（`Inventory` 单例由静态无参 `() -> Inventory` getter 获取）。
   - **返回 false（背包满或材料达持有上限）**：弹出“背包已满”或“材料已达上限”本地化提示后**立即返回**，**不写已拾取标记、不移出地面列表、不销毁物体**，掉落原样留在原地。
   - **返回 true 但只是部分堆叠**（入包数小于掉落堆叠数）：扣减剩余数量并刷新地面标签后返回，不销毁物体。
   - **返回 true 且全部拾取**：写已拾取标记为 1 → 调用 `GameManager` 的实例 `(LootDrop) -> Void` 移除方法（从 `GameManager` 上地面掉落 `List<LootDrop>` 字段移除元素，底层为列表移除语义）→ `UnityEngine.Object.Destroy` 销毁 GameObject。
3. 金币掉落分支：给玩家金币统计字段加值 → 置已拾取标记 → 销毁。
4. 药水充能掉落分支：更新 `HealthPotionSystem` 充能 → 置已拾取标记 → 销毁。

### 3.3 组件动作与回读核验

- **组件原语 `PickupGround`**：单次主线程回调内自查 `GameState == Playing`、`!切图/场景切换忙`、`!存档忙`；获取 `LootManager` 单例非空且 `m_CachedPtr != 0` 后调用其内部整批拾取无参方法。若希望每次有确定上限，可改为快照地面 `List<LootDrop>`（上限 128 个，按 `_size` 严格校验）逐个过滤 `activeInHierarchy` 调单件拾取方法；首版建议**快照地面列表逐个调单件拾取（上限 `max_pickups` 由参数指定，单次最多 32 个）**，因为直接调整批方法会遍历全场掉落，而快照分批更利于单步实机验收控制爆炸半径。
- **回读核验（宿主只读）**：地面掉落数 `ground_drops` 减少、或背包内容摘要/金币/药水充能变化；若 `ground_drops` 未变且背包签名未变，判本次无进展（背包满/材料上限/门禁拒绝），**不原地无脑重试**，返回明确原因。背包满导致的保留属于安全行为，不产生物品丢失。

## 4. 马车收取

### 4.1 真实载货列表定位（关键纠偏）

- 入口字段：`GameManager` 未混淆实例字段 `HorseCarriage`（类型 `HorseCarriage`），以及 `HorseCarriage` 上未混淆 `Int32` 实例字段 `Capacity`（载货容量）。
- `HorseCarriage` 上有多个 `List` 类型字段，必须按方法体特征区分：
  - **真实载货列表**：`HorseCarriage` 上被“实例无参 `() -> IReadOnlyList<LootDrop>` 方法”**直接原样返回**的 `List<LootDrop>` 实例字段；同时被实例无参 `() -> Int32` 数量 getter 读取计数、被满载判断方法（比较该列表计数与 `Capacity`）读取。实现定位规则：解析 `() -> IReadOnlyList<LootDrop>` 方法的机器码，取其中 `mov rax, [rcx + disp]` 的 `disp` 作为字段偏移，并核对 `layout.json` 中该偏移处的字段类型确为 `List<LootDrop>`（与既有 `returned field` 识别模式一致，不写死偏移）。
  - **卸货飞行中列表**：类型为 `List<HorseCarriage 嵌套卸货飞行类>`，不是载货列表。
  - **附近待吸入候选临时缓冲**：另一个 `List<LootDrop>` 字段，在每帧更新的重建方法中被清空后从 `GameManager` 地面掉落列表重新筛选填充。它不是车上已有的货；`game_state.rs` 目前把多个 `List<LootDrop>` 求和，M13 应改为只读上述真实载货列表（并修正 `carriage_items` 口径）。

### 4.2 严禁误调的方法与推荐收取链

- **严禁调用 1（清空丢货）**：`HorseCarriage` 无参 `() -> Void` 方法，停止相关协程并调用 `Array.Clear` 清空载货列表与卸货飞行列表——直接丢光车上货物。
- **严禁调用 2（抛到地上）**：`HorseCarriage` 无参 `() -> Void` 方法，启动内部协程把载货 `Transform` 重新设父到城镇卸货点、随机散开坐标并清空载货列表——这是回城卸货到地面的逻辑，不是收入背包。死亡回城协程也会触发这一原生抛货行为。
- **原生重置载货方法**（`HorseCarriage` 无参 `() -> Void`，被进图流程调用）：只在新一局入图时调用，托管整理阶段不要调用。

**推荐组件原语 `CarriageCollect`**（全部只调现成非泛型方法，无指针跨回调缓存）：

1. 前置：`GameState == Playing`、`!切图/场景切换忙`、`!存档忙`，`GameManager.HorseCarriage` 非空且 `m_CachedPtr != 0`。
2. 读取真实载货列表，校验 `0 <= _size <= max(Capacity 上限合理倍数, 固定安全上限 256)` 且不超过 `items` 数组长度；把元素快照到栈上固定容量数组（如 128 个一批，超出分批循环或本轮只处理前 128 个），过滤：引用非 `0`、`m_CachedPtr != 0`、单件已拾取标记为 0、掉落的 GameObject `activeInHierarchy` 为 true（已不在场景的不动）。
3. 对快照中的每个 `LootDrop` 调单件拾取方法（第 3 节），传入每次动作的数量上限参数（如 `max_collect` 默认 32）。背包满时单件拾取原生保留物品在原地，部分堆叠原生扣减剩余数，**零丢失**。
4. 全部调用完成后，调用 `HorseCarriage` 的**清理已销毁引用方法**：结构识别为无参 `() -> Void`、方法体对真实载货列表调用 `RemoveAll`（泛型谓词闭包体仅做“对象引用为 null 或 `m_CachedPtr` 为 0”判断）且不修改 `Transform` 父节点、不调 `Array.Clear` 的方法。它只同步移除刚才已被销毁的条目，不清除背包满而保留在车上的活物。
5. **宿主回读核验**：只读真实载货数 `carriage_items`（修正后口径）减少，或背包签名增加；若返回“已发起数 > 0 但载货数与背包签名均未变”，判失败/背包满并停止本轮重试。

## 5. 满批自动开箱（跳过锁定宝箱）

### 5.1 原生入口、参数与原生保护

- **系统单例**：`ConsumableItemSystem`，静态无参 getter `() -> ConsumableItemSystem`（类上唯一自类型静态非 const backing 字段）。
- **使用/开箱方法**：`ConsumableItemSystem` 实例方法，签名 `(Int32 slotIndex, Boolean confirmed, 目标上下文引用参数) -> Boolean`（第三参数类型为混淆引用类型，本文略去类名）。结构唯一识别：类中唯一参数个数为 3（`Int32`、`Boolean`、一个引用类型）、返回 `Boolean`、方法体读取 `ItemData.Effect` 并与 `ItemEffect` 常量比较的方法。
- **参数传递**：
  - `slotIndex`：`Inventory` 槽位数组的**下标**（`0..len-1`），不是槽位编号字符串。`Inventory` 单例由静态无参 `() -> Inventory` getter 获取，槽位数组为 `Inventory` 上唯一的 `InventorySlot[]` 实例字段。
  - `confirmed`：传 `false`（开箱效果走非确认分支；若遇到原生需确认分支，本动作候选只限 `Effect == OpenChest`，预研确认宝箱分支不依赖该布尔为 true）。
  - 第三参数：传 `0`（空引用）。已核对方法体内对该参数只读取一次并与对象字段做指针相等比较（`cmp [reg+off], rax`），**不做任何解引用**，传空指针完全安全。

### 5.2 原生门禁与“锁定”缺口

原生方法内部已实现的门禁（任一不满足即返回 false，不产生效果）：存档系统忙拒绝、使用冷却计时字段大于 0 拒绝、`OpenChest` 效果分支检查切图/场景切换忙、玩家死亡拒绝、防重复开启集合检查、按宝箱预计掉落估算背包可用空位不足拒绝。开箱奖励直接经 `Inventory` 入包方法入包，不在地面生成掉落。

**原生缺口：该方法不检查锁定状态**。因此“跳过锁定宝箱”必须由组件在调用前双重过滤：

- `InventorySlot` 上未混淆 `Boolean` 字段 `Locked` 为 false；
- 槽位对应实例 `GeneratedItemData` 的未混淆 `Boolean` 字段 `Locked` 也为 false（`GeneratedItemData` 通过实例注册表按 `InventorySlot.ItemUid` 查询：与 `deskrawl-game` 现有背包快照中定位实例数据的查询链一致——找到实例注册表类/方法或字典按字符串键查 `GeneratedItemData`；若某格无 `ItemUid` 或查不到实例数据，**保守跳过该格**并在响应计数中体现，绝不冒险开锁定箱）。

完整候选条件（组件单次回调内重新读取核对）：

```text
slot_ptr != 0 且 m_CachedPtr != 0
slot.Item != 0 且 slot.Item.m_CachedPtr != 0
slot.Item.Type == ItemType.Consumable（枚举常量解析值）
slot.Item.Effect == ItemEffect.OpenChest（枚举常量解析值）
slot.Locked == 0
gen = 按 slot.ItemUid 查到的 GeneratedItemData；gen != 0 且 gen.Locked == 0
Inventory 使用冷却计时字段 <= 0（复用原生方法返回值即可，组件前置读可选）
```

### 5.3 冷却约束与单步原语

- 每成功开启 1 个宝箱会重置全局使用冷却计时字段，单次回调连续开第 2 个会因冷却大于 0 返回 false。因此**不要试图在一次回调里循环开完整批**。
- 组件原语 `OpenNextChest { min_slot_exclusive }`：单次回调扫描槽位数组，只开**第一个满足条件且下标大于 `min_slot_exclusive`（传 `-1` 表示从头开始）**的宝箱一次。成功发起则 `Outcome = Ok`，`returned_a` 返回本次开的槽位下标，`returned_b` 返回 `1`；无候选返回 `NoOp`（或 `Outcome = Ok` 且 `returned_b = 0`，规范中统一约定一种编码），门禁拒绝返回对应 `Refused`/`Failure`。
- 宿主驱动循环：投递 `OpenNextChest` → 只读确认源格 `ItemUid` 消失/堆叠数减少或背包摘要变化 → 等待冷却间隔（保守固定间隔如 `0.6..1.0s`，并可在下一轮由原生返回 false 兜底退避）→ 下一轮直到返回“无候选”、背包满或达到用户配置的本次最多开箱数。中途锁定状态变化以每次回调内重读为准。

## 6. 主动回城与传送状态机

### 6.1 `TownPortalSystem` 原生方法分层

`TownPortalSystem` 单例：静态无参 `() -> TownPortalSystem` getter。目标城镇来源：`GameAreaManager` 单例未混淆字段 `DefaultTown`（类型 `TownData`）和 `GameAreaManager` 上 `TownData` 类型的当前城镇 backing 字段（结构识别：当前城镇 getter 读取的字段，或排除 `DefaultTown` 后类型为 `TownData` 的另一实例字段）。

| 方法签名（`TownPortalSystem` 实例方法，除注明外） | 行为 | M13 使用策略 |
| --- | --- | --- |
| `() -> Boolean`（UI 回城切换/取消入口） | 若当前读条中则调用取消读条方法，否则发起回城 | **严禁托管调用**（会误取消正在进行的读条） |
| `(TownData) -> Boolean`（城镇传送入口） | 目标非空存活；若 `GameArea == Town` 且当前城镇已是目标则弹提示返回 false；检查目标 `TownData` 的 `Prerequisite`（`MapData`）完成解锁；通过则调统一传送发起方法 | 被回城无参入口内部调用；组件直接用回城无参入口即可 |
| `() -> Boolean`（回城入口） | 对当前城镇（空则用 `DefaultTown`）调城镇传送入口，返回是否成功发起 | **`ReturnTown` 默认入口** |
| `() -> Boolean`（立即回城入口，跳过读条） | 要求 `GameState == Playing`、当前/默认城镇非空、云请求未决为 false；直接写目标并调落地方法，跳过读条 | 神话完成界面“回城”按钮用的就是它；首版默认不用，保留为规范备选（跨难度/异常紧急撤离后续需要再评审） |
| `(TownData, MapData, FishingMapData) -> Boolean`（统一传送发起） | 要求 `GameManager` 存活且 `GameState == Playing`、读条标志 false、HUD 某计时 `<= 0`、云请求未决 false、玩家非死亡/非采集且战斗状态允许；写三个目标引用、置读条标志并触发玩家状态切换；若“是否在城镇”为 true 则跳过读条直接调落地方法 | 由回城/进图入口内部调用，组件不直接拼三引用调用 |
| `() -> Void`（取消传送读条） | 清读条标志、计时与三个目标引用、恢复玩家状态并触发事件 | 仅用于异常恢复：读条标志卡住超时后调用一次清理残留状态 |
| 落地无参方法（内部私有） | 若云请求未决则弹提示并调取消读条；城镇目标非空时执行淡入淡出并调 `GameAreaManager` 区域切换协程切到 `GameArea.Town` | 不直接调用，由上面公开入口驱动 |

### 6.2 组件原语与宿主稳定确认

- **组件原语 `ReturnTown`**：
  1. 自查 `GameState == Playing`、存档不忙、云请求未决为 false。
  2. 若 `GameArea == Town` 且传送读条布尔为 false：直接返回成功且 `returned_b = 0`（无操作，本就在城镇）。
  3. 若传送读条布尔已为 true：不重复发起，返回成功且 `returned_b = 2`（已在读条中，交宿主等待），避免重入。
  4. 否则调用回城入口 `() -> Boolean`；返回 true 则 `returned_a = 1, returned_b = 1`，false 则返回失败（由宿主只读重判原因）。
- **“回城切场残留状态稳定确认恢复”（宿主只读判据，必须全部同时满足）**：
  - `GameState == Playing` 且 `GameArea == Town`；
  - 传送读条布尔为 false、`!切图/场景切换忙`、云请求未决为 false；
  - `GameManager.ActiveMap` 引用在两次采样间不再剧烈变化（允许短暂切场引用残留，但下方连续采样要求字段快照一致）；
  - **连续两次只读采样（间隔不少于 `500ms`）以上全部字段值一致**（外加 `ground_drops`/`carriage_items` 在稳定期内非递增突变），状态机才从“等待回城稳定”推进到“城镇整理”。
- 若回城发起后超过配置的超时（默认 `30s`）仍处于读条中，先投递一次“取消传送读条”（可作为 `ReturnTown` 的模式参数或独立恢复分支，单次恢复最多执行一次）再观察；仍不能稳定则暂停托管并给中文原因，绝不无限循环回城。

## 7. 进入指定关卡、切换难度与世界首领/神话裂隙

### 7.1 `MapData` 解析与只读字段

- **地图标识**：`MapData` 没有字符串 ID 字段，地图 ID 即 Unity 资产名（原生短字符串读取沿用 M12a/M12b 已验证的 `m_CachedPtr` SSO 布局读取，81/81 地图名有效）。宿主传入组件的 `map_id` 必须严格匹配 ASCII 白名单 `^[A-Za-z0-9_-]{1,64}$`（长度 1..=64，其余字符一律协议层拒绝）。
- **字符串构造**：`il2cpp_string_new`（UTF-8 C 字符串入参，以 NUL 结尾的 65 字节栈上缓冲，末尾写 0）构造托管字符串。仅允许在组件主线程回调内构造并立即使用。
- **解析成 `MapData`**：`SaveSystem` 实例方法 `(String) -> MapData`（结构识别：`SaveSystem` 上唯一的 `(String) -> MapData` 实例方法，内部调用 `Resources.Load` 按资产名加载地图资产）。在主线程调用安全，返回非空且 `m_CachedPtr != 0` 才继续。
- **`MapData` 未混淆只读字段**：`Prerequisite`（`MapData`）、`MapType`（`CombatMapType`）、`IsLockedInDemo`、`IsUnavailable`、`EntryRequirements`（`MapEntryRequirement[]`）、`MaxEncounters`、`IsMiniBoss`、`BossEncounter`、`FirstBossWave`、`StartTime`（`String`）、`EndTime`（`String`）。
- **可用性综合判定**：`MapData` 实例无参 `() -> Boolean` 方法（内部综合处理 `Heroic` 活动分支、`IsUnavailable`、当前难度、限时图 `StartTime`/`EndTime` 按 UTC 偏移换算后的 `now >= start && now < end` 时间窗比较）。`MapData` 字段名 `StartTime`/`EndTime` 是未混淆字段名。

### 7.2 入场资格与地图解锁只读判定

- **静态入场资格检查 `() -> Boolean` 之外的 `(MapData) -> Boolean` 静态方法**：在 `TownPortalSystem` 上，结构识别为 `static Boolean` 返回、参数仅 1 个 `MapData`、不弹提示、被实例 `(MapData) -> Boolean` 包装方法（失败时弹“材料不足”提示的那个）与波次首领逻辑共同调用的纯检查方法。
  - 行为：先调 `map` 的可用性方法；若 `MapType == WorldBoss` 额外要求世界首领剩余次数（`SaveSystem` 实例 `() -> Int32` 方法）大于 0；再按当前选中难度过滤 `EntryRequirements`（元素类型 `MapEntryRequirement`：基类 `MaterialRequirement` 有未混淆字段 `Item` 与 `Amount`；子类额外有 `WorldDifficultyMask` 掩码字段，过滤条件 `(mask & (1 << diff)) != 0`，具体字段偏移按字段类型 `WorldDifficultyMask` 与 `Item`/`Amount` 查运行时 `offset` 并注意对齐填充），要求 `Inventory` 实例 `(ItemData) -> Int32` 精确持有量方法返回值大于等于 `Amount`。
  - **重要纠正**：点击入图与调用入场资格方法**不会扣除材料或首领次数**。材料扣除方法仅被波次管理器的首领遭遇逻辑调用，因此组件在入图前做资格检查是完全安全的，不会重复扣费。
- **地图前置难度解锁静态查询**：`SaveSystem` 静态 `(MapData, WorldDifficulty) -> Boolean` 方法（内部取地图资产名与难度格式化完成键后查完成集合）。普通图入图前置要求的是**当前选中难度下**前置地图已完成。

### 7.3 普通关卡入图（`EnterMap` 普通分支）

- **首选组件入口**：`TownPortalSystem` 实例 `(MapData) -> Boolean` 传送方法（结构识别：参数仅 `MapData`、返回 `Boolean`、方法体同时调用统一传送发起 `(TownData, MapData, FishingMapData) -> Boolean` 与静态入场资格方法、并在前置失败时弹提示的方法）。这也是游戏地图详情面板 Travel 按钮内部调用的原生入口。静态入场资格方法已逐调用点核对：**内部只调用地图可用性方法、首领剩余次数方法、按难度过滤入场需求的方法和背包精确持有量方法，完全不含弹提示或本地化调用，纯只读无副作用**；而云请求未决静态方法也已核对纯只读无弹窗（弹区域切换忙提示的是它旁边独立的静态方法）。
- **组件前置显式核对**（在调它之前先做，避免无谓弹提示）：
  - `GameState == Playing`、存档不忙、`!切图/场景切换忙`、云请求未决为 false；
  - 地面掉落列表为空（用只读地面掉落计数为 0 替代会弹窗的“未收拾战利品”检查；非空则返回专门拒绝原因提示先拾取）；
  - `map.MapType != Mythic`（神话图带层数走另一分支；若对神话图不带层数调普通入口会被拒绝或走默认层，规范规定 `MapType == Mythic` 时必须给 `mythic_tier`）；
  - 若要求“从城镇干净入图”（默认推荐 `require_town = true`）：要求 `GameArea == Town` 且非读条。若允许战斗图内直接切换，原生会走传送读条且受死亡/采集/战斗状态限制；首版规范默认要求先在城镇（状态机跨图切换一律先 `ReturnTown` 稳定后再 `EnterMap`），避免战斗读条被打断。
- **底层进图协程特性**（了解以便回读）：底层 `GameManager` 实例 `(MapData) -> Void` 进图方法会立即写 `ActiveMap = map`，读取当前难度拼键并 `StartCoroutine` 入图协程（HUD 淡出 → 场景切换 → 在线分支向服务器发起开局请求拿 `RunPlan` 并做难度字符串一致性核对 / 本地分支直接用本地波次 → 重置马车、装载 `WaveManager` 地图与波次计划 → 横幅 → HUD 淡入）。`TownPortalSystem` 的 `(MapData) -> Boolean` 在城镇内走统一传送发起的立即落地分支，最终也汇入这套原生流程。

### 7.4 切换难度（`SetDifficulty`）

- **原生切换方法**：上述“静态难度持有类”的静态 `(WorldDifficulty) -> Void` 方法（区别于另一个只写当前难度字段不发事件的静态 setter）。反汇编逐指令确认其行为：
  - `arg <= 上限字段` 且 `arg != 当前选中难度`（相等直接返回，幂等安全）；
  - `GameManager` 单例非空且其 `GameConfig` 类型实例字段（`Config`）非空；`GameConfig` 实例方法 `(WorldDifficulty) -> DifficultyTierConfig`（查 `DifficultyTiers` 配置数组）返回非空；
  - 通过后调用内部 setter 主体（已用 `vadis` 核实写入的就是当前选中难度静态字段）写 `当前选中难度 = arg`，再读取静态 `Action<WorldDifficulty>` 事件字段并调用委托（刷新地图界面/难度高亮等订阅者）。正常游戏运行该事件有订阅者；组件调用前可额外只读确认该静态委托引用非空（若为空按原生同样行为但返回明确警告，或直接拒绝避免空引用异常——规范选**拒绝并返回失败**更稳）。
- **另一个字符串入口（只记录、不用）**：静态难度类上还有 `(String) -> Void` 解析枚举名并经 `GameConfig` 钳制方法更新难度与上限并发事件的方法（读档恢复用）。托管传强类型 `WorldDifficulty` 整数枚举值，不走字符串解析。
- **组件原语 `SetDifficulty { difficulty }`**：
  1. 用 `enum_constants` 核对 `difficulty` 是 `WorldDifficulty` 的合法枚举值，否则拒绝。
  2. 读当前选中难度与上限：若 `difficulty == 当前选中难度` 返回无操作成功；若 `difficulty > 上限` 返回拒绝（原因：难度超出当前可用上限）。
  3. 确认 `GameConfig` 与 `(WorldDifficulty) -> DifficultyTierConfig` 配置非空、难度变更静态事件委托非空后，调用静态 `(WorldDifficulty) -> Void` 切换方法。
  4. 同回调内回读当前选中难度静态字段，等于目标返回 `Ok`，不等返回失败（不盲目重发）。
- **宿主回读与跨难度顺序**：宿主只读当前选中难度静态字段值并映射为 `enum_constants` 常量名比对。跨难度推进流程必须先 `SetDifficulty` 确认生效，再 `EnterMap`（因为地图入图前置 `Prerequisite` 是按当前选中难度检查完成情况的，直接换图不切难度会失败）。难度切换建议在城镇执行。

### 7.5 世界首领配额与开放状态（只读）

- **识别条件**：地图 `MapType == CombatMapType.WorldBoss` 且 `map` 可用性方法返回 true，并通过静态入场资格方法（内部已要求首领剩余次数 `> 0` 且当前难度入场材料充足）。
- **配额数据**：
  - `SaveSystem` 上唯一的 `SaveContainer` 类型实例字段 → `SaveContainer` 上未混淆字段 `WorldBossEntries`（类型 `WorldBossEntryState`）→ 未混淆字段 `day`（`Int64`）与 `used`（`Int32`）；常量 `DailyLimit`（const `Int32`，本机值 100，用常量值读取接口读取）。
  - **权威剩余次数方法**：`SaveSystem` 实例无参 `() -> Int32` 方法（已核对反汇编，**纯只读无任何字段写入**）：
    - 当 `CharacterMode == Online`：从 `CloudClient` 单例的存档容器链读取首领配额 `day`，取不到/链为空会走空引用异常慢路径（故组件调用前应先确认 `CloudClient` 单例非空且 `m_CachedPtr != 0`）；
    - 本地模式：读 `SaveContainer.WorldBossEntries.day`；
    - 将 `day` 与实例周期日方法（`() -> Int64`，纯只读）返回的当前周期日比较：不相等返回 `DailyLimit`；相等则调实例 `() -> WorldBossEntryState` 方法取记录并返回 `max(0, DailyLimit - used)`。
  - 宿主纯内存只读回读可同时核对 `WorldBossEntryState.day/used` 字段（本地容器路径明确）与组件返回的剩余次数一致。

### 7.6 神话裂隙（入图、层数读取、结算重刷/下一层）

- **最低难度门槛**：`GameConfig` 未混淆字段 `MinMythicDifficulty`（`WorldDifficulty`）。`GameConfig` 单例可由 `GameManager.Config` 字段读取。静态无参 `() -> Boolean` 神话门槛检查方法检查当前难度是否满足该门槛。
- **层数解锁静态方法**：`SaveSystem` 静态 `(MapData, Int32) -> Boolean` 方法（结构识别：`SaveSystem` 上唯一参数为 `(MapData, Int32)`、返回 `Boolean`、内部做 `1..=100` 范围判断并格式化神话完成键查完成集合的方法）。规则：`tier < 1 || tier > 100` 或难度低于神话门槛返回 false；`tier == 1` 返回 true；更高层要求完成集合存在上一层完成键。
- **当前/目标层数字段区分**：
  - `WaveManager` 上有两个相邻的 `Int32` 自动属性 backing 字段（神话当前层数与目标层数）。定位规则：解析 `GameManager` 的层数入图方法 `(MapData, Int32) -> Void`，找它对 `WaveManager` 引用写入 `Int32` 的那个字段偏移作为**入图目标层数字段**；`WaveManager` 的 `(Boolean) -> Boolean` 重刷核心方法从另一字段读当前层数并递增写入该目标字段。文档与实现均用方法体写入位置交叉核对，不写死偏移。
  - `WaveManager` 当前地图引用：实例无参 `() -> MapData` getter（在 `WaveManager` 上多个 `MapData` 字段中，按该 getter 读取的字段定位，并与 `GameManager.ActiveMap` 一致核对）。
- **指定层数入图（`EnterMap` 神话分支）**：
  - 调用 `GameManager` 实例 `(MapData, Int32) -> Void` 方法（结构识别：`GameManager` 上唯一参数为 `(MapData, Int32)`、返回 `Void`、方法体同时调用上述 `(MapData, Int32) -> Boolean` 层数解锁静态方法与底层 `(MapData) -> Void` 进图方法的实例方法）。其行为：层数解锁检查 false 直接不动作；否则把层数钳制到 `1..=100` 写入 `WaveManager` 目标层数字段并调用底层进图方法。
  - **与原生传送门交互的差异说明**：游戏原生流程是入场 UI 按钮先在城镇生成神话传送门 GameObject，玩家与传送门交互时才执行“材料检查、写层数、进图、销毁传送门”。本原语直接执行了原生传送门交互落地时的同一“层数解锁 → 写目标层数 → 底层进图”逻辑，跳过了放置临时传送门物体的视觉步骤；为避免绕过材料/区域检查，组件在调用前**必须显式核对**：`GameArea == Town`、`GameState == Playing`、`map.MapType == Mythic`、非读条、`!切图/场景切换忙`、云请求未决 false、静态入场资格 `(MapData) -> Boolean` 为 true、层数解锁 `(MapData, Int32) -> Boolean` 为 true。
- **神话结算重刷/下一层（`MythicAdvance`）**：
  - 组件调用 `MythicCompletionUI` 实例 `(Boolean) -> Void` 结算动作方法（结构识别：`MythicCompletionUI` 上唯一参数为单个 `Boolean`、返回 `Void`、内部调用 `WaveManager` 的 `(Boolean) -> Boolean` 方法并在成功时调用自身无参 `Hide()` 的方法）。`MythicCompletionUI` 单例由静态无参 `() -> MythicCompletionUI` getter 获取。
  - 该方法原生行为：先查面板防重入布尔（该方法的守卫字段）与云请求未决（未决时弹忙提示并拒绝）；调 `WaveManager` 实例 `(Boolean) -> Boolean` 重刷核心方法；成功则置防重入并 `Hide()` 面板，失败则刷新面板倒计时/状态。
  - `WaveManager` 重刷核心方法前置：内部结算布尔标志为 true、`WaveManager` 当前地图的静态入场资格检查通过；参数为 true（下一层）时还要求“切图/运行内部忙字节”为 false 且目标层数 `+1` 通过层数解锁检查；层数钳制到 `1..=100` 写目标字段，按需重置运行计划状态后启动波次重启协程（本地/无计划分支）或调 `GameManager` 的无参运行重开方法。
  - **组件前置与参数**：参数 `next_tier: bool`（false 表示重刷当前层，true 表示下一层）。组件显式核对 `GameState == Playing`、`MythicCompletionUI` 单例非空、未混淆 `Panel` 字段（`GameObject`）非空且激活或现有 `completion_shown` 静态标志为 true、防重入守卫字节为 false、云请求未决 false，再调 `(Boolean) -> Void` 结算动作方法。成功后组件立即读面板静态显示标志或防重入状态，并在响应里回传调用的目标层数预期值（重刷则当前层数不变）。
  - **宿主核验**：`completion_shown` 变为 false、`GameState == Playing`、区域随后进入 `Combat` 且层数/波次进入新一局；若 `completion_shown` 仍为 true 且层数/波次状态未变，判失败，允许在冷却间隔后有限重试（上限配置），不每 tick 狂发。不调用 `MythicCompletionUI` 上接收 `AutoRunMode` 的下拉框设置方法，避免与用户游戏设置互相覆盖。

## 8. 自动换装（严格排除神圣装备）

### 8.1 字段与原生只读辅助方法

- **装备管理器**：`EquipmentManager` 单例（静态无参 `() -> EquipmentManager` getter）。两个 `Dictionary` 实例字段按 value 泛型参数类型精确区分：`Dictionary<EquipSlotId, ItemData>`（各槽当前装备底材）与 `Dictionary<EquipSlotId, String>`（各槽当前装备 `ItemUid`）。
- **关键未混淆字段**：
  - `ItemData`：`Type`（`ItemType`）、`Rarity`（`ItemRarity`）、`EquipSlot`（`EquipSlotType`）、`UsableClasses`（`HeroClass`）。
  - `InventorySlot`：`Item`（`ItemData`）、`Count`（`Int32`）、`ItemUid`（`String`）、`Locked`（`Boolean`）；`Inventory` 上 `InventorySlot[]` 槽位数组与未混淆 `Capacity`（`Int32`）。
  - `GeneratedItemData`：`Locked`、`IsAncient`、`IsBlackMist`、`Bound` 及黑雾揭示引用字段（该引用类型的首个 `Boolean` 字段为揭示状态标志，按字段类型在 `layout.json` 中定位，不依赖混淆字段名）。

| 辅助方法（均在 `EquipmentManager` 上，除注明外） | 签名与静态性 | 精确返回语义 |
| --- | --- | --- |
| 部位类型换算 | `static (EquipSlotId) -> EquipSlotType` | `Ring1/Ring2 -> Ring`，其余按映射表转换，`Shoulder`/`Gloves` 正确映射，越界返回 `None` |
| 部位与类型匹配检查 | `static (ItemData, EquipSlotId) -> Boolean` | `item` 非空且 `m_CachedPtr != 0`、`item.Type == ItemType.Equipment`（未鉴定不可穿）、`item.EquipSlot == 部位类型换算(slot)`、槽位已解锁时返回 true |
| 槽位解锁检查 | `static (EquipSlotId) -> Boolean` | 槽位是否解锁（含 `Minion` 仆从装备特殊解锁条件） |
| 槽位推荐解析 | 实例 `(ItemData) -> Nullable<EquipSlotId>` | 按候选槽过滤部位匹配后，优先返回当前穿戴字典为空的槽位，全满返回第一个可穿槽；返回值是装箱对象，按 `Nullable` 布局 `unbox` 读取。组件首版建议由宿主显式传入 `EquipSlotId` 目标槽（如戒指按哪个槽提升大由宿主决定，或组件仅在参数指定“自动选槽”标志时调用此方法） |
| 等级需求检查 | `static (ItemData, String uid) -> Boolean` | 玩家等级（内部解密混淆整型）大于等于装备需求等级 |
| 职业适用检查 | `static (ItemData) -> Boolean` | 非 `Equipment` 且非 `Rune` 恒 true；否则当前英雄职业掩码与 `item.UsableClasses` 按位与不为 0 |
| 黑雾未揭示检查（**反向布尔**） | `static (String uid) -> Boolean` | 返回 **true 表示未揭示黑雾装备不可穿戴**（实例 `IsBlackMist != 0` 且揭示引用为空或其布尔标志为 0） |
| 同名传奇戒指双戴冲突检查（**反向布尔**） | 实例 `(ItemData, String uid, EquipSlotId) -> Boolean` | 返回 **true 表示冲突不可穿戴**（目标为 `Ring` 且实例品质 `>= ItemRarity.Legendary` 且另一戒指槽穿戴底材 `ItemData` 的底材标识方法与候选相同） |
| 读当前槽装备底材 | 实例 `(EquipSlotId) -> ItemData` | 空槽返回 null |
| 读当前槽装备 uid | 实例 `(EquipSlotId) -> String` | 空槽返回 null（托管对象引用，不 unbox） |

### 8.2 原生写入与 UI 完整穿戴链（5 步精确顺序）

已核对游戏背包格点击/穿戴回调的完整原生顺序：

1. **组件侧前置全量校验**（任一不满足立即拒绝，不做任何写入）：
   - `GameState == Playing`、`GameArea == Town`（首版限定在城镇换装，最安全；若后续支持战斗图换装需另评审）与 `!存档忙` 且 `!切图/场景切换忙`；
   - 源格 `srcIndex` 合法，槽位非空，`Count == 1`（装备应为 1；防止整格清空误伤多堆叠物），`slot.Item` 非空存活，`slot.ItemUid` 非空；
   - **源格 `slot.Locked == 0`**（锁定背包格跳过自动换装，绝不先解锁再换）；
   - `item.Type == ItemType.Equipment` 且 **`item.Rarity != ItemRarity.Divine`（组件内再次硬编码排除神圣品质，双重保险）**；
   - `uid` 字符串长度合理（`1..=128`）且与源格 `ItemUid` 内容一致（防止宿主给的 `srcIndex` 与 `uid` 错配换错物品——用字符串逐字符比较或先调用只读 getter 比对，组件实现时以 `String.Length` + 逐码元比较最稳，无需额外方法 token）；
   - 依次调用原生检查：部位匹配 `(ItemData, EquipSlotId) -> Boolean` 为 true、槽位解锁为 true、等级需求为 true、职业适用为 true、黑雾未揭示检查返回 false、同名传奇戒指冲突检查返回 false。
   - 策略侧（宿主）额外保证：候选未命中“神圣装备”排除（此处已在组件硬排除）、暗金职业过滤（按配置允许的职业集合与 `item.UsableClasses` 掩码交集判断，或限定为当前英雄可用且符合配置职业白名单）、按部位跳过列表、最小提升门槛（宿主用 `deskrawl-core::power` 的 `compare_affixes` 计算 `delta >= min_power_gain` 后再投递本原语，组件不重复做词条评分）。
2. `oldUid = 读当前槽装备 uid(slot)`（返回引用类型对象指针，不 unbox；空槽为 `0`）。
3. `oldItem = 装备字典写入方法(item, slot, uid)`：该方法为 `EquipmentManager` 实例 `(ItemData, EquipSlotId, String) -> ItemData`（内部先调部位匹配，false 返回 null 不改数据；成功则保存旧 `ItemData`，覆写两个字典条目并触发实例 `Action` 与全局静态 `Action` 事件，返回旧穿戴的 `ItemData`，无旧装备返回 null）。
   - 写入后立刻回读 `读当前槽装备 uid(slot)` 非空（可选再比较字符串内容等于目标 `uid`）以确认字典写入生效；若第 3 步返回 null 但穿戴前旧装备非空（异常），停止后续步骤并返回失败让宿主只读核对。
4. `Inventory` 清格方法：实例 `(Int32) -> Void`（`Inventory` 上唯一参数为单个 `Int32`、返回 `Void`、内部调用槽位清空方法并触发背包变更事件的方法）。内部不检查 `Locked`、不按数量减 1，直接把 `srcIndex` 格清空。**因第 1 步已确认 `Count == 1` 且源格是装备，清空该格等价于移除刚穿上的这一件**。
5. 若 `oldItem != 0` 且 `m_CachedPtr != 0`：调用 `Inventory` 实例 `(ItemData, Int32, String) -> Boolean` 入包方法，参数为 `(oldItem, 1, oldUid)`，把旧装备放回背包（刚清出的源格理论上立即可用，除非期间状态被并发改变）。
   - **若入包返回 false**：组件**不得重穿新装备或做其他补偿写入**，立即结束并在响应中标记特定结果（如 `returned_a` 为阶段码、`returned_b` 为旧装放回成功标志 0，同时 `Outcome` 标记为执行后未完全核验或带原因的失败码——规范统一用“已部分执行”专用结果码或在 `Outcome` 成功但返回阶段码由宿主强制回读裁决，**规范定案见 `m13-spec.md`**）。宿主收到后必须立即只读核对装备槽字典与背包格状态，给出明确人工检查提示，绝不盲目重发同一请求。

**宿主权威回读核验**：`EquipmentManager` 目标槽当前穿戴 `ItemUid`（读字典或调只读 `(EquipSlotId) -> String` getter——宿主纯内存只读直接读 `Dictionary<EquipSlotId, String>` 字典，不调用游戏函数）与请求的候选 `uid` 一致；源背包格当前 `ItemUid` 为空（原槽为空槽时）或等于旧装备 `oldUid`（用换装前宿主记录的 `oldUid` 对比）。两者匹配才记成功，否则触发一致性告警并暂停自动换装。

## 9. 失败回退（死亡恢复）与断线自动重连

### 9.1 死亡界面绑定与两个底层方法

- **`DeathUI` 字段与单例**：静态无参 `() -> DeathUI` getter；未混淆实例字段 `DeathPanel`（`UnityEngine.GameObject`）、`ReviveButton`（按钮类型，引用）、`BackToTownButton`（按钮类型，引用）。死亡界面显示判定宿主可只读 `DeathPanel` 的 GameObject `activeInHierarchy`（若原生组件不便调 Unity API，也可读玩家状态 `player == Dead` 与死亡面板激活字节——实现时在宿主用既有 `UnityEngine` 激活读取方式或字段读取，组件内可用 `get_activeInHierarchy`）。
- **按钮绑定核对**（`DeathUI` 初始化方法中按按钮字段注册监听器闭包，闭包内直接调用目标方法）：`ReviveButton` → `DeathUI` 的复活按钮回调方法；`BackToTownButton` → `DeathUI` 的回城按钮回调方法（不是用于刷新倒计时文本的另一个无参辅助方法）。
- **两个按钮回调共同点**：开头检查防重入布尔字段（两个相邻实例布尔字段中负责“按钮已点击”的那个；写入时同时清倒计时状态字节并置该防重入字节为 1），随后取 `GameManager` 单例尾跳到底层方法。因为按钮防重入标志在 `Hide()`/复活后会复位，**托管直接调底层 `GameManager` 方法时应自行检查玩家确实处于 `Dead` 状态，避免重复触发**。

| 底层方法（`GameManager` 实例方法，均**无参** `() -> Void`） | 行为（协程核对） | M13 用途 |
| --- | --- | --- |
| 复活重开本局方法（复活按钮底层调用） | 先看 `WaveManager` 当前地图 `MapType == Mythic` 且 `SaveSystem.CharacterMode == Online` 且静态入场资格检查 false（材料/配额不足）→ 自动改走死亡回城方法；否则启动复活协程：停止移动/施法、玩家回血与战斗状态复位、重置当前波次与局状态（本地/无计划分支重置波次状态；需要时重取服务器计划）、重置马车装载状态、隐藏 `DeathUI`、HUD 淡入 | 默认 `ReviveInPlace`（原地/本图复活重试） |
| 死亡回城方法（返回城镇按钮尾跳调用；metadata 签名为无参 `() -> Void`，反汇编调用点的寄存器残留值不代表有参数） | 结束当前波次/本局 → 回城切场景（其中会触发原生马车抛货到城镇地面）→ 清理场景对象与玩家状态 → 玩家满血复位 → 隐藏 `DeathUI` | `RetreatTown`（回城恢复） |

### 9.2 失败回退策略（组件原语 `RecoverDeath`）

- **参数**：`mode`（`0 = 原地复活`、`1 = 回城恢复`）。组件前置：存档不忙、`GameState == Playing`、只读核对玩家战斗状态枚举值为 `Dead`（玩家状态读取路径沿用 `game_state.rs` 已实现的 `player` 字段链，组件内通过 `actions.json` 结构描述定位玩家对象与状态枚举字段，或读 `DeathUI` 的 `DeathPanel` 字段 激活且内部布尔状态确认处于死亡态——规范定案以玩家战斗状态字段链为准）。非 `Dead` 返回无操作成功，不触发复活或回城。
- **宿主失败回退触发条件**：
  - 玩家战斗状态枚举常量名为 `Dead`，或单图战斗超时/波次进度停滞超过配置阈值（超时停滞可先尝试 `RetreatTown`，因为原地复活对卡死波次无效）；
  - 默认策略：第 1 次死亡用原地复活（`mode = 0`）；若复活后仍很快死亡、或累计死亡回退次数在单图窗口内达到配置上限（默认 `3` 次，可配置），切换为回城恢复（`mode = 1`）；回城稳定确认后**先执行一次地面拾取 `PickupGround`**（拾取死亡回城抛撒到地上的马车货物），再进入城镇整理/暂停决策。若配置“回城整理后停止”则整理后 `Stopped`；否则按策略决定重试本图（次数封顶）或暂停托管并给出中文原因。
- **防重发**：投递一次后进入“等待恢复生效”状态，只读确认 `player != Dead`（且复活路径确认回到战斗局状态，回城路径确认完成第 6 节回城稳定确认）后才允许下一次动作；单次超时未生效判失败并计入回退失败次数，绝不每个 tick 重复调用。

### 9.3 断线检测与自动重连（默认关闭）

- **不采用 `NetworkStatusWidget` 静态字段作为连接状态来源**（本轮复核更正）：
  - `NetworkStatusWidget` 的连接状态字段是实例字段（类型为嵌套枚举 `ConnectionStatus`，常量 `NoInternet`/`SteamDisconnected`/`CloudDisconnected`/`Connected`），类上不存在非 const 静态连接状态整数缓存字段（非 const 静态字段只有几个颜色结构体与常量）。其静态 `() -> ConnectionStatus` 方法虽然只做实时状态计算并直接以立即数返回枚举值，但内部会调用 `Application.internetReachability` 间接函数指针与 Steamworks 上下文初始化检查函数，链路重、非纯托管内存读，因此不作为重连门禁信号。`ConnectionStatus` 嵌套枚举本身保留在枚举常量表参考中即可。
- **在线会话就绪信号（纯只读，组件与宿主均可安全使用）**：
  - 对应主菜单会话就绪静态判定方法（`MainMenuUI` 上两个静态无参 `() -> Boolean` 方法之一）：逐指令核实其逻辑为“`CloudClient` 单例非空且其三个会话布尔字段任一非零”（前两个任一非零立即返回 `true`，否则返回第三个布尔的值）。方法内除 IL2CPP 类型初始化辅助调用外无任何字段写入、无本地化/提示调用，是纯只读函数。
  - 组件内直接调用该 `MainMenuUI` 静态无参方法（白名单条目 `cloud_session_ready`）判断在线会话就绪；宿主（`deskrawl-game` 外部只读）从该方法机器码中提取它读取的 3 个 `CloudClient` 布尔字段偏移（核对均为 `CloudClient` 的非静态 `System.Boolean` backing 字段），用外部只读内存读取 `CloudClient` 单例上这 3 个布尔值并取逻辑或得到 `GameStatus.cloud_session_ready`。
- **角色槽位存在性**：
  - `SaveSystem` 实例 `(CharacterMode) -> Int32` 方法：返回指定模式已占用槽位数（上限槽数见常量 `MaxSlotsPerMode`）。
  - `SaveSystem` 实例 `(CharacterMode, Int32) -> SaveSlotRecord` 方法：返回指定模式与槽位序号的槽位记录对象，不存在返回 `null`。组件用它校验目标槽位确实存在（非空且 `m_CachedPtr` 或托管对象有效）。
- **进入游戏原生方法（严格区分删除角色！）**：
  - **`GameManager` 实例 `(Boolean, CharacterMode, Int32) -> Void` 方法**：这是加载/创建角色进入游戏的底层方法。
    - 前置（反汇编逐条核对）：`GameManager` 实例“进入游戏协程进行中”布尔字段（由该方法开头检查并在方法/协程中置位的布尔字段，按偏移结构定位）为 false，且 `GameManager` 的 `GameState` 字段值等于 `GameState.MainMenu`（枚举常量名比对，不写死数值）。
    - 第一参 `newCharacter`：**必须传 `false`**。`true` 分支会取当前英雄选择界面选中的英雄数据走“创建新角色”流程；`false` 分支直接启动加载已有角色协程（携带 `mode` 与 `slotIndex`）。本地角色 UI 的 Play 按钮在槽位记录非空后直接调它；在线角色 UI 在检查云端登录态与网络状态并跑会话包装后也调它。
  - **严禁调用的陷阱方法**：`MainMenuUI` 上另一个签名同为 `(CharacterMode, Int32) -> Void` 的方法——经闭包反汇编核实其内部执行**删除角色槽位**（含删除服务器角色档案失败日志与删档后重载存档），绝不是选角进入游戏。生产代码定位 `GameManager` 的三参方法只按“所属类 `GameManager` + 签名 `(Boolean, CharacterMode, Int32) -> Void`”识别，绝不按主菜单 UI 同形签名找。

- **组件原语 `ReconnectSlot { mode: i32, slot_index: u32 }`**（协议层只传枚举整数值与槽位序号，组件内转 `CharacterMode` 校验）：
  1. 自查：`mode` 是 `CharacterMode` 合法枚举值（`Local` 或 `Online`）；`GameState == MainMenu`；`GameManager` 进游戏忙布尔为 false；存档不忙；`SaveSystem` 单例非空。
  2. `mode == Online` 时额外要求：调用白名单静态纯只读方法 `cloud_session_ready` 返回 true（即 `CloudClient` 三个会话就绪布尔任一非零）且云请求未决判定为 false；云请求未决判定同样在主菜单 `cloud_requests_pending` 条目中核对。`Local` 模式不要求在线会话就绪。
  3. 调 `SaveSystem` 实例 `(CharacterMode, Int32) -> SaveSlotRecord` 确认目标槽位记录非空，否则返回拒绝（原因码：目标角色槽位不存在）。
  4. 调 `GameManager` 实例 `(Boolean, CharacterMode, Int32) -> Void`（参数依次为指向 `false` 字节的指针、`&mode`、指向 `slot_index` 的 `i32` 值指针），立即返回发起结果。
- **宿主配置与状态机编排**（写进 `ManagedSettings`，全部 `serde(default)` 默认安全值）：
  - `auto_reconnect: bool`（默认 `false`）；`reconnect_mode: Option<String>`（显式配置 `"Local"` 或 `"Online"`，未配置时即使 `auto_reconnect` 为 true 也视为配置无效拒绝开启自动重连）；`reconnect_slot_index: Option<u32>`（**必须显式配置角色槽位序号**，无默认隐式选角；开启时校验非空且小于最大槽位数）。
  - 触发条件（同时满足）：`GameState == MainMenu`（被踢回主菜单/掉线回选角界面）或断线持续超时；当前/断线前角色模式与 `reconnect_mode` 一致（防止自动重连登进别的模式/别人的角色）；在线会话就绪判定为真（在线模式）；未超过最大尝试次数 `max_reconnect_attempts`（默认如 `5` 次）。
  - 退避与冷却：每次投递后进入等待，不连续投递；失败后按指数退避（如 `5s → 15s → 30s → 60s` 封顶，参数可配置）再试；超时回到游戏但只读核验 `GameState == Playing`、`CharacterMode` 等于配置模式后才算成功，重连成功后状态机回到 `Checking` 重新走存档检查、背包/计划一致性评估（不直接跳回执行动作）。超过最大尝试次数置 `Stopped`/`Paused` 并记录回执与中文原因。

### 7.7 普通地图结算与回城重进的选择（关键安全决策依据）

- 普通关卡通关会显示普通结算面板（类型 `CombatMapCompletionUI`，未混淆字段 `Panel`、`ReplayButton`、`ReturnToTownButton`、`NextStageButton`）。它**没有自类型静态单例字段，也没有静态单例 getter**，只有实例 `Panel` 引用，组件在进程内若要拿其实例还需额外的场景对象搜索或跨类引用链。其按钮回调核对结果为：重刷内部路径先调静态入场资格检查、关面板、`WaveManager` 波次重置无参方法，再调 `GameManager` 的 `(MapData) -> Void` 底层进图方法；返回城镇按钮回调内部调用的是 `TownPortalSystem` 的**立即回城（跳过读条）**无参方法；下一关内部路径在 入场资格检查与关面板后调用 `GameManager` 一个无参运行继续协程方法。
- **底层进图会重置马车装载状态，而普通回城时原生马车会把车上载货抛撒到城镇地面**（第 4 节）。因此如果在战斗结算后原地直接重开下一局，马车上的货会随进图重置丢失；而正常回城路径会把车上货物卸到城镇地面，再由回城后的地面拾取安全收回背包。
- **结论**：M13 普通地图的重刷、双图轮刷、推图换图与跨难度换图，**默认统一走“主动回城（含原生读条）→ 回城稳定确认 → 城镇地面拾取 + 马车剩余收取 + 整理 → 进入目标地图”闭环**，不直接调用底层 `(MapData) -> Void` 进图方法绕过回城、也不依赖 `CombatMapCompletionUI` 实例按钮。这样既避开定位非单例 UI 实例的复杂性，又保证马车货物零丢失、无结算面板残留。神话裂隙结算后重刷/下一层仍按第 7.6 节走原生 `MythicCompletionUI` 结算推进方法（神话重刷入口本身由游戏原生设计处理局状态）。

## 10. 回读核验信号汇总与宿主只读采集扩展建议

下表给出各原生动作“组件内返回值只代表已发起、不代表已落地”的核验对照。宿主一律以只读内存回读为准：

| 动作 | 原生返回信号 | 宿主权威只读核验条件 | 失败/超时处理 |
| --- | --- | --- | --- |
| 地面拾取 `PickupGround` | 无（方法为 `Void`），发起前门禁通过 | `ground_drops` 减少，或背包签名/金币/充能变化 | 无变化且地面非空判背包满/上限；退避或跳过本动作，不原地死循环 |
| 马车收取 `CarriageCollect` | 快照处理件数、清理后列表引用 | 修正后的 `carriage_items`（真实载货列表 `_size`）减少或背包签名增加 | 货量与背包均不变判背包满或门禁；停止本轮重试 |
| 单步开箱 `OpenNextChest` | `(Int32) -> Boolean` 原生返回 true 且已调用 | 返回的源槽 `ItemUid` 变化/格数减少或背包摘要增加 | false 则不重发（冷却/背包满），宿主等冷却间隔再试；连续 false 超阈值暂停开箱 |
| 主动回城 `ReturnTown` | `() -> Boolean` true（已发起） | `GameState == Playing && GameArea == Town`、读条 false、切图忙 false、云未决 false，连续两次（间隔 ≥500ms）一致 | 超时先取消读条一次再观察；仍失败暂停 |
| 普通入图 `EnterMap` | `(MapData) -> Boolean` true（已发起） | `GameState == Playing && GameArea == Combat`、`ActiveMap` 非空且资产名 == 请求 `map_id`、`ActiveMap == WaveManager` 当前地图引用、切图忙 false 且非读条；在线另看 `RunPlan` 装载或波次状态推进（本地不要求 `RunPlan`），连续两次一致 | 未入图不自动重投；先查地面掉落/材料/难度前置，超预算回城或暂停 |
| 神话层数入图 | `(MapData, Int32) -> Void`（已调用） | 普通入图条件 + `WaveManager` 目标层数字段 == 请求 `mythic_tier` | 未生效先查层数解锁/难度门槛/材料，拒绝重投风暴 |
| 切换难度 `SetDifficulty` | 无参事件触发完成 | 当前选中难度静态字段值 == 目标 `WorldDifficulty` 枚举值 | 超上限拒绝；未生效不重发，返回失败原因 |
| 神话结算推进 `MythicAdvance` | 方法无返回值，面板 `Hide()` 内部触发 | `completion_shown` 为 false、`GameState == Playing`、进入新一局且层数符合预期（重刷不变/下一层 +1） | 面板仍在且状态未变才允许冷却后有限重试 |
| 自动换装 `EquipItem` | 装备写入返回旧装 `ItemData` + 旧装放回布尔 | 目标装备槽 `Dictionary<EquipSlotId, String>` 中 `uid` == 候选 `uid`；源格为空或等于旧装备 `uid` | 源格或目标槽任一不一致立即暂停换装并提示人工核对，绝不自动重穿 |
| 死亡恢复 `RecoverDeath` | 无参 `Void` 已发起 | 复活：`player != Dead` 且回到本局战斗；回城：满足第 6 节回城稳定判据 | 超时计失败并计入回退上限，禁止每 tick 重发 |
| 断线重连 `ReconnectSlot` | `(Boolean, CharacterMode, Int32) -> Void` 已发起 | `GameState == Playing` 且 `CharacterMode` 字段 == 配置模式 | 指数退避 + 次数封顶，超限停止托管并留回执 |

建议 `deskrawl-game` 在 M13 为宿主只读核验补充以下只读采集项（全部只读内存，不调用游戏函数，枚举值按 `enum_constants` 常量名映射）：

1. 修正 `carriage_items`：只统计由 `HorseCarriage` 的 `() -> IReadOnlyList<LootDrop>` getter 返回的那个真实载货列表 `_size`。
2. 新增切场/门禁布尔字段（可放在 `GameStatus` 新增可选字段，解析失败记入 `issues` 而不中断既有字段）：`portal_casting`（传送读条）、`cloud_pending`（云请求未决：本地直接为 false，在线读 `CloudClient` 计数字段 > 0）、`scene_switch_busy`（切图/场景切换忙字节：组件门禁方法读取的状态对象布尔字段）、`enter_game_busy`（`GameManager` 进游戏协程布尔字段，供重连核验）。
3. 新增当前难度 `selected_difficulty`（难度静态持有类第 0 个静态字段，映射为 `WorldDifficulty` 常量名）与可用难度上限 `max_unlocked_difficulty`（第 1 个静态字段）。
4. 新增神话目标层数 `mythic_target_tier`（`WaveManager` 被 `(MapData, Int32) -> Void` 方法写入的 `Int32` 字段）。
5. 新增世界首领 `world_boss_used`/`world_boss_day`（本地 `SaveContainer.WorldBossEntries`）或 `world_boss_remaining`（按第 7.5 节权威剩余次数方法的同口径纯只读字段计算：本地读容器字段直接算；在线若周期日换算复杂，可由组件返回剩余次数并与宿主读到的 `used` 交叉核对）。
6. 新增在线会话就绪布尔 `cloud_session_ready`（读取 `CloudClient` 单例上由主菜单会话就绪静态方法读取的三个会话布尔字段任一非零）与当前角色槽位信息（重连核验用；如槽位序号在运行态不易直接读到，可结合重连前后角色等级/职业/存档槽标识核对并在规范写明）。

## 11. 已知限制与风险

- **结构识别与版本漂移**：所有动作定位依赖运行时 metadata 签名（类名、命名空间、基类、参数与返回类型、字段类型）与方法体结构特征，不写死混淆名和偏移；组件 `actions.json` 必须同时校验方法 `code_sha256_16`（或现有适配摘要）与结构签名，防止游戏小版本更新后同名/同签名方法行为漂移或 ICF 折叠误配。`null` 委托事件检查、`List._size` 越界、数组长度核对、Unity 对象 `m_CachedPtr` 存活核对缺一不可。
- **背包与材料上限**：拾取、马车收取与开箱在背包满/材料达上限时原生保留物品，但回城整理后若背包持续满会导致后续刷图收益无法入包；满仓溢出策略默认应暂停托管提示用户（见 `m13-spec.md`）。
- **冷却与频率**：开箱全局冷却、传送门读条、切图协程、入图服务器请求都要求动作间有足够的等待与稳定确认，严禁在单回调里连发或每 tick 投递；宿主协议投递沿用 `deadline_ms` 超时与序号去重机制。
- **在线模式额外约束**：在线写入受 `writes.allow_online` 控制（默认 `false`），托管自动执行另有 `auto_execute` 独立开关（默认 `false`）。在线神话入图/重刷在材料或次数不足时原生会自动回城或拒绝，宿主必须以只读回读状态为准，不能假设一定原地重打成功。本地角色无服务器 `RunPlan`，所有进图核验条件不得强依赖 `RunPlan`。
- **实机验证边界（D-016）**：本文预研结论均来自静态反汇编与只读观察，尚未在实机做新动作写入调用。实现完成后必须先在离线模拟与失败注入测试中覆盖全部拒绝/部分执行分支，再按 D-016 每次完整备份存档目录、从可逆单件起步逐项做单步实机验收并留回执。
