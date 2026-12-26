# 在线关卡波次掉落预览技术预研（M12a）

本文记录 M12a 预研的结论。M12a 要实现一个纯只读的“掉落预览”页签：每 2 秒刷新当前在线战斗关卡的各波次计划奖励（名称、图标、品质、词条与已启用规则高亮），并明确提示“尚未结算计划，以实际获得为准”。它不保存本地历史、不写入游戏内存、不调用游戏函数、不触发任何游戏动作、不联网（D-009、D-010，遵守 `clean-room.md` 与 `privacy.md`）。

按 `clean-room.md` 与 `privacy.md`，本文不含游戏文本、本地化字符串、字符串字面量原文、存档内容或地图/物品名称实例，也不出现内存偏移数值、混淆方法名与混淆字段名，只出现未混淆的类型名与字段名、枚举常量名、函数签名与职责描述。下文数据来自本机游戏（Unity 6000.3，IL2CPP，metadata v39）的 `GameAssembly.dll` 静态反汇编与以只读权限对运行中游戏的多轮观察。

## 0. 结论

- **战斗区与计划读取路径可以全部纯只读完成**：`GameAreaManager` 的区域枚举、`GameManager` 的游戏状态、`ActiveMap` 与本局计划引用（`RunPlan`）、`WaveManager` 的计划引用与有效布尔标志、`SaveSystem` 的角色模式（`CharacterMode`）均可直接按类型定位字段读取。单例按类型信息引用槽定位；非单例对象（如 `RunPlan`、`ItemData`、`MapData`）直接读对象头类指针并与 metadata 核对类名/命名空间/token。
- **严格的预览门禁必须同时卡住“区域 + 状态 + 模式 + 计划同对象且有效 + 地图一致 + 复制前后一致重读”**：城镇残留计划直接忽略的第一道闸是 `GameArea == Combat`（不是看计划引用是否为空——计划引用在切图/结算过程中可能短暂残留，区域不是战斗区就一律不解析、不展示旧内容）。
- **本地角色不产生服务器 `RunPlan`，已获多轮实机证实**：当前测试角色为本地模式（`CharacterMode.Local`），进入普通战斗图后 `GameArea` 为 `Combat`、`GameState` 为 `Playing`、`ActiveMap` 非空且与 `WaveManager` 当前地图引用相同，但 `GameManager` 的 `RunPlan` 引用为空、`WaveManager` 的计划引用为空、计划有效布尔标志为 `false`；退回城镇后仍为空。静态反汇编证实 `RunPlan` 由服务器开局请求响应写入 `GameManager`，再由开局协程交给 `WaveManager` 装载。
- **波次计划奖励是服务器物化结果，预览不需要掷随机种子或本地掉落池计算**：每波 `WaveLoot` 直接给出金币数、药水充能次数与 `PlanItem[]` 列表；每个 `PlanItem` 已包含确定的 `baseItemId`、`rarity` 字符串、`itemLevel`、`ancient`、`blackMist`、`slot`、`sockets`、`qty` 与物化词条 `PlanModifier[]`。计划怪的经验也是物化值（`PlanEnemy.xp`），不需要本地经验加成汇总。
- **展示语义要与游戏结算链严格对齐**：`baseItemId` 在物品字典解析失败时游戏会跳过该物品（预览标灰警示且不计入有效件数）；品质 `rarity` 按大小写敏感的枚举解析处理、失败回退 `Common`（**不能直接用品定义 `ItemData.Rarity` 当计划品质**）；词条 `stat`/`type` 大小写敏感解析失败时游戏静默回退到数值 0 的枚举常量（`StatType` 的 `Strength`、`ModifierType` 的 `Flat`），界面必须对原始非法字符串给出警示；`qty` 映射为掉落的固定数量（堆叠数）而非掉落件数。
- **已启用规则高亮可直接复用 M5 纯函数判定链**：`CompiledRuleSet::active()` → `eval::evaluate` → `eval::combine` 与现有背包/仓库预览口径完全一致；只需按计划字段构造合成 `Slot`（不依赖实例注册表与 uid），并且只读取 `Outcome` 做显示高亮，绝不读取动作执行路径、绝不触碰执行器或写入模块。

## 1. 方法与工具

- **纯只读探针**：新增 `crates/deskrawl-game/examples/m12_probe.rs`，运行方式：

  ```text
  cargo run -p deskrawl-game --example m12_probe -- [--game <游戏目录>] [--pid <PID>]
  ```

  探针只以 `GameProcess::open` 打开游戏进程，实测请求权限常量为 `0x1010`（`PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`），并通过 `process.verify_paths` 核对游戏目录一致。各读取模块用独立的错误隔离函数包裹，单个模块失败不影响其他模块输出，结果只打印到控制台。
- **静态分析**：使用既有 `write_probe` 的 `disasm`、`calls`、`callers` 子命令做离线 PE 反汇编与调用关系核对（不打开游戏进程也能运行）。本轮另外确认两条离线分析经验：
  - 链接器 ICF 会把函数体相同的 setter/getter 折叠到同一地址，`callers` 打印的归属方法名可能是折叠别名，需结合写入字段偏移与调用点上下文判断真实方法。
  - 线性反汇编工具遇到 `ret` 即停，方法尾部的条件跳转分支（例如计划为空时给布尔标志写 `false` 的分支）会落在第一个 `ret` 之后，核对这类函数需直接只读查看目标地址的原始机器码字节。
- **字段与类定位规则**：
  - `GameConfig`、`WaveManager`、计划相关类等字段目标类型不一定有初始化完成的独立 TypeInfo 数据引用槽；探针中只对已验证存在有效槽的单例类与静态持有类走类型信息槽定位，其余一律用已读到的对象指针读对象头类指针。
  - `offset` 查找沿 `parent` 链向上查同名/同类型字段，并核对运行时偏移与声明类 metadata 偏移一致（字段查找方法只查自身字段表，不查继承字段）。
  - `WaveManager` 的计划引用是 `WaveManager` 上**唯一类型为 `RunPlan` 的实例字段**；计划有效布尔标志是计划装载方法中与该引用字段一同写入的布尔字段（紧邻其后的 `Boolean` 实例字段）。`GameManager` 上的本局 `RunPlan` 字段、`GameManager` 上的 `GameState` 字段、`GameAreaManager` 上的 `GameArea` 字段、`SaveSystem` 上的 `CharacterMode` 字段、`WaveManager` 上的当前 `MapData` 字段，在其所属类中按“字段类型精确相等且非静态非 const”筛选均唯一。以上识别方式均不依赖混淆字段名或写死偏移。
