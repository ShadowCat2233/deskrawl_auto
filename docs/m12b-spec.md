# M12b 规范：累计掉落统计与刷图经验/效率推荐

对应 `docs/m11-m14-plan.md` 的 M12b、路线图 M12 与 `docs/m12b-spike.md` 的只读预研结论。约束继承 `docs/clean-room.md`、`docs/privacy.md` 与决策记录 D-003、D-004、D-009、D-010、D-015。

本文不含游戏文本字面量原文、混淆字段/方法名、字段偏移数值、地址或 token；只写未混淆类型名、未混淆字段名、枚举常量名与函数签名。键格式中的分隔标记在运行时由对应键格式化方法的字面量引用动态取得，不硬编码字符串原文。

## 1. 范围与边界

- **累计掉落统计**：以用户点击“开始统计”时的全容器快照为基线；按品质、装备/盲盒、符文、宝石、材料、消耗品及仆从装备分类统计：
  - 实例类物品（有非空唯一 ID）：按实例 ID 首见去重统计“累计获得”（会话内曾获得过，卖出/分解后不扣减）与“当前仍持有”，排除背包↔仓库↔穿戴之间的搬运与换装重复计数。
  - 可堆叠物品与读取不到实例 ID 的条目：按全容器总量差分统计“净留存增量” `max(0, 当前总量 - 基线总量)`，排除初始库存与容器间搬运；自动分解/出售导致的消耗会使净留存增量回落，界面同时展示通知类别计数提示。
- **刷图推荐**：列出全地图只读重算的解锁与入场材料状态、单局经验期望（计划物化经验优先，非计划按公式/遭遇池估算并标明口径）与实测通关耗时校准结果，支持按“单位时间效率”或“固定时长完整通关收益”两种模式、按经验或金币指标排序。
- **纯只读边界**：
  - 全程只使用 `GameConnection` 常驻只读句柄（`PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`）；绝不调用 `GameConnection` 的任何写入接口、绝不打开写句柄。
  - 绝不调用游戏函数（包括 `Object.GetName`、`Player` 属性汇总虚方法、`Inventory` 余额方法、`MapData` 倍率方法、`SaveSystem` 所有静态方法）；所有判定均通过只读字段与本地等价公式重算。
  - 不注入、不模拟输入、不修改存档/注册表/游戏内存、不发起任何网络请求（D-010）。
- **数据驻留与落盘**：
  - 统计会话（基线、已见实例 ID 集合、累计计数）**仅驻留助手进程内存**，不写文件、不进 SQLite 文档库、不备份；助手重启或断开连接后清空，需重新开始会话。
  - 通关耗时校准样本属于助手自身计算的运行数据，保存在 `<数据目录>\runtime\map_efficiency.json`（D-009、D-010）。文件中**只保存**：schema 版本、来源指纹（`game_build` 与 `metadata_sha256`）、按（地图资产键、难度枚举常量名、神话层数）组织的最近 N 个时长毫秒整数样本及最后更新时间戳。**不保存**物品定义名、物品本地化文本、角色名、日志正文或任何账号标识。
  - 可选游戏处置通知日志仅读取类别枚举整数值与总条数用于计数分布，**绝不读取条目的文本字符串字段**用于展示或统计解析。

## 2. `deskrawl-game` 只读采集（`src/farm.rs`）

新增 `GameConnection::farm_sample(&mut self) -> Result<FarmSample, GameError>`：先执行 `self.refresh()?`（保证底层引用有效并在进程退出时返回 `ProcessExited` 供 app 层转换为 `GameLost`），再执行一轮采集。单轮子项读取失败记入 `issues`（中文、不含内存地址），不使整个接口失败；指针/长度越界、解密哈希不匹配、`ProcessExited` 分开处理（前两者记入 `issues` 并将受影响子项标为不可用，`ProcessExited` 直接向上返回错误）。

### 2.1 类型与字段离线识别（`FarmTypes::identify(&GameModel)`）

在 `locate` 阶段与现有辅助类型并行执行；识别失败整体记为不可用并在 `FarmSample.issues` 给出中文诊断原因，不影响游戏连接与其他功能。字段匹配均为“实例/静态、非 const、按未混淆字段名或类型全名匹配且唯一”；运行时经 `class_static_fields` 槽（静态字段）或对象字段地址（实例字段）按沿父类链查得的 `RuntimeField.offset`（并与 metadata 偏移核对）读取。

| 目标 | 类型定位 | 关键字段定位规则 |
| --- | --- | --- |
| `GameManager` | 无命名空间类型名唯一 | 单例（自身类型静态字段）；`Config`（`GameConfig` 类型实例字段，唯一）；`ActiveMap`（`MapData` 类型实例字段，唯一）；`WaveManager`（`WaveManager` 类型实例字段，唯一） |
| `GameAreaManager` | 无命名空间类型名唯一 | 单例；区域枚举实例字段（枚举含 `Combat`/`Town`/`Fishing` 常量，唯一）；全地图数组（`MapData[]` 类型实例字段，唯一） |
| `SaveSystem` | 无命名空间类型名唯一 | 单例；角色模式枚举实例字段（含 `Local`/`Online`，唯一）；物品字典（`Dictionary<System.String, ItemData>` 实例字段，唯一）；完成键静态 `HashSet<System.String>`（见 2.1.1） |
| `Inventory` | 无命名空间类型名唯一 | 单例；背包格子数组（`InventorySlot[]` 实例字段，唯一）；数量字典（`Dictionary<ItemData, System.Int32>` 实例字段，唯一） |
| `Storage` | 无命名空间类型名唯一 | 单例；仓库格子数组（`InventorySlot[]` 实例字段，唯一） |
| `EquipmentManager` | 无命名空间类型名唯一 | 单例；穿戴定义字典（`Dictionary<EquipSlotId, ItemData>` 实例字段，唯一）；穿戴实例 ID 字典（`Dictionary<EquipSlotId, System.String>` 实例字段，唯一）；`EquipSlotId` 枚举中常量名 `Minion` 的数值（若存在，用于标记仆从装备槽） |
| `PlayerData` | 无命名空间类型名唯一 | 单例；`Level`（`ObscuredInt` 未混淆字段名）；`CurrentXP`（`ObscuredLong` 未混淆字段名） |
| `GameConfig` | 由 `GameManager.Config` 的 `type_name` 定位 | `MobsToLevelAtLevel1`、`MobsToLevelAtLevel5`、`MobsToLevelAtLevel15`、`MobsToLevelAtLevel50`、`MobsToLevelAtMaxLevel`（Int32）、`MaxPlayerLevel`（Int32）、`XpPerBaseHealth`（Single）、`XpPerLevelScale`（Single）、`XpZeroUnderLevel`（Int32）、`DifficultyTiers`（`DifficultyTierConfig[]`）、`MinMythicDifficulty`（枚举 `WorldDifficulty`）、`IsDemo`（Boolean） |
| `DifficultyTierConfig` | 由 `GameConfig.DifficultyTiers` 元素类型定位 | `Difficulty`（`WorldDifficulty` 枚举）、`ExpMultiplier`（Single）、`GoldBonusPerMapLevel`（Single）、`LootBonusPerMapLevel`（Single） |
| `MapData` | 无命名空间类型名唯一 | `Prerequisite`（`MapData`）、`MapType`（`CombatMapType` 枚举，按含 `Normal`/`Mythic` 常量识别）、`EnemyMinLevel`（Int32）、`EnemyMaxLevel`（Int32）、`IsLockedInDemo`（Boolean）、`IsUnavailable`（Boolean）、`EntryRequirements`（`MapEntryRequirement[]`）、`MaxEncounters`（Int32）、`MythicExpBonusPerTier`（Single）、`MythicGoldBonusPerTier`（Single）；可选 `NormalEncounterPool`（`EncounterData[]`） |
| `MapEntryRequirement` / `MaterialRequirement` | 由 `MapData.EntryRequirements` 元素类型定位子类，沿父类链找基类 `MaterialRequirement` | 子类 `Difficulties`（`WorldDifficultyMask` 枚举，Int32 底层；偏移按名称经运行时字段表取，不假定紧邻 `Amount`）；基类 `Item`（`ItemData`）、`Amount`（Int32） |
| `InventorySlot` | 由 `Inventory` 格子数组元素类型定位 | `Item`（`ItemData`）、`Count`（Int32）、`ItemUid`（`System.String`） |
| `ItemData` | 无命名空间类型名唯一（允许运行时派生类沿父链匹配锚点） | `Type`（`ItemType` 枚举，按含 `Material`/`Equipment`/`RandomEquipment` 常量识别）；`EquipSlot`（若唯一存在则读取用于标记仆从部位） |
| `EnemySpawnEntry` / `EncounterData`（可选非致命） | 由 `MapData.NormalEncounterPool` 的 `EncounterData` → `Enemies` 字段元素类型定位 | `EncounterData.Enemies`（`EnemySpawnEntry[]`）、`EncounterData.Weight`（Single）；`EnemySpawnEntry.Count`（Int32）、`EnemySpawnEntry.PlannedXP`（Int64） |
| 当前局计划摘要（可选非致命） | `RunPlan`、`RunWave`、`PlanEnemy`、`WaveLoot` 无命名空间类型名唯一 | `GameManager` 的 `RunPlan` 类型实例引用（`WaveManager` 的 `RunPlan` 引用不用于独立门禁，避免只读时序误判）；`RunPlan.mapId/difficulty/mythicTier/waves`；`RunWave.enemies/loot`；`PlanEnemy.count/xp`（Int64）；`WaveLoot.gold/potionCharges` |
| 当前难度静态类 | Assembly-CSharp 中非泛型非枚举普通类，静态区同时满足：`WorldDifficulty` 非 const 静态字段恰有 2 个且 metadata 静态偏移相邻对齐（差值恰等于枚举底层标量宽度），`System.Nullable<WorldDifficulty>` 非 const 静态字段恰有 1 个且紧邻在二者之后 | 静态区中 metadata 静态偏移最小的那个 `WorldDifficulty` 字段（该最小偏移字段即当前选中难度，另一个 `WorldDifficulty` 为后备字段不读） |
| 原生名称指针 | `UnityEngine.Object`（命名空间 `UnityEngine`、类名 `Object`） | `m_CachedPtr`（未混淆字段名，沿父链核对运行时偏移）；单例读取后直接缓存该偏移，不在每轮爬链 |