- **原生地图名读取**：不调用 `UnityEngine.Object.GetName`。沿 `UnityEngine.Object.m_CachedPtr` 取原生对象指针，按 Unity 短字符串内联（SSO）布局读取 32 字节内联缓冲，并按“全部地图名合法互异 + 非空前置地图名称 100% 落在地图名集合内”自洽定位内联缓冲起始位置。布局与定位算法详见 `m12b-spike.md` 第 3.2 节（已实机 81/81 地图名验证通过）。

## 2. 掉落预览采样门禁与状态读取路径

### 2.1 状态读取表

| 状态 | 路径（全部只读字段） | 类型 / 取值说明 |
| --- | --- | --- |
| 角色模式 | `SaveSystem` 单例 → 唯一的 `CharacterMode` 类型实例字段 | 枚举 `CharacterMode`：`Local=0`、`Online=1`（实机读取与反汇编常量比较双重核对） |
| 当前区域 | `GameAreaManager` 单例 → 唯一的 `GameArea` 类型实例字段 | 枚举 `GameArea`：`Combat`、`Town`、`Fishing` |
| 游戏状态 | `GameManager` 单例 → 唯一的 `GameState` 类型实例字段 | 枚举 `GameState`：`MainMenu`、`Playing` |
| 当前地图 | `GameManager.ActiveMap`（未混淆字段名） | `MapData` 引用；应与 `WaveManager` 当前地图引用指向同一对象（注：`WaveManager` 上 `MapData` 类型实例字段有多个，实现时以“其中至少一个字段值等于 `ActiveMap`”核对，不能按类型唯一筛选） |
| 本局计划引用 | `GameManager` 上唯一的 `RunPlan` 类型实例字段 | `RunPlan` 引用，服务器开局成功响应写入 |
| 波次装载计划与有效标志 | `GameManager.WaveManager` → `WaveManager` 上唯一的 `RunPlan` 类型实例字段，以及计划装载方法写入的布尔标志字段 | 计划引用与“计划非空且波次数组非空”有效布尔标志 |

枚举数值比较不要写死整数（例如 `Combat`/`Playing`/`Online` 的具体数值），用 `enum_constants` 按常量名解析数值后比较；字符串枚举解析结果若用于显示，用数值反查 `enum_constants` 的规范常量名。

### 2.2 `RunPlan` 的生命周期（指令级静态核对结论）

1. **下发**：在线角色进入地图时，`GameManager` 启动开局协程，向服务器发起本局开局请求（请求参数包含地图标识与难度等）。响应闭包保存成功布尔值（闭包首字段）与 `RunPlan` 引用；协程在响应成功且 `RunPlan` 非空时调用 `GameManager` 的计划 setter 把 `RunPlan` 写入 `GameManager` 的计划字段，并做难度字符串与客户端所选难度枚举名的 ordinal（大小写敏感）一致性核对（不一致打错误日志）。
2. **装载进波次管理器**：`GameManager` 的地图进入流程协程（拿到计划引用后）调用 `WaveManager` 的计划装载方法（签名 `实例方法 (RunPlan) -> Void`，按此签名在 `WaveManager` 上唯一）：
   - 把传入计划引用写入 `WaveManager` 的 `RunPlan` 字段；
   - 计算并写入有效布尔标志：`plan != null && plan.waves != null && plan.waves.Length > 0`（空计划或波次数组为 null/空数组时显式写 `false`，已用 `ret` 后原始字节核实）。
3. **波次生成与掉落结算**：`WaveManager` 在波次开始/推进方法中直接读取自身的计划引用与有效布尔标志（神话层数场景下也会从该计划对象读取 `mythicTier` 字段，做 `1..=100` 范围钳制，与 `PlanItem` 数据同源）。整波击杀结算按当前波号索引计划波次并发奖励（见第 4 节）。
4. **城镇残留风险**：回城/切图时界面与场景对象切换早于部分引用清理，`GameManager` 与 `WaveManager` 的计划引用在切换窗口内可能短暂非空；而在城镇正常状态下（本机实测）两者均为空。因此**不能用“计划引用非空”作为允许展示的前提**，必须先卡 `GameArea == Combat`。

### 2.3 本地角色实测对照

在本机本地角色（`CharacterMode.Local`）上做了多轮只读采样：

- 战斗区中：`当前区域 = Combat`、`游戏状态 = Playing`、`ActiveMap 非空 = true`（且与 `WaveManager` 当前地图引用相同），`GameManager` 计划引用为空、`WaveManager` 计划引用为空、计划有效标志为 `false`。
- 回到城镇后：`当前区域 = Town`，两个计划引用仍为空、有效标志仍为 `false`。
- 另有一条静态路径解释了本地角色行为：`WaveManager` 上一个返回 `RunPlan` 的无参计划访问器（被多个本地波次方法调用）在 `有效标志为真` 且 `SaveSystem.CharacterMode == Local` 时返回装载的计划字段，否则返回 null。也就是说本地模式有一套自己的波次计划/遭遇池生成路径（`MapData` 的遭遇池数组字段，不走服务器下发的 `RunPlan`）。因此首版“掉落预览”页明确定位为**在线计划地图预览**。

### 2.4 正式生产门禁公式

只有下列条件**全部满足**时，才解析并展示计划波次；任一不满足即清空当前展示的计划内容并显示对应原因状态：