**可选通知日志类别统计（非致命）**：

1. 枚举类型识别：全 Assembly-CSharp 唯一含 `ItemAcquired` 与 `ItemDisposed` 常量的枚举类型 `NotificationCategory`。
2. 日志条目类型识别：非泛型普通引用类，实例字段按偏移升序恰有 4 个，类型全名依次为 `System.String`、`UnityEngine.Color`、`NotificationCategory` 的全名、`System.DateTime`。取第 3 个字段（类别枚举）的 metadata 偏移。
3. 日志持有类与字段识别：全 Assembly-CSharp 唯一声明了 `List<上述条目类型>` 静态字段的类型。静态读取该 `List` 引用，核对 `_size` 与 `_items`（0 ≤ `_size` ≤ `_items.Length` 且 `_size <= 1000`），逐个非空元素核对运行时类（允许与条目类完全相同，否则跳过并记 `issues`），**只读第 3 个字段的 4 字节枚举值**，按 `NotificationCategory` 常量名聚合计数，仅向 app 输出 `ItemAcquired`、`ItemDisposed`、`ItemLost` 三个类别的条数与列表当前总条数（标记为“游戏通知缓冲区内计数，非累计精确掉落”）。

### 2.1.1 完成键集合与键分隔标记的机器码静态识别

在 `identify` 阶段对磁盘 `GameModel` 与 `model.pe()` 离线分析（不在目标进程内存中执行，也不依赖运行时静态区初始化完成）：

1. 方法 VA 获取：`crate::code::method_addresses(model, image_name)` 取得全局方法索引 → VA 映射。
2. 指令窗口扫描：从方法 VA 开始用 `iced_x86` 解码固定上限窗口（例如 `0x2000` 字节或 4000 条指令，以先到者为准）。**不得以“下一个 `.pdata` 展开项起点”截断**（实测 `.pdata` 存在方法内部片段入口，会把函数从中间切断）；仅当遇到连续 ≥4 条 `int3` 填充（或到达窗口上限）时终止。
3. 难度键格式化方法 `K`：`SaveSystem` 静态方法中唯一满足 `static string (string, WorldDifficulty)` 签名的方法。收集其窗口内所有 `rip` 相对内存引用的磁盘槽值，按 IL2CPP 未初始化引用编码（最低位为 1、高 32 位为 0、29–31 位用途码为字符串字面量，索引 = `(value & 0x1FFF_FFFF) >> 1`）经 `model.metadata().string_literal(index)` 解码字符串字面量：
   - 从中筛出**不包含 `{` 或 `}`**、长度在 `1..=32` 且全为可打印 ASCII 的字面量，去重后必须**恰好 1 个**——即难度分隔标记 `diff_sep`（实测复合格式串形如 `{0}{1}{2}` 被 `{` 过滤排除，剩余唯一分隔串）。
4. 精确完成查询方法集 `E`：`SaveSystem` 静态方法中签名满足 `static bool (string, WorldDifficulty)` 且解码窗口内近分支 `Call`/`Jmp` 目标包含 `VA(K)` 的全部方法（实测存在读取不同集合的两个同签名方法，因此**不能**把 `E` 的并集直接当完成集合）。
5. 任意难度完成查询方法 `A`：`SaveSystem` 静态方法中签名满足 `static bool (string)` 且窗口内字符串字面量集合**包含 `diff_sep` 原串**的方法。要求满足条件的 `A` **恰好 1 个**。
6. 静态 `HashSet<string>` 引用数据流追踪：在方法指令窗口内做线性寄存器状态标记（只对 `SaveSystem` 的静态区访问建模）：
   - 识别 `mov regA, [rip + disp]`（后续跟 `cmp`/`call` 类初始化检查后）出现 `mov regA, [regA + class_static_fields_off]` 的指令序列（`class_static_fields_off` 取 `RuntimeOffsets::derive(pe)` 的真实静态字段区偏移，不硬编码字节值），把 `regA` 标记为“静态字段块指针”；
   - 后续 `mov regDst, [regBase + disp]`（64 位内存读，`regBase` 被标记为静态字段块指针）若 `disp` 命中 `SaveSystem` 静态 `HashSet<System.String>` 字段的 metadata 偏移集合 `S`，则把该 `disp` 记入该方法引用的哈希集合偏移集合 `H(m)`；被覆盖写的寄存器同步清除标记。
7. 完成键集合静态字段偏移 `completed_off`：对唯一 `A` 要求 `H(A)` 与 `S` 的交集**恰好 1 个**偏移 `completed_off`；再要求 `E` 中**至少存在 1 个方法**满足 `H(m)` 包含 `completed_off`（精确难度完成查询与任意难度完成查询共读同一完成集合，而普通已访问集合的同签名方法读的是另一偏移，由此排除已访问集合）。同时 `completed_off` 必须是 `S` 的元素；`H(A)` 为空或不唯一、交叉核对失败时整个识别判失败并给出中文原因。
8. 神话层分隔标记 `mythic_sep`（非致命，失败仅表示神话层数上限不可重算）：在 `SaveSystem` 静态方法中找唯一签名 `static string (MapData, System.Int32)` 的方法，收集其字符串字面量；找到形如 `{0}<中间段>{1}`（以 `{0}` 开头、以 `{1}` 结尾、`<中间段>` 长度 `1..=32` 且全为不含 `{`/`}` 的可打印 ASCII）的字面量，提取 `<中间段>` 作为 `mythic_sep`；恰好提取到 1 个不同 `<中间段>` 时有效，否则 `mythic_sep = None`。

**键语义（本地纯函数重算）**：

- `format_key(base, difficulty_name)`：`difficulty_name == normal_name`（`WorldDifficulty.Normal` 的常量名）时返回 `base`，否则返回 `base + diff_sep + difficulty_name`。
- `exact_completed(base, diff_name)`：`completed_set.contains(format_key(base, diff_name))`。
- `any_diff_completed(base)`：`completed_set.contains(base)`，或存在以 `base + diff_sep` 为前缀的键（ordinal、大小写敏感）。

### 2.2 运行时只读细节与限幅

- **类核对与缓存**：按 `(字段名, metadata 偏移)` 沿运行时 `parent` 链最多 32 层核对存在且偏移相等（`ItemData` 允许运行时类为派生类沿链找到锚定类 `ClassExpect`；`InventorySlot`/`MapData`/`MapEntryRequirement`/`RunPlan` 等目标对象首层类名/命名空间/token 核对锚点）。首次完整验证通过后按对象头类地址缓存于 `FarmCaches.verified_classes`；后续每轮仍核对对象非空且类指针在缓存内（不在缓存内的类地址先完整核对再入缓存）。
- **集合与字典限幅**：
  - 托管字符串（UTF-16）经 `RuntimeTypes::string` 读取，上限 512 码元；拒绝非法代理项。
  - 引用类型数组长度上限 `100_000`；数组指针为 0 视为空数组，非 0 时读长度并限幅后再按 8 字节读取元素指针。
  - `HashSet<string>` 遍历：支持 `_slots`（旧布局，按 `_lastIndex` 为有效范围、槽 `hashCode >= 0` 且 `value != 0` 过滤）与 `_entries`（新布局，按 `_count` 过滤且 `next/Next >= -1`）；条目内字段偏移从数组 `element_class` 的运行时字段表读取并减去对象头差 `entry.instance_size - array_class.element_size`；数组长度上限 `100_000` 且单次字节读取上限 32 MiB。
  - `Dictionary<ItemData, Int32>`（材料/数量字典）：用 `RuntimeTypes::dictionary_layout` 取 `entries`/`count`/`stride`/`key`/`value` 偏移，另从运行时条目类取 `next`/`Next` 偏移减头差定位 `next`；只读取 `count * stride` 字节（`count <= len` 且 `count <= 100_000`），过滤 `next >= -1` 且键指针非 0，值为 `Int32` 4 字节小端。
  - `Dictionary<EquipSlotId, ItemData>` 与 `Dictionary<EquipSlotId, String>`（穿戴字典）：键为枚举值类型（4 字节 `Int32`），分别读取 `key` 处 4 字节槽位枚举值、`value` 处 8 字节值（前者为物品对象指针，后者为字符串对象指针）；过滤 `next >= -1`。两个字典按槽位枚举值配对得到 `(equip_slot_id, item_ptr, uid)`；配对不一致（一边有一边无或指针为空）只影响该槽的 `uid` 配对（无 `uid` 则按数量差分），并在 `issues` 记提示。