1. `GameArea == GameArea.Combat`（城镇与钓鱼区直接忽略，哪怕计划引用非空也不读）。
2. `GameState == GameState.Playing`（排除主菜单与登录/结算加载态）。
3. `SaveSystem` 的 `CharacterMode == CharacterMode.Online`（服务器计划仅在线下发；若后续维护者希望支持本地自定义计划预览，应另起独立规格，不与“在线掉落预览”混用门禁）。
4. `GameManager` 的本局计划引用 `gm_plan != 0`，且与 `WaveManager` 的计划引用字段值相等（同对象），且 `WaveManager` 的计划有效布尔字段原始字节为 `1`。
5. `GameManager.ActiveMap != 0` 且其原生对象指针（`m_CachedPtr`）非 0，且 `WaveManager` 的 `MapData` 类型实例字段值中至少有一个等于 `ActiveMap`（该类有多个 `MapData` 字段，修正本节原“唯一 `MapData` 字段”表述）。
6. `RunPlan.waves` 引用非 0，数组长度在 `1..=MAX_PLAN_WAVES`（建议规范上限取 `1000` 作为合理局波数保护；探针内部通用上限为 `100,000`）。
7. 地图标识一致：`RunPlan.mapId` 非空，且等于 `ActiveMap` 的原生资产名（第 1 节的无调用 SSO 提取值，做 ordinal 大小写敏感比较）。

> **第 7 条的在线容错说明**：地图完成键体系已证明以地图原生资产名为键，开局请求也把地图标识作为 `mapId` 发送给服务器，因此预期 `mapId` 就是 `ActiveMap` 原生资产名。但由于本机暂无在线角色未能实机读取非空 `RunPlan.mapId` 原文，首版实现建议将“`mapId` 等于 `ActiveMap` 原生资产名”做成显式检查：若不相等则门禁不放行并在界面提示“计划与当前关卡不一致”；上线首次在线核对时若证实 `mapId` 是另一套标识（而非资产名），再在规范修订中把第 7 条替换为经验证的对应关系，同时保留 `ActiveMap` 与 `WaveManager` 当前地图同对象检查。

**门禁不满足时的 UI 行为**：不解析 `waves` 内容，不沿用上一轮展示的数据；页面主体显示简短状态说明（如“当前在城镇，进入在线战斗关卡后显示掉落预览”或“计划加载中 / 正在切换关卡”），底部固定声明“尚未结算计划，以实际获得为准”。

**探针触发条件与生产门禁的差异说明**：`m12_probe.rs` 中的自动解析触发条件刻意放宽为 `Combat + Playing + gm_plan != 0`（不要求 `Online` 和 `gm_plan == wm_plan`），目的是万一在在线账号上运行时，即使 GM/WM 指针出现短暂差异也能把诊断值与计划内容打印出来。上表 1–7 条才是 M12a 生产实现必须采用的门禁。

## 3. 计划数据结构（字段名均未混淆）

下列类型的字段名全部是未混淆的英文名，实现时仍应按字段名在运行时类字段表中查找偏移并核对类型与 metadata 偏移（继承字段沿父类链），禁止把本文核对用的偏移硬编码进代码。

### 3.1 `RunPlan`（本局计划）

| 字段名 | 类型 | 预览用途 |
| --- | --- | --- |
| `runId` | `String` | 本局编号标识（只用于内存内一致性核对，界面可不显示） |
| `mapId` | `String` | 关卡标识（门禁第 7 条核对） |
| `dataVersion` | `String` | 数据版本标识（诊断参考） |
| `difficulty` | `String` | 计划难度名（服务器下发，预期为 `WorldDifficulty` 枚举常量名；用于展示难度标签，若与当前难度不一致由第 2.4 节地图与计划一致性兜底，不单独作为阻断条件以免重开瞬间误闪） |
| `playerLevel` | `Int32` | 计划对应玩家等级快照（展示参考） |
| `mythicTier` | `Int32` | 神话层数（`Mythic` 地图有效；展示“神话 N 层”时仅对 `ActiveMap.MapType == CombatMapType.Mythic` 显示） |
| `waves` | `RunWave[]` | 全部计划波次 |
| `worldBossEntries` | `WorldBossEntryState` | 世界首领入场次数状态引用（可空；首版预览可不展示，避免与世界首领剩余次数口径混淆） |
| `finds` | `RunFinds` | 加成对照结构（见下方说明，不参与预览计算） |
| `enemyHealthMultiplier` | `Double` | 怪物生命倍率（摘要展示可选） |
| `enemyDamageMultiplier` | `Double` | 怪物伤害倍率（摘要展示可选） |
| `initialSpawnDelay` | `Single` | 首波延迟秒数（Float；预览可忽略） |

**关于 `RunFinds`（重要防误判说明）**：`RunFinds` 含 5 个连续 `Single` 字段（`magicFind`、`goldFind`、`potionFind`、`materialFind`、`xpGain`）。静态追踪发现掉落代码中另有一处按 5 个连续浮点读取的结构，实为 `GameConfig` 下 `LootConfig` 对象里的随机装备词条向量配置字段，**不是 `RunPlan.finds`**。`RunPlan.finds` 在开局协程中用于和本地属性汇总做“服务器值 / 本地值”对照日志输出。由于波次奖励 `PlanItem` 与计划怪 `xp` 在服务器下发时已经物化完成，预览**不需要**也不应该再对 `PlanItem` 或 `PlanEnemy.xp` 乘 `RunFinds` 里的任何系数。

### 3.2 波次、掉落与词条类型

`RunWave`：

| 字段名 | 类型 | 说明 |
| --- | --- | --- |
| `wave` | `Int32` | 波次编号（整波结算按 1 基波号取用；首版显示第 `wave` 波并按数组顺序排列，不按 `wave` 重排，以免撕裂读时错位） |
| `type` | `String` | 波次类型字符串（展示原始值或空时省略；在线取值集合待首采确认） |
| `level` | `Int32` | 该波标称等级 |
| `enemies` | `PlanEnemy[]` | 怪物组数组（可为空数组或 null，需防御） |
| `loot` | `WaveLoot` | 该波奖励（可为 null，为 null 时该波奖励显示为无） |

`WaveLoot`：

| 字段名 | 类型 | 说明 |
| --- | --- | --- |
| `gold` | `Int32` | 计划金币数（`> 0` 时游戏生成一份该数量金币掉落） |
| `potionCharges` | `Int32` | 药水充能掉落次数（游戏按该整数次数循环调用充能掉落生成方法） |
| `items` | `PlanItem[]` | 物化物品条目数组（可为 null 或空数组） |

`PlanItem`（每件计划掉落的核心数据）：