- **数值与加密整数解码**：
  - `PlayerData.Level`：读 16 字节，`hash = u32@0`、`hidden = u32@4`、`key = u32@8`，`obscured::decode_int(hash, hidden, key)` 哈希校验；失败不静默返回 0，记 `issues` 并将本轮等级/经验标为 `None`（触发下一轮重读）。
  - `PlayerData.CurrentXP`：读 32 字节，`hash = u32@0`、`hidden = u64@8`、`key = u64@16`，`obscured::decode_long` 解码。
  - 所有 `Boolean` 字段读取 1 字节，`0` 为 false、`1` 为 true，其他值视为撕裂/异常并记 `issues`（该布尔按缺失处理或触发重读，不当作真）。
- **原生地图资产键（SSO）与自洽定位**：与 M12a 相同——对 `m_CachedPtr` 非空的 `MapData` 指针，在原生指针偏移 `0x20..=0x80`（步长 8）扫描 32 字节 SSO 缓冲（最后 1 字节为 `31 - 长度`，长度 `1..=30`、正文末尾字节为 NUL、全部字符为字母数字或 `_ - . 空格`）。候选按 `(prereq_hit, valid, distinct)` 字典序最大且无并列选出，并要求非空前置地图名解析数等于命中集合数（自洽失败则不缓存、不猜名字，相关地图资产键为 `None` 并在 `issues` 说明）。成功后缓存偏移；缓存偏移读取全部失效时清缓存重新定位。
- **物品资源名映射**：`SaveSystem` 的 `Dictionary<string, ItemData>` 经 `RuntimeTypes::dictionary_entries`（上限 50,000）读取键字符串与值对象指针，构造 `item_ptr -> asset` 映射与 `asset -> (item_type, base_rarity)` 映射（`ItemData` 定义对象类沿父链核对 `ItemData` 锚点）。材料字典的键 `ItemData*` 通过 `item_ptr -> asset` 反查资源名；查不到资源名的键记 `issues` 并跳过（不猜测物品）。
- **背包与全容器精确余额口径**（供刷图入场材料判定）：
  - 材料字典所有 `next >= -1` 条目中，`ItemData.Type == ItemType.Material` 的条目余额取字典 `Int32` 值（负值钳到 0），按 `item_ptr` 记 `mat_balance`；非材料字典条目不计入余额但计入诊断计数（可在 `issues` 或统计详情里展示“非材料字典条目数”）。
  - 背包 `InventorySlot[]` 与仓库 `InventorySlot[]` 逐格读取：非空 `slot`（`slot != 0`）且 `Item != 0`、`Count > 0` 的项：
    - 对 `ItemData.Type != Material` 的非材料物品，按 `item_ptr` 累加 `slot_count_sum`（背包与仓库格子数组合计，**不重复累加穿戴槽与非材料字典键**）；
    - 材料物品若出现在格子中，格子 `Count` 仅在全容器净留存口径中参与合并（见第 3 节，入场余额 `exact_balance` 严格按游戏规则：材料只取 `mat_balance`，非材料只取 `slot_count_sum`）。
  - `exact_balance(item_ptr)`：`Type == Material` → `mat_balance.get(item_ptr).copied().unwrap_or(0)`；其余 → `slot_count_sum.get(item_ptr).copied().unwrap_or(0)`。

### 2.3 地图元数据与解锁/可用性重算

对 `GameAreaManager` 的全地图 `MapData[]` 中每个非空地图元素：

- 读取 `map_key`（原生资产键，完整资产名不去尾数字）、`prereq_ptr`（`Prerequisite`）及 `prereq_key`（`prereq_ptr == 0` 时为 `None`；非空但原生对象已销毁或名字不可读时 `prereq_key_unknown = true`）。
- `prereq_exact`（保守门槛，采用 `TownPortalSystem` 进图检查口径）：`prereq_ptr == 0 || prereq_key.map(|k| exact_completed(k, current_diff_name)) == Some(true)`。
- `prereq_any`（界面参考）：`prereq_ptr == 0` 时 `true`，否则 `prereq_key.map(|k| any_diff_completed(k))`（名称不可读时 `false`）。
- `is_unavailable`：`MapData.IsUnavailable` 布尔值。
- `is_locked_in_demo`：`GameConfig.IsDemo == true && MapData.IsLockedInDemo == true`。
- `mythic_min_diff_ok`：`MapType != Mythic` 时恒 `true`；`MapType == Mythic` 时要求当前选中难度枚举整数值 `>= GameConfig.MinMythicDifficulty` 枚举值。
- `mythic_max_unlocked_tier`：仅 `MapType == Mythic` 且 `mythic_min_diff_ok` 时计算：`mythic_sep` 可用时从 `tier = 1..=100` 找最大满足 `tier == 1 || completed_set.contains(format!("{map_key}{mythic_sep}{}", tier - 1))` 的连续层数上限（若 `tier=1` 后 `tier=2` 未完成则上限为 1；不要求连续防跳关时可返回最大存在层，这里取从 1 起连续通过的最大层，更贴合逐层解锁语义）；`mythic_min_diff_ok == false` 时为 `0`；`mythic_sep` 不可用或非神话图为 `None`。推荐与展示的默认神话层取 `default_mythic_tier = mythic_max_unlocked_tier.unwrap_or(0).max(1)`（仅当 `mythic_min_diff_ok` 时）。
- 入场材料（按当前难度过滤）：
  - 当前难度值 `diff_value`：若在 `0..32` 内，掩码位为 `1_i32 << diff_value`（并核对 `WorldDifficultyMask` 枚举若存在同名常量时其值与 `1 << diff_value` 一致，不一致时在 `issues` 记录并仍以游戏 `(mask & (1 << diff)) != 0` 规则计算）；若超出 `0..32` 则所有要求项均视为不匹配并记 `issues`。
  - 遍历 `EntryRequirements` 引用数组（跳过空指针元素并记 `issues` 计数）：对每个非空元素沿父链核对 `MapEntryRequirement` 并读 `Difficulties`（Int32）；`(Difficulties & bit_mask) != 0` 才保留。
  - 保留项中：`req.Item` 指针为 0 或 `m_CachedPtr == 0`（原生已销毁）→ 记 `skipped_null_item` 计数并跳过（视为不消耗材料，与游戏检查一致）；否则输出 `EntryRequirementView { item_asset: Option<String>, item_name: 由 app 富化, required: amount.max(0), owned: exact_balance(item), sufficient: owned >= required }`。
  - `material_ok`：所有未跳过保留项均 `sufficient == true`（无保留项时 `true`）。
- 时间窗可用性（`WorldBoss` 的 `StartTime`/`EndTime` 字符串窗口、`Heroic` 静态活动状态）与 `WorldBoss` 每日剩余次数首版**不做外部完整重算**（在线云端容器未核对，见预研第 8 节）：对 `MapType` 为 `WorldBoss` 或 `Heroic` 的地图输出 `time_gate_unknown: true`，在界面标注“限时开放窗口/首领次数以游戏内为准”；`eligible` 计算不把 `time_gate_unknown` 当成不可用，但返回该标志供界面提示。
- `eligible`（推荐候选资格）：`prereq_exact && !is_unavailable && !is_locked_in_demo && material_ok && mythic_min_diff_ok && map_key.is_some()`。同时返回所有地图（含 `eligible == false`）及各项子布尔值，由前端展示“不可推荐原因”。
- 地图类型常量名：`MapType` 整数经 `CombatMapType` 常量表映射为字符串（如 `Normal`、`Mythic`、`Training`、`Treasure`、`WorldBoss`、`Heroic`），未知值输出 `None` 并在 `issues` 记录。仅战斗类地图（`MapType` 属于 `Normal`/`Mythic`/`Training`/`Treasure`/`WorldBoss`/`Heroic` 且非城镇类）参与刷图推荐；若全部 `MapType` 都在 `CombatMapType` 中，则全部纳入。