| 字段名 | 类型 | 说明 |
| --- | --- | --- |
| `dropId` | `String` | 服务器掉落标识（映射到中间结构的服务器掉落 ID 字段；不是装备实例 `uid`） |
| `baseItemId` | `String` | 物品定义资源名（物品字典与物品目录的键；经物品查询方法解析为 `ItemData`） |
| `slot` | `String` | 部位字符串（预期为 `EquipSlotType` 常量名，见 4.4 节；在单件转换中未写入中间掉落结构） |
| `rarity` | `String` | 计划品质字符串（按大小写敏感枚举解析，见 4.2 节） |
| `itemLevel` | `Int32` | 物品等级（写入中间掉落结构的物品等级字段） |
| `ancient` | `Boolean` | 远古标志（写入中间掉落结构） |
| `blackMist` | `Boolean` | 黑雾标志（写入中间掉落结构） |
| `modifiers` | `PlanModifier[]` | 物化词条数组（转换为 `StatModifier[]`；null/空数组按无词条处理） |
| `sockets` | `Int32` | 孔位数（写入中间掉落结构的孔数字段） |
| `qty` | `Int32` | 固定数量/堆叠数（写入中间掉落结构的固定数量字段，**不是掉落次数**，见 4.3 节） |
| `chestGold` | `Int32` | 宝箱相关金币字段（在单件转换中未写入中间掉落结构，首版预览不在物品行重复加金币，避免与 `WaveLoot.gold` 口径混淆） |

`PlanModifier`：`stat`（`String`，`StatType` 常量名）、`type`（`String`，`ModifierType` 常量名）、`value`（`Single` 属性数值）。读取 `value` 时直接按 `f32` 保存，不要做加密解码（它本身就是明文浮点；转换成运行时词条时才加密包装）。

`PlanEnemy`：`enemyId`（`String`）、`count`（`Int32` 怪数）、`xp`（`Int64` 单只计划经验）、`row`（`Int32` 行号）、`isBoss`（`Boolean`）、`baseHealth`（`Int64` 基础生命）、`baseDamage`（`Int64` 基础伤害）。刷怪初始化把 `xp` 写进敌人的 `Enemy.PlannedXP`（未混淆字段名）字段。

## 4. 波次掉落结算链与展示过滤规则

以下结论来自对 `LootManager` 与 `GameManager` 相关方法的逐指令静态核对（方法名混淆且随版本变化，本文按职责与唯一签名定位，引用方实现时应先按签名在类型中定位方法并核对指令特征后再用于交叉验证，只读实现本身绝不调用它们）。

### 4.1 整波奖励生成入口

`LootManager` 上有一个实例方法，签名为 `实例方法 (Vector3, WaveLoot) -> Void`（波次奖励结算入口，按签名在 `LootManager` 上唯一）。它处理一份 `WaveLoot` 的顺序为：

1. **金币**：若 `WaveLoot.gold > 0`，调用内部金币掉落方法生成金币掉落（金币数值就是 `gold`）。
2. **药水充能**：循环 `potionCharges` 次（在 `0 <= i < potionCharges` 的计数循环条件下）调用无参药水充能掉落生成方法，每次生成充能相关的世界掉落。因此 `potionCharges` 是“生成几次药水充能掉落”，不是 `PlanItem` 列表里的一个物品。
3. **计划物品**：遍历 `WaveLoot.items` 数组，对非 null 元素逐个调用单件转换方法（见 4.2），仅把返回 `true` 的中间掉落结构加入一个 `List<PendingDrop>`（嵌套私有值类型）；循环结束后把该列表传给批量掉落生成方法。

**UI 对应结构**：每一波卡片顶部单独放一行“金币：X　药水充能掉落：Y 次”（X 或 Y 为 0 时不显示对应项），下方再列出 `items` 物品行。不要把 `gold` 或 `potionCharges` 折算进物品条数合计。

### 4.2 单件转换（决定物品是否出现、品质与词条取值）

`LootManager` 的单件转换方法签名唯一：`实例方法 (PlanItem, 嵌套值类型 PendingDrop&) -> Boolean`（嵌套值类型是 `LootManager` 的嵌套结构，含 `Item`、`Rarity`、`IsEquipment`、`ItemLevel`、`Modifiers`、`SocketCount`、`IsAncient`、`IsBlackMist`、`ServerDropId`、`InstanceId`、`FixedQuantity` 等字段，字段名均未混淆）。

转换步骤的精确映射如下：

1. **解析 `ItemData` 与跳过规则**：取 `SaveSystem` 单例，调用其上入参 `String`、返回 `ItemData` 的物品查询方法（内部按 `baseItemId` 查 `SaveSystem` 的 `Dictionary<string, ItemData>` 物品字典），随后做 Unity 对象有效性与原生指针非 0 检查。若 `baseItemId` 查不到或返回对象已销毁：
   - 游戏写一条警告日志并返回 `false`——**该物品在实际掉落中会被跳过，不会出现在掉地上**。
   - **预览规则**：`baseItemId` 为 null/空，或在 `SaveSystem` 物品字典中查不到对应 `ItemData`（或对象 `m_CachedPtr == 0`）时，该条目以置灰样式展示（名称显示原始 `baseItemId` 或“未识别物品”），标注“该物品 ID 当前无法解析，实际结算将被跳过”，**不计入本波有效掉落件数**。
   - **子类兼容注意**：`SaveSystem` 物品字典的值存在 `ItemData` 的派生类实例（本机实测物品字典有子类对象，共 701 个键值条目）。判断字典值对象是否为 `ItemData` 时，用 `object_class` 取实际类后沿 `parent` 链找 `ItemData` 声明的字段偏移来验证，**不要用运行时类指针与 `ItemData` 类指针做严格相等比较**。
2. **品质 `Rarity`**：调用 `LootManager` 上签名 `静态 (String) -> ItemRarity` 的品质解析方法。反汇编确认它调用 `Enum.TryParse<ItemRarity>` 且大小写忽略参数传 `0`（即**大小写敏感**）；解析失败时返回数值 `0` 的枚举值，即 `ItemRarity.Common`。
   - 查不到字典 `ItemData` 的条目已在第 1 步跳过；查到 `ItemData` 后，中间结构的 `Rarity` 取上述解析值。
   - 物品定义上的 `ItemData.Rarity`（偏移字段名 `Rarity`）只是**基础品质**（掉落物初始化方法会把它写为 `LootDrop` 的初始品质，但随后计划掉落的品质字段会由中间结构的 `Rarity` 覆盖/设定）。因此**预览品质一律显示解析后的 `PlanItem.rarity`**：当 `PlanItem.rarity` 与 `ItemRarity` 常量名精确匹配时用 `EnumCatalog::name_of(EnumKind::Rarity, value)` 得到的规范常量名展示；不匹配（发生回退）时展示“Common（原品质字符串未识别）”样式的提示。
3. **装备标记 `IsEquipment`**：中间结构的 `IsEquipment` 仅在 `ItemData.Type == ItemType.Equipment`（枚举数值 3）时为真。`RandomEquipment`（数值 4，随机装备/盲盒）在这一步 `IsEquipment` 为 `false`，后续由掉落物生成方法根据 `ItemData.Type`、词条数组、`ItemData` 其他枚举字段与 `ServerDropId` 分支生成。
   - 预览分类不要直接照搬 `IsEquipment` 二分；使用 `ItemCatalog::item_category(baseItemId)`（缺失时按 `ItemData.Type` 映射）区分装备、随机装备、宝石、符文、消耗品、材料等品类（对应 `ItemCategory`）。
4. **其余字段**：`ItemLevel ← itemLevel`、`IsAncient ← ancient`、`IsBlackMist ← blackMist`、`SocketCount ← sockets`、`ServerDropId ← dropId`、`FixedQuantity ← qty`（直接复制 `PlanItem.qty` 的 `Int32` 值）；`Modifiers` 由词条转换方法生成（见下）；`InstanceId` 在这一步保持 null（实例标识在掉落物实例化阶段才生成）。

### 4.3 数量 `qty` 与词条转换

- **`qty` 是数量而非件数**：批量掉落生成方法对中间列表逐项调用单件掉落生成方法（签名为 `实例方法 (Vector3, PendingDrop) -> Void` 的方法）；单件生成方法把中间结构的 `FixedQuantity` 低 4 字节直接写入 `LootDrop` 的一个 `Int32` 自动属性后备字段（随后调用的物品设置方法只写 `Item`、`Rarity` 基础品质、显示名与图标，不覆盖该数量字段）。也就是说，一个 `PlanItem` 数组元素产出一个掉落实体（只要没被跳过），其数量/堆叠量由 `qty` 决定。
  - **展示方式**：每行物品名右侧显示 `× qty`（`qty <= 1` 时可省略数量后缀）；统计“本波计划掉落条目数”按未被跳过的 `PlanItem` 条目数算，另外如需显示总件数/总堆叠量则汇总 `qty` 并标明口径。
- **词条转换**：`LootManager` 上签名为 `静态 (PlanModifier[]) -> StatModifier[]` 的方法逐个转换词条：
  - 对 `stat` 做大小写敏感的 `StatType` 解析，对 `type` 做大小写敏感的 `ModifierType` 解析（`ignoreCase` 均为 0）；输出变量预先清零，**解析失败时分别得到数值 0 的枚举常量**（`StatType` 数值 0 为 `Strength`，`ModifierType` 数值 0 为 `Flat`）。
  - `value` 原样作为 `StatModifier` 的数值。
  - **展示规则**：
    - 词条名称显示：若 `stat` 能精确匹配 `EnumCatalog`（`EnumKind::Stat`）中的常量名，用 `ItemCatalog::stat_name(stat, language)`（缺失回退原始 `stat`）；否则显示原始 `stat` 字符串并加警示图标“未识别的属性名（游戏内将回退为默认属性）”。
    - 词条类型标签：同理用 `EnumKind::ModifierKind` 常量名查 `ItemCatalog::enum_label`；不匹配时同样给警示提示。
    - 词条数值：直接显示 `PlanModifier.value`（按属性习惯格式化浮点，对非有限值 NaN/Inf 防御性显示原始异常标记，不 panic）。
    - 用于规则判定的词条数值与属性/类型编号按游戏真实回退结果构造（与实机掉落词条一致），但高亮详情里附上原始非法字符串说明，避免玩家误以为计划词条名真的合法。

### 4.4 `slot` 部位与枚举常量数值

- 本机 `enum_constants` 实测枚举值（数值供核对，代码中必须运行时解析，不写死）：
  - `ItemType` 从 **1** 起始：`Material=1`、`Consumable=2`、`Equipment=3`、`RandomEquipment=4`、`Rune=5`、`Gem=6`、`Commodity=7`（不是 0 起始）。
  - `EquipSlotType`：`None=0`、`Weapon=1`、`Helm=2`、`Chest=3`、`Pants=4`、`Boots=5`、`Belt=6`、`Ring=7`、`Necklace=8`、`Gloves=9`、`Shoulder=10`、`Back=11`、`Minion=12`。
  - `ItemRarity`：常量依次为 `Common`（数值 0，品质解析失败的回退值）、`Uncommon`、`Rare`、`Legendary`、`Divine`、`RuneSet`（除已核实的回退值 0 外，其余数值实现时经 `enum_constants` 或 `EnumCatalog` 取得，不写死）。
- `ItemData` 上未混淆的辅助字段可直接读取用于补齐展示与判定输入：`Type`（`ItemType`）、`Rarity`（基础品质 `ItemRarity`）、`MaxStackSize`（`Int32`）、`EquipSlot`（`EquipSlotType` 枚举值，定义默认部位）、`UsableClasses`（职业位掩码）、`AncientOf`（远古基底引用）。
- `PlanItem.slot` 在单件转换中未写入中间掉落结构，说明它是给后续装备盲盒部位选择/掉落源头使用的提示字段。预期 `slot` 字符串为 `EquipSlotType` 的常量名（`Minion` 对应仆从装备槽，`m11b` 已验证 `Minion` 槽规则判定依赖部位枚举值）：
  - 若 `EnumCatalog::value_of(EnumKind::EquipSlot, slot)` 返回 `Some(v)` 且 `slot != None`（数值 0），展示部位用 `ItemCatalog::enum_label(EnumKind::EquipSlot, slot, language)`（回退 `slot`），规则判定的 `equip_slot` 用 `v`。
  - 若 `slot` 为空或不是 `EquipSlotType` 有效常量名（例如为 `None`），则部位展示与 `equip_slot` 回退取 `ItemData.EquipSlot` 字段的枚举值（数值经 `EnumCatalog::name_of(EnumKind::EquipSlot, v)` 转常量名后查显示名），并标注部位以基础物品定义为准。
  - 此 `slot` 字符串格式因未获得在线非空样本，列为首采重点核对项（探针已内置“`slot` 命中 `EquipSlotType` 常量名的条目数”与去重集合打印，不打印物品名即可离线判断格式）。