### 2.4 等级、难度与单局经验口径

- `GameConfig` 的 9 个经验参数封装为 `XpConfig`（`mobs_l1/l5/l15/l50/max`、`max_player_level`、`xp_per_base_health: f32`、`xp_per_level_scale: f32`、`xp_zero_under_level`）。
- `current_difficulty`：从当前难度静态类静态字段区读最小 metadata 偏移的 `WorldDifficulty`（4 字节 `Int32`），经 `WorldDifficulty` 枚举常量映射出 `difficulty_name`；并在 `GameConfig.DifficultyTiers` 中找第一个 `Difficulty == current_difficulty` 的档位（跳过空指针），读取 `ExpMultiplier`（找不到档位时回退 `1.0` 并记 `issues`）、`GoldBonusPerMapLevel` 与 `LootBonusPerMapLevel`（找不到时回退 `0.0`）。地图经验倍率本地公式（不调用 `MapData` 方法）：
  ```text
  base_mult = tier.ExpMultiplier（缺失时 1.0f）
  mythic_bonus = if MapType == Mythic { (mythic_tier.clamp(0, 100) as f32) * map.MythicExpBonusPerTier } else { 0.0f }
  exp_multiplier = base_mult + mythic_bonus   // f32 加法
  ```
- 当前局 `RunPlan` 计划物化收益（仅当 `GameManager` 的 `RunPlan` 引用非空、且其 `mapId` 字符串等于当前 `ActiveMap` 原生资产键时）：
  - `active_run_xp`：遍历非空波次 → 非空 `enemies` 元素 → `Σ max(0, PlanEnemy.count) as i64 * max(0, PlanEnemy.xp)`（钳制溢出用 `saturating_mul`/`saturating_add`），**直接采用物化 `xp`，不乘 `XPGain`、不乘地图经验倍率、不做等级差衰减**；若存在波次补充非计划遭遇，经验以实测入账为准并在 `xp_basis` 中注明只含计划怪。
  - `active_run_gold`：`Σ WaveLoot.gold`（`loot` 非空时累加，`potionCharges` 同理求和）。
  - 非战斗区或计划引用为 `null` 时 `active_run_xp = None`。
- 非计划单局经验估算（无匹配 `RunPlan` 时的估算口径，`xp_basis` 明确标注为估算）：
  - 敌人等级取 `(EnemyMinLevel + EnemyMaxLevel) / 2` 中值（非有限或负数钳到 1）。
  - 若 `NormalEncounterPool` 与 `EnemySpawnEntry` 可选字段均可用且池中至少一个非空元素：
    - 计算加权平均单次遭遇的模板物化经验 `pool_xp = Σ_w [ (W_w / ΣW) * Σ_e (Count_e * PlannedXP_e) ]`（权重全 ≤0 时退化为简单平均）。若 `pool_xp > 0` 且存在物化经验：单局基础估算值 = `pool_xp * estimated_encounters`（`estimated_encounters` 取 `MaxEncounters`，`MaxEncounters <= 0` 时回退 `1`）与首领遭遇（若 `BossEncounter` 非空则加其 `Σ Count*PlannedXP` 一次）——**物化模板经验不乘经验倍率**，并标注 `xp_basis = "encounter_template"`（估算，基于遭遇池模板数量）。
    - 若池中 `PlannedXP` 均为 0（未物化模板）：用每遭遇平均怪数 `pool_mobs = 加权平均 Σ Count`（为 0 时回退 `1.0`）× `MaxEncounters.max(1)` 得估计击杀数 `kills`，每怪经验按非计划公式（以 `BaseMaxHealth` 缺失时的参考基准 `100.0f` 即 `cit(config, level)` 单怪基准经验代入，`levelFactor = Clamp((Z + enemyLevel - playerLevel) / Z, 0, 1)`（`Z <= 0` 时 `levelFactor = 1.0f`），乘 `map_exp_multiplier` 与 `(1.0f + xp_gain)` 参数）计算，得 `xp_basis = "level_formula"`（估算，未含首领额外差异，角色经验加成按参数 `xp_gain` 计入，默认 0 表示“未计入角色经验加成汇总”）。
  - 若可选池数据不可用：按 `level_formula` 且 `kills = MaxEncounters.max(1)` 作保守估算并在 `issues` 说明。

`GameStatus` 状态复用：采集内同时调用 `self.aux.state.read(&self.process, &self.runtime)`（只读）取 `game_state`、`area`、`map_loaded`、`run_active`、`completion_shown` 与 `issues` 中相关项，供通关耗时边界状态机使用。

### 2.5 输出结构 `FarmSample`（`Serialize`，供 app 消费）

- `layout_ok: bool` 与 `issues: Vec<String>`（识别失败时 `layout_ok = false`，其余字段空/默认，`issues[0]` 为中文原因，不含地址）。
- `area: Option<String>`、`game_state: Option<String>`、`character_mode: Option<String>`、`map_loaded: Option<bool>`、`gm_run_active: Option<bool>`、`completion_shown: Option<bool>`。
- `map_key: Option<String>`（`ActiveMap` 原生资产键，读不到为 `None`）。
- `level: Option<i32>`、`current_xp: Option<i64>`、`max_level: i32`、`xp_to_next: Option<i64>`（由 core 公式或 game 调用同一 core 纯函数计算；**统一由 core 纯函数 `xp_to_next` 计算，game 只传 `XpConfig` 原值与等级经验**，避免两处公式漂移）。
- `xp_config: Option<XpConfig>`（game 定义或复用 core 的纯数据 `XpConfig` 结构并 `Serialize`，字段公开）。
- `difficulty_value: i32`、`difficulty_name: Option<String>`、`base_exp_multiplier: f32`、`gold_bonus_per_map_level: f32`、`loot_bonus_per_map_level: f32`、`min_mythic_difficulty: i32`、`min_mythic_difficulty_name: Option<String>`、`is_demo: bool`。
- `active_run: Option<ActiveRunSummary>`（`{ map_key, planned_xp: i64, planned_gold: i64, potion_charges: i64 }`）。
- `observed_items: Vec<FarmObservedItem>`：扁平只读观测列表（实例物品一件一条 `qty = 1` 带 `uid`；材料字典每个非零条目一条 `qty = count`；背包/仓库非材料格子按 `asset` 汇总成一条无 `uid` 记录）：
  - 字段：`asset: String`、`item_type: i32`、`equip_slot: i32`、`rarity: i32`、`qty: i64`（正数）、`uid: Option<String>`（非空字符串，长度 ≤ 256，且仅当该物品不是来自材料字典或合并格子堆叠时携带）、`is_minion: bool`（`EquipmentManager` 对应槽等于 `Minion` 常量值，或 `ItemData.EquipSlot` 对应枚举常量名等于 `Minion`）。
  - 材料只从材料字典进 `observed_items`（带 `item_type = Material`），不重复计入背包材料格子（若实机材料同时有非零格子数，可在 `issues` 记录“材料同时存在于格子”提示，仍以字典精确余额为准）；非材料只从背包/仓库格子合计（非材料字典键忽略）+ 穿戴字典物品（每件一条，带 `uid`）进入 `observed_items`。
  - 全容器精确余额（入场材料用）由 game 层在内部用 `exact_balance` 算好后随 `maps[].requirements` 返回，不再依赖 `observed_items` 反推。
- `log_counts: Option<FarmLogCounts>`（`{ total_size: i64, item_acquired: i64, item_disposed: i64, item_lost: i64 }`）。
- `maps: Vec<FarmMapSample>`：见 2.3 各字段及每图的 `enemy_min_level`、`enemy_max_level`、`max_encounters`、`exp_multiplier_at_default_tier: f32`、`xp_basis: String`（`"encounter_template"` 或 `"level_formula"`；当前图若有匹配 `active_run` 时该图经验由 app 优先覆盖为 `active_run.planned_xp` 并标 `"planned"`）、`xp_estimate_without_bonus: i64`（按 `xp_gain = 0` 算出的非计划单局经验估计值；对 `"level_formula"` 该值已乘 `map_exp_multiplier` 但未乘 `(1 + xp_gain)`，app 按请求参数 `xp_gain` 做 `round_ties_even(max(1, base * (1+xp_gain)))` 调整）、`pool_mobs_per_run: f64`（诊断用，可不暴露给前端）。

## 3. `deskrawl-core` 纯函数（`src/farm_stats.rs`）

### 3.1 经验公式（严格复刻精度顺序）

```rust
pub struct XpConfig { pub mobs_l1: i32, pub mobs_l5: i32, pub mobs_l15: i32, pub mobs_l50: i32, pub mobs_max: i32, pub max_player_level: i32, pub xp_per_base_health: f32, pub xp_per_level_scale: f32, pub xp_zero_under_level: i32 }
pub fn base_xp(config: &XpConfig, level: i32) -> i64;
pub fn mobs_factor(config: &XpConfig, level: i32) -> f64;
pub fn xp_to_next(config: &XpConfig, level: i32) -> i64;
pub fn non_plan_mob_xp(config: &XpConfig, hp: i64, enemy_level: i32, player_level: i32, xp_gain: f64, map_mult: f32) -> i64;
```

- `base_xp`：`scale_f32 = (level - 1) as f32 * xp_per_level_scale`；`base_f32 = xp_per_base_health * 100.0f32`；`value = f64::from(base_f32) * (1.0 + f64::from(scale_f32))`；结果 `value.round_ties_even().max(1.0)`（非有限或 ≥ `i64::MAX` 作饱和处理）。
- `mobs_factor`：`level` 钳到 `[1, max(2, max_player_level)]`；四段指数插值 `a * (b / a).powf(t.clamp(0.0, 1.0))`：`[1,5]` 用 `(level-1) as f64 * 0.25`，`(5,15]` 用 `(level-5) / 10.0`，`(15,50]` 用 `(level-15) / 35.0`，`(50, hi]` 用 `(level-50) / f64::from(hi - 50)`。
- `xp_to_next`：`level >= max_player_level` 返回 `0`；否则 `(base_xp(level) as f64 * mobs_factor(level)).round_ties_even().max(1.0)`（防非有限溢出饱和）。
- `non_plan_mob_xp`：按预研 2.3 的 float/double 混合顺序实现（`hp` 为 `i64` 正数，`levelFactor` 用 f32 除法与 `clamp(0.0, 1.0)`，`xpMult` 用 `(xp_gain as f32)`，`map_mult` 为 f32，前四步乘法全在 `f32` 域完成后转 `f64` 做 `round_ties_even` 并 `max(1.0)`）。

### 3.2 掉落统计会话状态机 `DropTracker`

纯内存、无锁无关结构，由 app 在锁内驱动；输入/输出类型全部实现 `Serialize`/`Deserialize`（供测试与 API JSON 序列化）。

- 输入观测条目 `ObservedDropInput { asset: String, category: ItemCategory, rarity_name: Option<String>, qty: i64, uid: Option<String>, is_minion: bool }`（`item_type`→`ItemCategory` 与 `rarity` 常量名由 app 用 `ItemCatalog`/`EnumCatalog` 解析好再传入，core 不依赖游戏枚举值；无 `uid` 的合并条目 `qty > 0`）。
- 内部状态：
  - `baseline_totals: HashMap<String, i64>`（基线时全部无 `uid` 分流条目的 `asset -> Σ qty`，以及基线时带 `uid` 物品的计数不进入此表）；
  - `seen_uids: HashSet<String>`（初始 = 基线所有非空 `uid`，之后每轮观察到的非空 `uid` 全部并入）；
  - `gained_uids: HashMap<String, GainedUidInfo>`（仅记录会话开始后**新首见**的 `uid`：`asset`、`category`、`rarity_name`、`is_minion`、`first_seen_ms`）；
  - `current_uids: HashSet<String>`（最近一轮全部有效 `uid`，用于算“当前仍持有”）；
  - `current_totals: HashMap<String, i64>`（最近一轮无 `uid` 分流条目的 `asset -> Σ qty`）；
  - `samples_count: u64`、`last_sample_ms: Option<i64>`、`last_error: Option<String>`（本轮采集失败时不推进基线也不清空已统计结果，只记录最近错误供界面显示）。
- `start(baseline_items, now_ms)` / `reset_baseline(current_items, now_ms)`（清空旧累计并立即以给定快照建立新基线）/ `stop()`（标记会话为 `stopped`，停止自动采样更新但保留结果供查看，直到重新开始或清空）/ `clear()`（回到无会话 `idle`）。
- `observe(items, now_ms)`（仅在 `running` 状态生效）：
  1. 本轮每条 `asset` 非空的条目：若 `uid` 为 `Some(u)` 且 `!u.is_empty()` 且 `u.len() <= 256`：
     - 记入本轮 `cur_uids`；
     - 若 `!seen_uids.contains(u)`：视为新获得实例，插入 `seen_uids` 与 `gained_uids`（`asset`、品质、品类、仆从标记取该条记录）；
     - **不进入** `cur_totals` 总量差分表（避免与实例口径重复）；
  2. 其余条目（`uid` 为 `None` 或空白）：累加 `cur_totals[asset] += max(0, qty)`；若某 `asset` 基线未记录过，基线视为 `0`（会话中途才首次出现的非堆叠物品自然得到全额净新增）；
  3. 更新 `current_uids = cur_uids`、`current_totals = cur_totals` 与采样计数/时间。
- 汇总输出 `DropSummary`（供 API 直接返回）：
  - 顶层：`state`（`"idle" | "running" | "stopped"`）、`started_at_ms`、`last_sample_ms`、`samples_count`、`tracked_uid_total`（`gained_uids.len()`）、`new_uid_held`（`gained_uids` 中 `uid ∈ current_uids` 的数量）、`last_error`。
  - `by_category`（按 `ItemCategory.as_str()` 键聚合的数组或映射，含所有非空项）：
    - 实例口径行（`mode: "uid"`，仅在该品类有 `gained_uids` 时出现）：`gained_qty`（该品类 `gained_uids` 数）、`held_qty`（其中仍在 `current_uids` 的数量）、`minion_gained_qty`、`minion_held_qty`。
    - 净留存口径行（`mode: "net"`）：对该品类所有出现在 `baseline_totals ∪ current_totals` 中的 `asset`，`delta_qty = max(0, cur - base)`，`current_qty`、`baseline_qty` 一并给出；`net_gained_qty = Σ max(0, cur - base)`（总净新增绝对量）；同时给出 `net_retained_delta_sum`（`Σ (cur - base)` 带符号合计，可为负以反映消耗，但各资产单项展示净新增不小于 0）——明确命名：`net_added`（`Σ max(0, cur-base)`，即未被消耗抵消的新增留存之和）与 `net_balance_change`（`Σ (cur-base)`，含消耗减少量）。主展示 `net_added` 并附注含义。
  - `by_rarity`（品质维度，键为 `rarity_name`，未知品质归入 `"Unknown"`）：对实例口径输出 `gained_qty`/`held_qty`，对净留存口径输出各品质对应 `asset` 的 `net_added`。
  - `top_assets`（明细列表，上限返回全部但由前端筛选/分页展示）：每条 `{ asset, category, rarity_name, is_minion, mode: "uid" | "net", gained: i64, held_or_current: i64, net_change: i64 }`（`mode == "uid"` 时 `gained` 为会话累计获得的件数——同一 `asset` 多件不同 `uid` 累加，`held_or_current` 为当前仍持有件数；`mode == "net"` 时 `gained` 为 `max(0, cur-base)`，`held_or_current` 为当前总量，`net_change` 为 `cur - base`）。

### 3.3 通关耗时校准与推荐排序

- `RunTimer`（纯状态机，输入单调时钟毫秒 `now_mono_ms`）：
  - 状态：`Active { map_key: String, difficulty_name: String, mythic_tier: i32, started_mono_ms: u64 }` 或空闲。
  - `tick(now_mono_ms, signal: RunSignal)`（`RunSignal { area: Option<String>, game_state: Option<String>, map_key: Option<String>, map_loaded: Option<bool>, run_active: Option<bool>, completion_shown: Option<bool>, difficulty_name: String, mythic_tier: i32 }`）返回 `Option<CompletedRun { map_key, difficulty_name, mythic_tier, duration_ms }>`：
    - 空闲时：若 `area == Some("Combat") && game_state == Some("Playing") && map_loaded == Some(true) && map_key.is_some()` 且满足局开始条件（`run_active == Some(true)` 或当前图有非空 `RunPlan` 信号由 app 通过 `run_active` 传入）则开启计时；对无 `RunPlan` 的非计划地图，`run_active` 可能恒 false —— 因此补充开始条件：若 `run_active == None`（读不到）不开始；若 `run_active == Some(false)` 且 `area == Combat` 且 `completion_shown == Some(false)`，只有在上一轮不在战斗区或地图键刚切换时才按“进入战斗区”开始计时（标记 `track_kind = "combat_visit"`，结束时同样产出样本并在样本质量上标 `kind`，由 app 决定是否入库：为保守准确，**首版只把 `run_active == Some(true)` 开启的计时样本自动写入持久化校准**；非计划地图进入/离开战斗的样本仍计算并在界面提供展示，避免把中途进图/挂机时间混入校准）。简单起见首版统一：`run_active == Some(true)` 触发开始；结束时要求 `duration_ms` 在 `5_000..=7_200_000`（5 秒至 2 小时）内才接受为有效样本。
    - 计时中：`map_key` 变化（切图）→ 放弃旧计时并以新图新起点重新开始（若仍处于战斗且 `run_active` 真）；`completion_shown == Some(true)` 或 `area != Some("Combat")` 或 `run_active == Some(false)` → 结束本局，计算 `now - started_mono_ms`，在 `[5_000, 7_200_000]` 区间则返回 `Some(CompletedRun)`，否则返回 `None` 并清空计时器；`completion_shown == Some(true)` 或离开战斗区结束后的去抖：回到非战斗区（`area != Combat` 且 `run_active != Some(true)`）后清空内部“刚结束”去抖标记，防止同一局完成界面多轮重复上报同一份时长（实现上记录已消费的本局起点 `last_finished_start_ms` 或要求先离开一次 `run_active == false` 状态才允许下一局开始）。单元测试覆盖：正常通关、切图重置、超短/超长时间过滤、完成界面连续多轮只产出一次样本、断线/读取出错（`area` 为 `None` 时不误结束也不误开始，暂停超过阈值时长丢弃）。