## 5. 名称、图标、品质颜色与已启用规则高亮

### 5.1 名称、图标与品质色（全部复用现有目录与缓存，不触发重新提取）

- **物品名称**：`ItemCatalog::item_name(baseItemId, language)`（`ItemCatalog` 构建时已处理组合/远古名称链接，内部按所选语言 → `English` 回退）；返回 `None` 时回退显示原始 `baseItemId`。`ancient == true` 且目录名称未带远古前缀时可在名称旁加远古标签；`blackMist == true` 加黑雾标签。
- **图标**：图标提取器 `extract_icons_from_files` 以物品定义资产名（`ItemData` 资产名，即 `baseItemId`）为键写 `<图标缓存目录>/<baseItemId>.png`。预览页直接只读拼接 `<图标缓存目录>/<baseItemId>.png`：
  - 拼接路径前**必须先调用 `deskrawl-game/src/icons.rs` 的 `is_valid_icon_asset(baseItemId)`** 校验（拒绝路径分隔符与非法字符，防路径穿越）；校验不过或文件不存在时显示内置占位图。
  - 预览页**不触发**图标提取或写入图标缓存目录，图标提取由既有的启动/设置流程负责。
- **品质显示与颜色**：品质常量名取 4.2 节解析后的 `PlanItem.rarity` 对应枚举数值经 `EnumCatalog::name_of(EnumKind::Rarity, value)` 得到的规范常量名（不要直接用未解析的 `PlanItem.rarity` 原文去查表——若非标准大小写会查不到色，而游戏实际会回退 `Common`）。
  - 品质文字：`ItemCatalog::enum_label(EnumKind::Rarity, 常量名, language)`（回退常量名）。
  - 品质色：`blackMist == true` 时优先查 `rarity_color` 的黑雾配色键（`rarity_colors` 中的 `BlackMist` 键），取不到再回退品质常量名的 `rarity_color(品质常量名)`；颜色值为 `#rrggbb`，前端直接作为 CSS 颜色使用。`rarity_color` 返回 `None` 时用默认文本色。

### 5.2 已启用规则高亮（复用 M5 编译与三值判定，纯显示）

掉落预览高亮要回答的问题是：**“如果这件计划掉落进入背包，按当前已启用规则会得到什么判定结果？”** 为此直接复用 `deskrawl-core` 的纯函数接口，不自己重写条件匹配逻辑：

1. **输入规则集**：传入当前规则文档编译出的 `CompiledRuleSet`，只遍历 `rule_set.active()`（它已经过滤为 `enabled == true` 且 `RuleStatus::Valid` 的规则，保持文档顺序，跳过无效规则）。无需关心 `write_allowed()`。
2. **构造合成 `model::Slot`（纯内存临时对象，不进任何容器快照）**：
   - `index = 0`，`count = qty`，`uid = None`（**严禁把 `dropId` 当实例 `uid` 去注册表查实例**），`slot_locked = false`，`issues = Vec::new()`（`issues` 非空会让 `evaluate` 直接返回 Unknown）。
   - `item = Some(ItemDef)`：
     - `asset = Some(base_item_id.to_owned())`
     - `item_type` = `ItemData.Type` 的 `Int32` 值
     - `equip_slot` = 4.4 节确定的部位数值（`PlanItem.slot` 有效时用其解析值，否则用 `ItemData.EquipSlot`）
     - `base_rarity` = **解析后的计划品质数值**（不用 `ItemData.Rarity` 基础品质——因为无实例物品的品质分支读的是 `item.base_rarity`）
     - `class_mask` = `ItemData.UsableClasses` 的 `Int32` 值
     - `max_stack` = `ItemData.MaxStackSize` 的 `Int32` 值
   - `instance`（`InstanceState`）：
     - 当物品需要按装备实例评估（`ItemData.Type == ItemType.Equipment`，或 `modifiers` 非空，或 `itemLevel > 0` 且 `AncientOf` 非空等装备特征）时，用 `InstanceState::Present(Instance { item_level: itemLevel, rarity: 解析后品质数值, locked: false, affixes, upgrade_level: None, is_ancient: Some(ancient), is_black_mist: Some(blackMist) })`。
     - 其他可堆叠非装备物品用 `InstanceState::None`（与真实背包里无 `uid` 物品的 `InstanceState` 完全一致，`eval` 在无实例分支会自动用 `item.base_rarity` 判定品质——上面已把 `base_rarity` 也设为计划品质，所以两条分支品质判定结果一致）。
     - `affixes: Vec<Affix>` 每项为 `Affix { stat: 解析或回退后的 StatType 数值, kind: 解析或回退后的 ModifierType 数值, value: Some(value) }`（数值即 4.3 节规则；`EnumCatalog::value_of` 做名称到数值转换时若失败则用该枚举类型数值为 0 的常量值）。
3. **逐条评估与合并**：对 `active()` 产出的每条 `(entry, rule)` 调 `eval::evaluate(rule, ContainerKind::Inventory, &slot)` 得到 `Evaluation`，再调 `eval::combine(evaluations.iter().map(|e| &e.verdict))` 得到 `(Outcome, decider_index)`。
   - 容器上下文传 `ContainerKind::Inventory`（对应“进入背包时”语义）：若某规则配置了 `containers` 限定且不含背包，`evaluate` 内部容器条件会按背包上下文判 False；界面说明文案需写明“规则高亮按物品进入背包时判定”。
4. **高亮展示与动作隔离**：只使用合并后的 `Outcome`（`Match` / `Unknown` / `NoMatch`）决定行边框/角标高亮；悬停提示可列出命中或未知的规则 `entry.name` 与 `Evaluation` 中的原因说明（`reasons` / `checks`）。`entry.action` 仅可用于显示动作类型标签文本（例如“命中：保留”类静态说明），**绝不传递给托管执行器或 M7 写入路径**，`write_allowed` 与本页无关。