- 校准存储模型（可 `Serialize`/`Deserialize`）：
  - `CalibrationFile { schema: u32 (=1), metadata_sha256: String, game_build: Option<String>, entries: BTreeMap<String, CalibrationEntry> }`；map key 用 `format!("{map_key}\u{1f}{difficulty_name}\u{1f}{mythic_tier}")`（或结构化嵌套 `BTreeMap<(String, String, i32), ...>` 序列化为字符串键 —— 为保证 JSON 键无控制字符争议，用 `format!("{map_key}|{difficulty_name}|{mythic_tier}")` 且 map_key/difficulty 已限制为字母数字与 `_.-`，`|` 不可能冲突；更稳妥用 JSON 数组 `Vec<CalibrationRecord>`，每条含 `map_key`、`difficulty_name`、`mythic_tier`、`samples_ms: Vec<u64>`、`updated_at_ms: i64`，查找按三元组匹配，首版记录数少（≤ 数百张图），简单直观且无拼接分隔符争议）。
  - `samples_ms` 上限 `MAX_CALIBRATION_SAMPLES = 30`（FIFO 保留最新 30 个）；`median_ms(samples)` 取排序后中位数（偶数个取中间两数均值向下取整）、`mean_ms` 均值；有效校准值取**中位数**（抗单次挂机/切出暂停干扰），输出时同时给 `sample_count`、`avg_duration_ms` 与 `median_duration_ms`，效率计算默认使用 `median_duration_ms`。
- 推荐输入与排序纯函数 `recommend_maps(input: RecommendInput) -> Vec<MapRecommendation>`：
  - 请求参数：`mode`（`Efficiency` = 单位时间效率，`Fixed` = 固定时长完整通关收益）、`metric`（`Xp` 或 `Gold`）、`fixed_secs`（默认 3600，范围 60..=86400）、`default_duration_secs`（默认 120，范围 5..=7200）、`xp_gain`（`f64` 默认 0.0，限制在 `-0.99..=100.0`）。
  - 每张地图输入（app 已富化好名称与颜色）：`map_key`、`name`、`map_type`、`mythic_tier`（展示默认层）、`eligible` 与不可推荐原因列表 `ineligible_reasons: Vec<String>`、`prereq_any`（若 `!prereq_exact && prereq_any` 在原因中追加“前置仅在其他难度完成，需当前难度通关”）、`time_gate_unknown`（界面附注）、`xp_per_run: i64`（若当前活跃图且 `active_run` 匹配 → 计划精确经验并标 `xp_basis = "planned"`；否则非计划估算值 × `(1 + xp_gain)` 修正）、`gold_per_run: i64`（活跃图计划金币 `planned_gold`；非活跃图计划金币不可得时为 `0` 并标 `gold_basis = "unavailable_for_inactive_map"`，界面提示非当前图金币以实测入账为准，不按 0 误导排序 —— 当 `metric == Gold` 时若金币数据为估算/不可得需按实际字段排序并如实标注 `gold_estimated: bool`）、`median_duration_ms`/`avg_duration_ms`/`sample_count`（有样本则 `calibrated = true` 且用中位数耗时，无样本则用 `default_duration_secs * 1000` 且 `calibrated = false`）。
  - 计算派生量：
    - `runs_per_hour = 3_600_000.0 / effective_duration_ms as f64`；
    - `xp_per_hour = (xp_per_run as f64 * runs_per_hour).round_ties_even() as i64`（非负有限）；
    - `gold_per_hour` 同理；
    - 固定时长 `T = fixed_secs` 秒可完整通关局数 `complete_runs = floor(T * 1000 / effective_duration_ms)`（至少 0）；`xp_in_fixed = xp_per_run * complete_runs`；`gold_in_fixed = gold_per_run * complete_runs`。
  - 排序规则（纯稳定排序，同分按 `map_key` 升序）：
    - 先排 `eligible == true` 的地图，再排 `eligible == false` 的地图（不可推荐地图保留在结果后部供查看，分数仍计算但界面标注不可刷原因）；或在 API 参数加 `include_ineligible`（默认 `true` 返回全部但推荐榜只展示前部 `eligible` 项）。纯函数按 `eligible` 优先、再按所选指标降序排序。
    - `mode == Efficiency`：按 `xp_per_hour`（`metric = Xp`）或 `gold_per_hour`（`metric = Gold`）降序。
    - `mode == Fixed`：按 `xp_in_fixed`（`metric = Xp`）或 `gold_in_fixed`（`metric = Gold`）降序。注意：当同一固定窗口内所有地图折算的完整局数相同且单局收益与耗时无关时，固定时长收益排序会偏向单局高收益（如高神话层单次产出高），而完整局数随耗时缩短增多——这正是“固定时长完整通关收益”的定义，符合需求语义；界面同时展示“固定时长内完整局数”与“每局收益”供用户判断。

## 4. `deskrawl-app` 接口与后台采样

### 4.1 `GameBackend` 扩展

- 新增 `fn farm_sample(&self) -> Result<FarmSample, AppError>`（默认 `Err(AppError::Game("当前后端不支持刷图统计读取".to_owned()))`）。
- `GameReader` 实现：`self.with_connection(GameConnection::farm_sample)`（内部 `GameConnection::farm_sample` 先 `self.refresh()?`，因此进程退出会经 `with_connection` 自动把 `GameError::ProcessExited` 转成 `AppError::GameLost` 并清空连接）。
- `FakeBackend`（`tests/support/mod.rs`）：加 `pub farm: Mutex<FarmSample>`（默认 `FarmSample::default()` 即 `layout_ok = true` 的空样本）与 `farm_calls: AtomicUsize`（用于测试断言后台/接口调用行为）；`farm_sample()` 先 `self.require()?`（未连接返回 `NotConnected`）再返回克隆值。

### 4.2 内存状态与后台采样循环

`App` 内新增独立的 `farm: Mutex<FarmAppState>`（不放进 `Inner`，避免触发或耦合快照 `snapshot_at`/`revision`/SSE）：

- `tracker: DropTracker`（会话状态机）。
- `timer: RunTimer`（局计时状态机）。
- `calibration: CalibrationFile`（从 `<数据目录>\runtime\map_efficiency.json` 加载：文件不存在 → 空表；`schema != 1` 或 JSON 解析失败 → 空表；运行时 `metadata_sha256`/`game_build` 未就绪时先保留，待连接后与当次 `FarmSample` 携带的 `catalog_fingerprint`（game 层在 `FarmSample` 提供 `metadata_sha256`？不——game 层 `GameConnection` 有 `install` 可算或 app 已有 `item_catalog.source` 中的 `metadata_sha256` 与 `game_build`！使用 `inner.item_catalog.as_ref().map(|c| (c.source.metadata_sha256.clone(), c.source.game_build.clone()))` 作为指纹；物品目录未就绪时用 `farm_sample` 返回后取，或在校准校验函数中：当指纹可用时比对并丢弃不匹配的 `entries`）。
- 校准持久化细节：
  - 路径：`self.store.data_dir().runtime_dir().join("map_efficiency.json")`；写文件前 `std::fs::create_dir_all(runtime_dir)`，写临时文件 `map_efficiency.json.tmp` 后 `fs::rename` 原子替换（Windows 上目标已存在时 `fs::rename` 可能失败，用先删临时备份或直接 `persist` 模式——仓库中已有原子写工具则优先复用；自行实现时在 rename 失败回退 `fs::write` 直写并记日志，不 panic）。
  - **节流**：新增有效样本后标 `dirty = true`，后台循环最多每 30 秒写盘一次（`stop` 会话不影响校准写盘）；游戏断开/助手退出时允许最近一次样本尚未落盘（最多丢失 30 秒内样本），避免高频磁盘写。校准手动重置立即写空文件。
  - `samples_ms` 每条上限 30、条目总数上限 10,000（防异常构造超大文件）。