## 6. 波次经验期望（与 M12b 刷图推荐共用结论）

- 计划怪的 `PlanEnemy.xp` 是已经物化的单只经验：刷怪初始化写入 `Enemy.PlannedXP`，击杀经验入账分支对 `PlannedXP > 0` 的怪物**直接发放 `PlannedXP`**，不乘 `XPGain`、不乘难度/地图经验倍率、不做等级差衰减。
- 因此一组 `PlanEnemy` 的经验期望就是 `count * xp`（注意 `count` 为 `Int32`、`xp` 为 `Int64`，乘法先转 `i64`/`i128` 防溢出；若 `count <= 0` 按 0 计并记数据异常提示），一波的经验期望为 `Σ(count * xp)`。
- 可在每波折叠面板或波次行尾显示“怪物组数 N，计划经验约 E”（汇总 `waves` 时给出全图计划总经验 E_total，供玩家直观比较各图收益；刷图推荐的单位时间经验排序属 M12b 范围，不在 M12a 页签内做推荐排序）。
- `PlanEnemy.enemyId`、`baseHealth`、`baseDamage`、`isBoss` 可用于在波次详情折叠区显示怪物名称（敌人名称不在 `ItemCatalog` 中，首版如缺本地化表可直接不展示 `enemyId` 原文或仅在调试详情显示原始 `enemyId`，避免把内部 ID 当本地化名称；首版建议只显示怪数合计与首领组标记，保持界面干净）。

## 7. 复制前后一致性重读（防撕裂规范）

外部进程通过 `ReadProcessMemory` 跨进程读取时，游戏主线程可能在两次读取之间改写计划或波次字段（例如换波、重开下一局、回城清引用）。为保证界面绝不展示“半新半旧”拼出来的波次数据，M12a 采集器必须做完整的**前后一致性重读**：

1. **读取记录装饰器**：参照 `crates/deskrawl-game/src/snapshot.rs` 内部已有的 `Recorder`（一个实现 `MemoryReader` trait 的装饰器，透明转发底层进程读取并把每次 `(地址, 返回字节)` 记录下来）在 M12a 的只读采集模块中实现同等机制（现有 `Recorder` 是模块私有结构，可在 `snapshot.rs` 将其提升为 `pub(crate)` 复用，或在 M12a 模块内写等价的 60 行内小装饰器）。装饰器覆盖 `GameProcess` 后，解析器代码完全无感知地只调 `MemoryReader` 接口读内存。
2. **记录范围必须包含字符串内容**：所有读取（包括 `ReadProcessMemory` 直接读字符串字节的路径——注意如果字符串读取绕过了装饰器就没记录到，所以计划解析里的**全部**内存读取都必须走该装饰器接口，包括托管 UTF-16 字符串的“长度字段 + 字符数组区”两段读取、对象头类指针、数组长度与指针元素区、各对象字段区）。
3. **解析完成后统一重读比对**：第一遍解析出完整计划结构后，立即用底层真实进程读取按记录清单逐段重读并与首次返回的字节比较：
   - 任一字节区间不一致，丢弃本轮结果并整体重读（最多重试 3 次，每次间隔几十毫秒即可）；3 次仍不一致则返回“关卡数据正在变化，下次刷新重试”，UI 保持空白或上次已确认的完整结果并标注更新时间（更保守的做法是不保留跨局旧数据，显示“读取中”）。首版建议：**若连续重试失败或 `RunPlan` 指针变了，直接显示状态提示而不显示旧计划**，彻底杜绝把上一局计划错当当前局展示。
4. **结构级前后复核（与字节重读互补）**：字节重读通过后，再单独读一次以下指针与枚举并确认与本轮开始时完全相同：`GameArea`、`GameState`、`CharacterMode`、`GameManager` 计划引用、`WaveManager` 计划引用与有效标志、`ActiveMap` 引用、`RunPlan.waves` 引用及数组长度。任何一个变化即视同不一致重读。
5. **防御性输入校验（配合 `Recorder` 之外的内存边界安全）**：
   - 所有引用指针先检查非 0 且对齐合理（通常 8 字节对齐），再读类指针验证对象头合法；所有数组长度与字符串长度先限幅再分配缓冲区（单字符串码元长度上限建议 ≤512，波次数组 ≤1000，单波 `items`/`enemies` 与物品 `modifiers` 数组 ≤100,000 且超限报错重读，防止把越界垃圾长度当数组长度分配大内存）。
   - 布尔字段要求原始字节只能是 0 或 1；读到其他字节值视为读取撕裂，触发本轮重读（不要在校验前用 `!= 0` 吞掉脏字节）。
   - 类兼容性校验用 `object_class` + 沿 `parent` 链核对 metadata 类 token 与字段偏移（兼容派生类对象），未混淆字段优先按字段名查偏移，禁止把某台机器某次运行的偏移写死。

## 8. 2 秒刷新、生命周期与只读隔离边界

- **刷新循环**：进入“掉落预览”页签时启动一个周期任务，每 2 秒触发一次采集。上一轮采集未完成时跳过本次 tick（不并发叠加多个读取任务）；连续失败不弹窗打断游戏，只在页内显示最近一次错误与自动重试状态。切换离开页签、关闭窗口或连接断开时，立即取消定时器并丢弃内存中的计划缓存与 UI 列表数据。
- **不留本地存档**：M12a 的计划快照与高亮结果**只驻留内存**用于当前界面渲染，不写入 `<数据目录>` 下的任何历史文件、JSON 存档或日志文件（与 M12b 明确允许的刷图效率校准文件 `<数据目录>\runtime\map_efficiency.json` 严格区分；也不写游戏目录或存档目录）。探针 `m12_probe.rs` 默认也只打印到控制台，预研临时重定向文件放在不提交的 `target/` 下。
- **纯只读隔离验收口径**：
  - 只以 `0x1010`（`PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`）打开游戏进程，绝不请求 `PROCESS_VM_WRITE`、`PROCESS_VM_OPERATION`、`PROCESS_CREATE_THREAD` 等权限；代码路径不引用任何写内存、分配远程内存、创建远程线程或句柄注入函数。
  - 不调用任何游戏函数（包括 `Object.GetName`、属性汇总虚方法、`LootManager` 解析方法、`SaveSystem` 查询方法），不模拟键鼠输入，不修改存档、注册表或配置文件。
  - 不访问网络、不做任何上报（D-010）；M12a 除读取现有磁盘图标 PNG 与内存中的 `ItemCatalog`/`EnumCatalog`/`CompiledRuleSet` 外，只读游戏进程内存。
  - 可在隔离测试中用模拟 `MemoryReader`（喂入合成的 `RunPlan`/`RunWave`/`PlanItem` 字节与注入中途字节变化）验证：门禁 1–7 条逐条拦截、城镇残留不显示、重读发现不一致触发重试、超过重试次数报错且不输出半截数据、`slot`/`rarity`/`stat` 回退分支、`baseItemId` 未命中跳过、规则高亮与 M5 `preview` 对同字段 `Slot` 的判定结果一致。

## 9. 实机验证覆盖与限制

### 9.1 已实机验证

- 探针以 `0x1010` 只读权限打开运行中的游戏成功，游戏目录核对通过；所有 section 连续多轮运行零报错、零写入、零网络调用。
- `GameArea`（`Combat`/`Town`）、`GameState`（`Playing`）、`ActiveMap` 非空且与 `WaveManager` 当前地图引用一致、角色模式 `CharacterMode`（本机为 `Local`）均按第 2.1 节类型定位稳定读到。
- 本地角色进入普通战斗关卡时，`GameManager` 计划引用、`WaveManager` 计划引用与计划有效标志均为空/假（多轮一致），门禁正确地不放行；回城后同样不放行。
- `SaveSystem` 物品字典含 701 个条目（资产名集合 701 个），其中含 `ItemData` 子类实例，字段沿父类链查找偏移方案验证通过。
- `ItemType`（1 起始）与 `EquipSlotType`（13 个常量，含 `Minion=12`）枚举常量数值经 `enum_constants` 核对；`StatType`、`ModifierType` 等词条枚举可通过 `EnumCatalog` 转换。
- 地图原生名纯只读 SSO 提取经全量 `MapData[]` 验证 81/81 名称合法且互异、77 个非空 `Prerequisite` 的名称 100% 落在该地图名集合内（方法可靠、无需调 `GetName`）。

### 9.2 未实机覆盖与首采补验清单

由于本机测试角色只有本地角色（`Local`），用户确认没有可直接切换的在线角色进图采样，以下项目已完成**指令级静态闭环**，但**在线非空 `RunPlan` 的实机字段样本尚未采集**（首版规范与实现时应把这部分标为“静态已证、在线待首采核对”）：

1. 在线战斗区中 `GameManager` 计划引用与 `WaveManager` 计划引用是否在整个波次期间始终同对象、有效布尔标志是否恒为 `1`。门禁按“不同对象或有效标志为假即不放行”设计，即使切换瞬间存在短暂差异也只会短暂显示状态提示，不会展示错误计划。
2. `RunPlan.mapId` 与 `ActiveMap` 原生资产名的逐字相等关系（第 2.4 节第 7 条已给出不相等时的处理策略）。
3. `RunWave.wave` 是否严格构成 `1..=N`（探针在门禁放行时会自动打印 `波号严格 1..=N` 布尔值）、`RunWave.type` 的字符串取值集合。
4. `PlanItem` 各字符串的真实形态与质量：`slot` 是否 100% 为 `EquipSlotType` 常量名、`rarity` 是否均为 `ItemRarity` 精确常量名（探针同时打印 `PlanItem.rarity` 与 `ItemData.Rarity` 不一致条目数以证明计划品质与基础品质分离）、`baseItemId` 在物品字典的命中率、`dropId` 非空与去重情况（探针已内置统计）。
5. `PlanModifier.stat` 与 `type` 是否有未命中枚举的字符串（探针内置未知 `Stat` 词条数与未知 `ModifierType` 词条数统计，不含词条名原文输出，符合最小观察原则）。

维护者日后若有在线角色可进任意一张普通在线战斗图，只需保持角色在图中并运行一次 `m12_probe`，即可从控制台拿到第 1–5 项的全部核对数据（门禁诊断行、两次完整快照指纹一致性布尔值、`mapId` 匹配布尔值及上述命中率统计），无需重新写代码。届时若全部符合预期，只需在本文 9.1 补充在线核对记录即可进入或继续 M12a 规范定稿。

## 10. 参考资料

- `docs/m11-m14-plan.md`（M12a 功能与预研要求）、`docs/managed-spike.md`（M8 托管预研与在线计划/循环背景、体例约束）、`docs/m12b-spike.md`（原生名称 SSO 提取、完成键与 `HashSet<string>` 布局、经验公式与 `ObscuredInt`/`ObscuredLong` 解码细节）。
- `docs/clean-room.md`、`docs/privacy.md`、`docs/decisions.md`（D-003、D-004、D-009、D-010 等）。
- 仓库接口：`crates/deskrawl-core/src/item_catalog.rs`（`ItemCatalog` 名称/枚举/品质色/品类查询与 `ItemCategory`）、`crates/deskrawl-core/src/catalog.rs`（`EnumCatalog` 与 `EnumKind`）、`crates/deskrawl-core/src/compile.rs`（`CompiledRuleSet::active`）、`crates/deskrawl-core/src/eval.rs`（`evaluate`、`combine`、`Verdict`）、`crates/deskrawl-core/src/preview.rs`（M5 快照预览合并口径）、`crates/deskrawl-core/src/model.rs`（`Slot`/`ItemDef`/`Instance`/`Affix`）、`crates/deskrawl-game/src/snapshot.rs`（`Recorder` 记录装饰器模式）、`crates/deskrawl-game/src/icons.rs`（`is_valid_icon_asset` 与 `{asset}.png` 缓存格式）、`crates/deskrawl-game/src/obscured.rs`（加密数值解码，本页 `PlanItem` 不需要解码但其他模块可用）。
- IL2CPP 运行时公开资料（对象头类指针、父类链、字段偏移元数据、托管 UTF-16 字符串布局、数组长度与元素布局）；Unity 6 原生对象短字符串内联（SSO）名称缓冲布局（经本机 81 张地图资产只读验证）。