- 后台任务：`App::spawn_monitor` 中额外 `tokio::spawn` 一个循环任务（或独立 `spawn_farm_sampler(self: &Arc<Self>)` 在 `spawn_monitor` 里一并启动）：
  - 每 2 秒 `tokio::time::interval` 触发一次；若 `inner.game` 不是已连接状态（无连接/session 不可用）则 sleep 跳过，不调用 `backend.farm_sample()`；
  - 已连接时经 `blocking`（`tokio::task::spawn_blocking`）调用 `backend.farm_sample()`；
  - 成功取得 `FarmSample`：
    - 若 `layout_ok == false`：仅更新 `tracker.last_error`（不污染统计），同时 `timer` 收到空信号（`area: None` 不结束也不新开计时）；
    - 否则：
      1. 若 `tracker` 为 `running`，把 `sample.observed_items` 映射为 `ObservedDropInput`（用 `inner.enum_catalog` 解析 `ItemType` → 名称 → `ItemCategory::from_item_type_name` 后优先用 `ItemCatalog::item_category(&asset)` 覆盖细分类；`EnumKind::Rarity` 把 `rarity` 映射成常量名）后调用 `tracker.observe(...)`；同时把 `sample.log_counts` 存到 `last_log_counts` 供界面参考。
      2. `RunTimer::tick` 推进局计时；若返回 `Some(CompletedRun)`，按当前 `difficulty_name` 与地图默认神话层（信号中提供）写入 `calibration` 并标 `dirty`；到 30 秒节流窗口且 `dirty` 时原子写盘。
  - 失败 `AppError::GameLost { .. }`：调用现有的 `self.mark_game_lost(session, &error)` 处理（与 `refresh_snapshot` 一致，需先读 `connected_session()`），并记录 `tracker.last_error`；`AppError::NotConnected` 静默跳过下一轮。
  - 用 `farm_sampler_started: AtomicBool` 保证 `spawn_monitor` 只启动一次（`spawn_monitor` 本身也只被启动一次，遵循现有模式即可）。

### 4.3 HTTP 路由（挂在 `/api/v1` 下）

全部只读接口不改 `Inner.snapshot`/`snapshot_at`、不发 SSE、不触发 `backend.snapshot()`。写状态的接口只改助手内存会话或校准文件，**绝不触碰游戏内存/存档**。

1. `GET /api/v1/farm/overview`（`spawn_blocking` 调 `App::farm_overview_json(&self, params: FarmQuery)`）：
   - 查询参数（可选，非法参数返回 400 `AppError::BadRequest` 中文原因）：
     - `mode`：`"efficiency"`（默认）或 `"fixed"`；
     - `metric`：`"xp"`（默认）或 `"gold"`；
     - `fixed_secs`：正整数秒（默认 3600，范围 60..=86400）；
     - `default_duration_secs`：正整数秒（默认 120，范围 5..=7200）；
     - `xp_gain`：浮点数（默认 0.0，范围 -0.99..=100.0，有限值）；
     - `include_ineligible`：布尔（默认 `false`，`true` 时返回不可推荐地图并排在后部；默认 `false` 时仅返回 `eligible == true` 的地图列表，另返回 `total_maps`、`eligible_maps` 计数与 `blocked_summary` 统计）。
   - 返回 JSON：
     - `session`：`DropSummary` 字段 + `log_counts`（若有）+ `language`；
     - `player`：`{ level, current_xp, xp_to_next, max_level, is_max_level }`；
     - `difficulty`：`{ value, name, label, base_exp_multiplier, min_mythic_difficulty, min_mythic_difficulty_name, is_demo }`；
     - `context`：`{ area, game_state, character_mode, map_key, active_run: Option<{ map_key, planned_xp, planned_gold, potion_charges }> }`；
     - `calibration`：`{ file_name: "runtime/map_efficiency.json", calibrated_maps, total_samples, persisted: bool }`（不写绝对路径以外的敏感信息；路径给数据目录相对路径即可）；
     - `params`：回显实际生效的查询参数与默认说明；
     - `summary`：`{ total_maps, eligible_maps, xp_basis_notes: [...] }`；
     - `maps`：排序后的地图推荐数组，每项含：
       - `map_key`、`name`（本地化显示名：`LocalizationTable` 中先按去尾数字的资产键查，再按完整资产键查，再回退资产键原文；app 层通过 `GameBackend` 或 `GameConnection` 缓存一次本地化表？——为避免每次请求重读本地化表，`GameBackend` 增加 `fn map_display_name(&self, map_key: &str) -> Option<String>`？更简单：在 game 层 `FarmMapSample` 中直接输出 `name_key` 为去尾数字后的资产键，app 用 `inner.item_catalog` 的 `ui_text`/`localize` 查不到时回退资产键；**确认方案**：`LocalizationTable` 在 `GameConnection::read_localization()` 已能读取并缓存于 `GameConnection` 的辅助缓存？查看 `connection.rs` 是否缓存 `LocalizationTable` —— 若无，app 在 `connect` 成功时已读取或可以按需读取并缓存在 `FarmAppState.map_names: HashMap<String, String>`（键 `language + "\0" + map_key`，只在地图列表变化时增量查询）——实现上把地图显示名解析放在 game 层用 `self.read_localization()` 首次缓存 `Option<LocalizationTable>` 到 `FarmRuntime`/`GameConnection` 的 `OnceLock`/`Mutex` 缓存（本地化表在游戏运行中切语言会变，但回退资产键不影响正确性，切换语言可由 `Language` 字段变化或缓存键校验处理；最稳妥是每次 `farm_sample` 不读表，app 端缓存 `LocalizationTable` 并按 60 秒过期刷新一次）。为控制复杂度：app 端 `FarmAppState` 缓存 `loc_table: Option<(Instant, LocalizationTable)>`，有效期 60 秒，过期经 `backend` 新 trait 方法 `localization_table()` 拉取（`GameReader` 用 `with_connection(|c| c.read_localization().map(|x| x.0))`），失败时回退资产键。
       - `map_type`、`is_mythic_map`、`mythic_tier`（推荐层）、`mythic_max_unlocked_tier: Option<i32>`；
       - `eligible`、`ineligible_reasons`、`prereq_exact`、`prereq_any`、`is_unavailable`、`is_locked_in_demo`、`time_gate_unknown`；
       - `requirements`：数组 `{ item_asset, item_name, icon_asset, rarity_color, required, owned, sufficient }`（`icon_asset` 与品质色按 M12a 的规则用 `ItemCatalog` 和 `is_valid_icon_asset` 处理，材料图标按 `ItemCatalog` 中是否有图标资产映射？M12a 如何取 `icon_asset` 的——查看 M12a `plan_preview_json` 的 `icon_asset` 来源，保持一致；若无图标资产映射函数则置 `None`）；
       - `xp_per_run`、`xp_basis`（`"planned"` / `"encounter_template"` / `"level_formula"`）、`xp_basis_label`（中文口径说明）；
       - `gold_per_run`、`gold_basis`（`"planned"` / `"unknown"`）、`gold_estimated`；
       - `duration`：`{ calibrated: bool, sample_count, median_duration_ms, avg_duration_ms, effective_duration_ms }`（未校准标 `"calibrated": false` 与中文提示“尚未校准，按默认标称耗时估算”）；
       - `runs_per_hour`、`xp_per_hour`、`gold_per_hour`、`complete_runs_in_fixed`、`xp_in_fixed`、`gold_in_fixed`；
     - `issues`：来自最近一轮 `FarmSample.issues` 的中文非致命提示（不含地址）。
2. `POST /api/v1/farm/session/start`（`spawn_blocking`）：
   - 要求已连接；**立即现场同步采集一次** `backend.farm_sample()`（不复用可能过期几秒的后台缓存当基线），若 `!layout_ok` 返回 409/400 中文错误（`AppError::Game` 或 `NotConnected`）；成功则以该次样本建立新基线并置 `running`；若 `loc_table` 需要更新顺便更新。返回 `farm_overview_json` 同结构的最新结果（或 `{ ok: true, session: ... }`，统一返回完整 overview JSON 方便前端直接替换渲染）。
3. `POST /api/v1/farm/session/stop`（`spawn_blocking`）：
   - 置 `tracker` 为 `stopped`（停止后续自动 `observe`，保留当前统计结果供查看）；不强制要求已连接游戏（断连后也能停止查看）。
4. `POST /api/v1/farm/session/reset`（`spawn_blocking`）：
   - 以当前实时采集快照重置基线并继续 `running`（等价于不中断查看地重开新基线；若未连接或 `!layout_ok` 返回错误）。
5. `POST /api/v1/farm/calibration/reset`（`spawn_blocking`）：
   - 清空内存 `calibration.entries`、清空 `RunTimer` 当前计时，并立即写空校准 JSON 文件（或删除文件后下次写入 —— 写空文件更确定可断言）。

同步补充 `docs/api.md` 路由表与 `tests/api.rs` 的 `ENDPOINTS`（长度 59 + 5 → 64）。

## 5. 前端“刷图统计”页签

- 页签位置：在 `TABS` 中 `plan`（掉落预览）之后插入 `"farm"`；`index.html` 对应 `tab-farm`（文案“刷图统计”）与 `panel-farm`。
- 生命周期与刷新：
  - 后端统计在后台循环持续运行（用户把页签切走刷图也不中断统计与耗时校准）；前端页签只负责**查看与操作会话**。
  - `view-farm.js` 导出 `createFarmView(ctx, root)` 返回 `{ show, hide }`：闭包持有 `timer`、`inFlight`、`generation`；`show` 立即拉取 `GET /farm/overview` 并启动 2 秒 `setInterval`（`inFlight || document.hidden` 跳过；未连接时不发请求，渲染未连接提示与禁用操作按钮），`hide` 清定时器、递增 `generation`、`replace(root)`；`window` `pagehide` 与断连复用现有 `app.js` 清理（`selectTab` 已支持 `views[previousTab]?.hide?.()`）。
- 页面区块（从上到下）：
  1. 顶部说明横幅：累计掉落为“基线后全容器差分 + 实例 ID 首见去重”，搬运与换装不重复计数，未卖出/分解的实例看“当前仍持有”；计划怪经验为物化终值，非计划地图经验为估算且默认未计入角色经验加成汇总。
  2. 玩家与难度状态条：等级、当前级经验 / 升级所需经验（满级显示“已满级”）、当前难度常量名与本地化标签、难度经验倍率、当前区域/状态/角色模式/当前地图资产键；若当前有匹配 `active_run` 显示“本局计划经验（物化）”与“计划金币”。
  3. 累计掉落会话卡片：
     - 操作按钮：“开始统计”（`idle` 时主按钮）、“以当前库存重置基线”（`running` 时可用，二次确认确认丢失旧基线累计？做原生 `confirm` 轻确认）、“暂停统计（保留结果）”（`running` 时可点，切为 `stopped`）；
     - 状态徽标：`未开始 / 统计中 / 已暂停`、已采样轮数、最后采样时间；`last_error` 非空显示警示色文字；
     - 分类汇总表：品类标签、统计口径（“实例 ID 去重”/“全容器净留存”）、累计新增/净新增留存、当前仍持有（或当前总量）、净总量变化；
     - 品质分布 chips（装备类按品质展示 `gained/held`）与仆从装备提示（若 `minion` 数量 > 0 单独显示小计行）；
     - 物品明细筛选框（按资源名/名称子串过滤）+ 可折叠 `<details>` 明细列表（资源名、本地化物品名、品质色 `#rrggbb` 校验后上色、数量，最多渲染前 300 条防止 DOM 过大）；
     - 可选通知日志类别卡（若 `log_counts` 非空）：仅显示“游戏通知缓冲区内：获得提示 X 条、处置提示 Y 条、丢失提示 Z 条（缓冲上限 1000，仅作自动分解/出售参考，不作精确计数）”。
  4. 刷图推荐卡片：
     - 控件栏：排序模式（单位时间效率 / 固定时长完整通关收益）、收益指标（经验 / 金币）、固定时长秒数输入（默认 3600）、未校准默认耗时秒数（默认 120）、经验加成参数 `xp_gain`（默认 0，附注“0 表示未计入角色经验加成汇总”）、是否显示不可刷地图复选框；修改参数防抖 300ms 重新请求 overview（只重绘推荐区或整体重绘但保留输入框焦点与值——简单实现：控件放在独立常驻 `controlsHost`，重绘只替换下方 `contentHost`，避免输入时丢焦点！）。
     - 校准概览：“已校准 X 张地图 / 累计 Y 个有效通关样本（存于 runtime/map_efficiency.json，仅本机）”与“清空实测耗时校准”按钮（`confirm` 后调 `POST /farm/calibration/reset`）。
     - 地图卡片/表格（前 60 张默认展示，支持“展开全部”按钮或按 `map_key`/名称搜索过滤）：
       - 地图名与资产键小字、难度与神话层（神话图标文本“神话 T{n}”）、排序序号与核心效率指标（`xp/h` 或固定时长折算经验，金币模式显示 `gold/h` 或固定时长金币）；
       - 经验口径徽标：`计划物化经验`（绿）、`遭遇模板估算`（黄）、`等级公式估算`（灰/黄，附注是否含经验加成参数）；金币未知时标“金币以实测入账为准”且不按 0 误导说明；
       - 耗时徽标：`实测校准（N 个样本，中位 xx 秒）` 或 `未校准（默认 xx 秒）`；
       - 解锁与材料状态：前置当前难度未完成 / 仅其他难度完成、试玩锁定、暂不可用、神话难度未达门槛；入场材料逐条 `物品名 持有/需求`（足额绿色，缺口红色）；
       - `time_gate_unknown` 时附注“限时窗口/首领剩余次数以游戏内显示为准”。
- 纯展示辅助函数放 `logic.js`（如 `formatCompactInt`/`formatGroupedInt` 复用、`formatDurationMs`、`farmSessionStateLabel`、`xpBasisLabel`），补 `web-tests/farm.test.mjs` node 测试。

## 6. 测试与验收口径

1. **core 单元测试**（`farm_stats.rs`）：
   - 升级公式已知节点：本机参数 `[2,35,900,20000,50000]`、`b=1.0, s=0.1` 下 `base_xp(1)=100, base_xp(5)=140, base_xp(15)=240, base_xp(50)=590`、`xp_to_next(1)=200, xp_to_next(2)=450, xp_to_next(5)=4900`，满级 `xp_to_next(max_level)=0`；精度混合顺序边界测试。
   - 非计划公式：`levelFactor` 钳制、`Z=0` 保护、`xp_gain` 参数缩放与 f32 乘法顺序断言。
   - 完成键与掩码：`Normal` 原键、`Nightmare` 派生键、大小写敏感与任意难度前缀匹配；掩码 `0`、超 `0..32` 防御、null 项跳过。
   - `DropTracker`：基线库存不计入新增；背包→仓库→穿戴搬运不重复计数；同一 `uid` 多件持有只计 1 次且卖出后重掉同 `uid`（异常复制）不重复计“累计获得”，但 `held` 数变化；不同 `uid` 同 `asset` 累计增加；无 `uid` 材料按总量差分，消耗后净留存下降、`reset_baseline` 后重新累计；停止后 `observe` 不再改变数据。
   - `RunTimer`：正常完成产出一次样本、完成界面多轮去抖、中途切图重开计时、超短/超时样本丢弃、读数缺失不结束。
   - 校准中位数/均值/FIFO 上限与两种模式排序方向、未校准默认耗时回退与 `eligible` 优先排序。
2. **game 测试**：
   - `FarmTypes::identify` 模拟内存测试（构造模拟类元数据与对象内存：覆盖材料字典 vs 格子求和、穿戴字典 Int32 键配对、HashSet 两种布局、难度分隔符/神话分隔符从模拟指令窗口提取、ProcessExited 或脏布尔不当作正常值）。
   - 真实游戏文件 metadata 识别回归测试（按 `DESKRAWL_GAME_DIR` 环境变量门控，未设置时跳过），验证 `FarmTypes::identify` 在真实 Assembly-CSharp 上 `layout_ok == true` 且各关键索引/偏移非空。
3. **app 集成测试**（`tests/farm.rs`）：
   - 未连接时 overview 与 start 返回未连接错误码；
   - 注入模拟 `FarmSample` 后用 start → 多次改 `backend.farm` 手动驱动后台采样（或测试专用同步采样方法，避免集成测试依赖 sleep 2 秒：集成测试里通过公开测试辅助或直接调用 `app.farm_tick_for_test` 不可跨 crate，改为提供短周期或暴露 `POST /farm/session/reset` + 直接验证同步接口：overview 返回内存统计，另用一个间隔可调参数仅测试可见？最稳妥：在 `App` 提供 `pub fn poll_farm_once_for_test(&self)` 仅在 `#[cfg(test)]` 不可用跨 crate —— 改为普通 `pub fn` 但文档标注“供后台循环与集成测试驱动的单轮采样，生产仅由后台任务调用”，或者集成测试启动会话后等待真实 2 秒循环 1 次（带超时轮询最多 5 秒），测试耗时可接受且不侵入 API）。选择“集成测试用真实后台循环 + 超时轮询（上限 6 秒）”方式验证后台循环确实工作且只写 `runtime/map_efficiency.json` 预期文件。
   - 校准落盘文件位于 `runtime/map_efficiency.json`、包含 `schema` 与 `metadata_sha256`，不生成其他文件；手动 `calibration/reset` 清空样本；构造不同 `metadata_sha256` 的预置校准文件验证指纹不符时旧样本不生效。
4. **前端 node 测试**：纯展示函数测试通过，且原有 node 测试全过。
5. **静态门禁与实机核对**：`cargo fmt --all`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked`；本机运行中的游戏上用临时只读 example（运行后删除）调用 `GameConnection::connect` + `farm_sample()` 验证识别与读取成功、`GameProcess::access_rights()` 仍为 `0x1010`，地图数与材料条目符合预研实机规模，日志类别计数可读且不读取文本字段。
