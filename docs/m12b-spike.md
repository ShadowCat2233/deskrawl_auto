# M12b 技术预研：累计掉落统计与刷图推荐（只读路径）

本文记录 M12b 预研的结论，对应 `docs/m11-m14-plan.md` 的 M12b 与路线图 M12 验收口径。回答四个问题：

1. 角色等级、当前经验、升级所需经验与经验/掉落加成如何只读取得，公式如何在外部复算；
2. 关卡前置解锁进度（含当前难度、神话层数、试玩版与限时不可用标志的区分）如何只读重算；
3. 入场材料需求如何按当前难度过滤，精确的持有余额如何读取（与剩余可携带空间的区别）；
4. 可选的游戏处置日志放在哪里、能提供什么、为什么不能拿它做精确掉落计数；累计掉落统计与刷图效率推荐应如何用只读快照建模。

按 `docs/clean-room.md`、`docs/privacy.md` 与 D-009，本文不含游戏文本、字符串字面量或存档内容，不含地址、偏移与元数据 token，只出现未混淆的类型名、字段名、枚举常量名与函数签名。混淆的方法名与字段名按职责或签名描述。键格式中的分隔标记不在本文抄录字面量原文，实施时从对应键格式化方法的字符串字面量引用槽取得。

## 0. 结论

- **等级与经验可以稳定只读取得并交叉核对**：`PlayerData` 单例的 `Level`（`ObscuredInt`）与 `CurrentXP`（`ObscuredLong`）在城镇与战斗中都由战斗实体 `Player` 同步更新；仓库 `crates/deskrawl-game/src/obscured.rs` 已有的 `decode_int` 与 `decode_long` 可直接解码。战斗中另有 `Player`（经 `GameManager` 的玩家战斗控制器引用取得）继承自 `Character` 的等级字段（`ObscuredInt`）与 `CurrentXP` 可交叉验证。
- **升级经验公式与几何插值已核对到指令级**：每级所需经验只依赖 `GameConfig` 上的 7 个明文字段，纯只读重算与游戏静态公式一致（实机 Level 1、Level 5 等重算结果与参数代入完全一致）。普通非计划怪的击杀经验公式也已核对到指令级；**在线计划怪的 `PlanEnemy.xp` 是已经物化的最终经验**，入账时直接发放、不再乘任何经验加成或地图倍率——这是在线关卡刷图经验期望最干净、最精确的口径。
- **前置解锁有独立的精确完成键集合与键格式**：`SaveSystem` 静态区维护三个 `HashSet<string>`，其中承担“已完成地图”语义的集合可由签名与方法调用关系唯一识别（不依赖偏移）。普通（`Normal`）难度使用地图资产原键，其他难度使用带难度标记的派生键。前置判定对战斗地图节点查“当前难度精确完成”，对城镇/钓鱼节点查“任意难度完成”；`IsDemo`/`IsLockedInDemo`、`IsUnavailable` 与时间窗可用性、Mythic 最低难度门槛是各自独立的检查，不能混为一道前置。
- **纯只读进程无法调用 `Object.GetName`，但地图资产键可以无损取得**：`GameAreaManager` 末尾的全地图 `MapData[]` 数组覆盖本机全部 81 张地图；原生对象名称字段（短字符串内联编码）可直接只读提取，经“全部地图名互异且非空、所有非空前置地图的名称都落在该集合内”自洽校验定位，无需调用任何游戏函数。
- **入场材料余额必须与剩余可携带空间区分**：`Inventory` 上同时存在格子数组、数量字典、精确持有量查询与“还能装多少”的空间计算。统一精确余额口径是：`ItemData.Type == ItemType.Material` 时读数量字典的值（没有条目为 0），其余类型遍历格子数组累加 `InventorySlot.Count`。只把字典当全部物品余额会错算非材料物品（实机字典中同时存在非材料键，而游戏统一余额方法对非材料只按格求和）；只按格求和会漏掉材料（实机背包全空时材料字典仍有大量余额）。
- **可选游戏处置日志只有已格式化文本，不能用于精确计数**：日志是一个纯静态类中的静态 `List<条目>`（容量上限 1000，超出后移除最旧项）。条目只含文本字符串、`Color`、`NotificationCategory` 枚举与本地 `DateTime` 时间戳，没有 `ItemData`、没有 `uid`、没有结构化数量。其中 `ItemAcquired`、`ItemDisposed`、`ItemLost` 类别可作为“发生过拾取/处置”的可选展示提示，**精确累计掉落必须以多容器快照基线 + `ItemUid` 去重 + 总量差分为主**。
- **累计掉落与刷图推荐都能纯只读实现**：全程只需 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`，不调用游戏方法、不注入、不模拟输入、不修改存档；校准数据（各图实测通关耗时等）属于助手自身运行数据，按 `privacy.md` 保存在 `<数据目录>\runtime\` 下，不入库、不上传（D-009、D-010）。

## 1. 方法与工具

- **静态分析**：沿用 M7/M8 的 `write_probe`（`disasm`、`calls`、`callers`）与 `dump`（带 `--methods` 导出枚举常量、字段偏移与方法签名）做反汇编与调用关系核对。枚举常量数值一律以 `enum_constants` 实际导出值核对（例如 `ItemType` 不是从 0 起始）。
- **只读实机探针**：`crates/deskrawl-game/examples/m12_probe.rs`（本轮新增，随文档入库）：

  ```text
  cargo run -p deskrawl-game --example m12_probe -- [--game <游戏目录>] [--pid <PID>]
  ```

  只以只读权限打开进程，打印区域/状态/计划门禁、`PlayerData` 与战斗实体 `Player` 解码交叉核对、`GameConfig` 经验参数与升级经验重算、材料字典与格子求和对比、完成键集合与前置解锁重算、入场材料足额统计、处置日志条数与按类别计数。**控制台不打印地图名、物品键名、掉落编号或日志正文**，只输出计数、分布与数值。
- **运行时类与字段定位规则**：单例类按类型信息引用槽定位（核对类名、命名空间、token 与字段偏移）；已有对象指针的实例类型直接读对象头的类指针并按 metadata 核对（`GameConfig`、`WaveManager` 等字段目标类型不保证有独立初始化完成的类型信息引用槽，这是本轮实测踩到的坑）。继承字段（如 `Player` 继承自 `Character` 的 `ObscuredInt` 等级字段）的运行时字段偏移沿父类链查找并与声明类的 metadata 偏移核对。
- **实机覆盖情况**：本轮在城镇与本地角色战斗区均做了只读采样。期间观察到本地角色的等级与经验实时增长、材料字典总额变化、静态完成键集合从空变为非空、前置解锁重算随之变化、处置日志列表实时增长并扩容。在线角色非空 `RunPlan` 与对应完成键的采样见 `m12a-spike.md` 与本文第 8 节限制说明。

## 2. 角色等级、经验与加成

### 2.1 等级与当前经验

`PlayerData` 是带自类型静态字段的 `MonoBehaviour` 单例（仓库 `character.rs` 已有定位方法），关键实例字段均为未混淆名：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `PlayerData.Level` | `ObscuredInt` | 当前角色等级（结构体 16 字节：`hash` Int32、`hiddenValue` Int32、`currentCryptoKey` Int32、`fakeValue` Int32；`decode_int` 解码前三个值并校验哈希） |
| `PlayerData.CurrentXP` | `ObscuredLong` | 当前等级内已累计经验（结构体 32 字节：`hash` Int32、填充 4 字节、`hiddenValue` Int64、`currentCryptoKey` Int64、`fakeValue` Int64；`decode_long` 读 `hash` 与偏移 8、16 处的两个 64 位值） |

- `ObscuredLong` 的对齐方式决定了它的真实字节布局：不能把 32 字节当成 4 个连续 `u64` 或按 `ObscuredInt` 的 16 字节布局处理。`obscured.rs` 中的 `decode_long(hash, hidden, key)` 参数顺序为 `hash`（偏移 0 的 4 字节）、`hidden`（偏移 8 的 8 字节）、`key`（偏移 16 的 8 字节）。
- 同步方向：战斗实体 `Player` 的经验入账方法在更新自身经验后调用同步方法，把 `Player` 的等级重新编码写入 `PlayerData.Level`，并把 `Player.CurrentXP` 的 32 字节原样复制到 `PlayerData.CurrentXP`（同时同步生命与法力并置存档脏标记）。因此外部只读 `PlayerData` 即可同时覆盖城镇与战斗状态；战斗中可再读 `GameManager` 的 `PlayerCombatController` 引用 → `PlayerCombatController.Player` 引用 → `Character` 的等级字段（`ObscuredInt`，沿父类链定位）与 `Player.CurrentXP`（`ObscuredLong`）交叉核对。
- 存档系统单例（`SaveSystem`）的 `CharacterMode` 字段（枚举 `Local`/`Online`）标识当前是本地还是在线角色。本地与在线角色都走同一套 `PlayerData` 同步。

### 2.2 升级所需经验（纯只读重算）

升级曲线完全由 `GameConfig`（`GameManager.Config` 引用字段）上的明文字段决定，不需要调用 `Player` 的静态公式方法（外部只读也不能调用）：

| `GameConfig` 字段 | 类型 | 用途 |
| --- | --- | --- |
| `MobsToLevelAtLevel1` | Int32 | 等级 1 节点怪数 `L1` |
| `MobsToLevelAtLevel5` | Int32 | 等级 5 节点怪数 `L5` |
| `MobsToLevelAtLevel15` | Int32 | 等级 15 节点怪数 `L15` |
| `MobsToLevelAtLevel50` | Int32 | 等级 50 节点怪数 `L50` |
| `MobsToLevelAtMaxLevel` | Int32 | 满级节点怪数 `Lmax` |
| `MaxPlayerLevel` | Int32 | 角色满级 `MaxLevel`（本机为 70，代码中应运行时读取） |
| `XpPerBaseHealth` | Single | 单怪基础经验系数 `b`（本机为 1.0） |
| `XpPerLevelScale` | Single | 单怪经验随等级线性缩放系数 `s`（本机为 0.1） |
| `XpZeroUnderLevel` | Int32 | 非计划怪等级差衰减窗口 `Z` |

游戏内有一个静态公式辅助方法（双参数 `double` 端点加 `double` 插值参数，返回 `double`）计算指数插值：

```text
interp(a, b, t) = a * Pow(b / a, Clamp(t, 0.0, 1.0))      （全部为 double 运算）
```

分段怪数系数 `mobsFactor(level)`（double）先把 `level` 钳到 `[1, max(2, MaxLevel)]`：

| 区间 | 插值端点 | 参数 `t`（double 运算） |
| --- | --- | --- |
| `[1, 5]` | `L1` 到 `L5` | `(level - 1) * 0.25` |
| `(5, 15]` | `L5` 到 `L15` | `(level - 5) / 10.0` |
| `(15, 50]` | `L15` 到 `L50` | `(level - 15) / 35.0` |
| `(50, max(2, MaxLevel)]` | `L50` 到 `Lmax` | `(level - 50) / (max(2, MaxLevel) - 50.0)` |

单怪基准经验 `baseXp(level)`（返回 Int64）注意混合精度顺序，顺序错了在边界等级会差 1：

```text
scale_f32  = (float)(level - 1) * XpPerLevelScale        // float 乘法后再转 double
base_f32   = XpPerBaseHealth * 100.0f                    // float 乘法（100.0f 为常量，即参考怪基础生命）
value      = (double)base_f32 * (1.0 + (double)scale_f32) // double 乘法
baseXp     = (Int64) Max(1.0, RoundToEven(value))        // 银行家舍入（MidpointRounding.ToEven）
```

每级升级所需经验 `xpToNext(level)`（返回 Int64）：

```text
若 level >= MaxLevel：返回 0
否则：返回 (Int64) Max(1.0, RoundToEven((double)baseXp(level) * mobsFactor(level)))
```

实机核对：本机 `L1..Lmax` 节点为 `[2, 35, 900, 20000, 50000]`，`b = 1`、`s = 0.1` 时，重算得到 `baseXp` 在 1/5/15/50 级分别为 100/140/240/590，`xpToNext(1) = 200`、`xpToNext(2) = 450`、`xpToNext(5) = 4900`，与手算代入一致。

满级后的巅峰（Paragon）经验走另一条静态路径：`MaxPlayerLevel` 之后普通经验清零、溢出经验交给静态巅峰经验类处理；巅峰升级所需经验按 `GameConfig.ParagonMobsToLevelKnots`（`Vector2Int[]` 节点数组）做**线性插值**，末节点之后按 `ParagonMobsGrowthPastLastKnot`（Int32）线性递增，再乘 `baseXp(MaxLevel)`。M12b 首版刷图推荐若只做普通等级经验期望可暂不展开巅峰段，达到满级时把普通升级经验标为 0/已满级即可。

### 2.3 击杀经验入账规则（决定刷图经验期望怎么算）

`GameManager` 的敌人死亡处理方法（由 `Enemy` 死亡回调调用，处理结束后调用 `WaveManager` 击杀回调、玩家经验入账方法、仆从经验与结算联动，并弹出经验飘字）决定了经验怎么发：

- **一次性标志**：`Enemy` 上紧跟在 `PlannedXP`（Int64 实例字段）后面的布尔字段是“经验已发放”标志。进入处理时若该标志已为真则不再发经验，处理时将其置为 1。只读统计击杀期望不需要逐怪追踪它（因为每局计划是静态的），但做“实时已入账经验差分”时要明白 `CurrentXP` 差分与击杀时机同步。
- **计划怪分支（`Enemy.PlannedXP > 0`）**：直接把 `PlannedXP` 作为入账经验，同时累加进 `GameManager` 的一个 Int64 计划经验统计字段；**此分支不乘 `XPGain`、不乘地图经验倍率、不做等级差衰减**。刷怪初始化把 `PlanEnemy.xp` 写进刷怪条目的 `PlannedXP`，因此**一只计划怪的经验就是 `PlanEnemy.xp`，一组 `count` 只的总经验就是 `count * xp`**。
- **非计划怪分支（`PlannedXP <= 0`）**：指令级公式如下（注意每次乘法所在的精度类型）：

  ```text
  hp           = 解码 Enemy 的 Character.BaseMaxHealth（ObscuredLong）
  enemyLevel   = 解码 Enemy 的 Character 等级字段（ObscuredInt）
  playerLevel  = 解码 玩家实体 Player 的 Character 等级字段（ObscuredInt）

  rawBase = (double)hp * (double)(float)XpPerBaseHealth
            * (1.0 + (double)((float)(enemyLevel - 1) * (float)XpPerLevelScale))
  baseInt = (Int64) Max(1.0, RoundToEven(rawBase))          // 先取整并钳到 >=1，再转 float

  levelFactor = Clamp( (float)(XpZeroUnderLevel + enemyLevel - playerLevel)
                       / (float)XpZeroUnderLevel, 0.0f, 1.0f )   // float 除法

  xpMult      = float(玩家总 XPGain 加成)                     // 游戏内经汇总后转 Single
  mapMult     = ActiveMap 的地图经验倍率方法(mythicTier)       // mythicTier 取 WaveManager 当前层数字段

  xp = (Int64) Max(1.0, RoundToEven(
           (double)( (float)baseInt * levelFactor * (1.0f + xpMult) * mapMult )))  // 前四步全是 float 乘法
  ```

- **地图经验倍率（`MapData` 上返回 `Single` 的倍率方法）**：
  - 基础值取当前难度配置档 `DifficultyTierConfig` 的 `ExpMultiplier`（查找失败/为 null 时回退 `1.0f`）。
  - 若 `MapData.MapType == CombatMapType.Mythic`（枚举值 1，另注意 `MapData` 本身不直接叫 `Mythic` 的字段，按 `MapType` 字段识别），再加 `float(Clamp(mythicTier, 0, 100)) * MapData.MythicExpBonusPerTier`（float 乘法后 float 加法）。
  - 当前难度配置档的查找方式：在 `GameConfig.DifficultyTiers`（`DifficultyTierConfig[]`）数组中找第一个 `Difficulty` 字段等于当前选中难度的元素（跳过 null 元素，找不到返回 null）。当前选中难度位于唯一满足以下结构特征的静态类的静态区：该类静态偏移 0 与偏移 4 是两个 `WorldDifficulty` 静态字段、偏移 8 是 `Nullable<WorldDifficulty>` 静态字段；读取偏移 0 处的 `WorldDifficulty`（偏移 4 是另一个用途的后备字段，不要读错）。枚举常量名经 `enum_constants` 取得（`Normal=0, Nightmare=1, Inferno1=2`）。
- **玩家 `XPGain` 加成的外部只读限制**：游戏先调用 `Player` 上一个以 `StatType` 为参数的虚方法取得基础值，再调用一个静态汇总方法（签名为 `static double (StatType, double)`，语义是 `Max(第一个静态汇总值(StatType), 第二个参数下限)`）。纯外部只读**不能调用虚方法与静态汇总方法**；`Player` 上还有十余个 `Dictionary<StatType, ObscuredDouble>` 字段分别对应不同来源，直接挑某一个会漏算或重复。因此：
  - 在线计划地图的刷图经验期望直接汇总 `Σ(PlanEnemy.count * PlanEnemy.xp)`（外加击杀可能触发的少量非计划补充项时按实际观察修正），**完全不需要 `XPGain` 汇总值**；
  - 非计划地图若要在推荐中估算经验，把 `XPGain` 作为可配置/可校准的经验加成参数（默认 0，并在界面注明“未计入角色经验加成汇总”），其余因子（`BaseMaxHealth`、敌人等级、玩家等级、`XpPerBaseHealth`、`XpPerLevelScale`、`XpZeroUnderLevel`、`ExpMultiplier`、`MythicExpBonusPerTier`）全部可纯只读取得。

## 3. 关卡前置解锁进度

### 3.1 完成键集合的只读识别与键格式

`SaveSystem` 静态区有三个 `HashSet<string>` 静态字段（以及一个 `Dictionary<string, Single>`）。不依赖混淆字段名或偏移的识别方法：

1. 在 `SaveSystem` 的静态方法中找到**唯一**的签名为 `static string (string, WorldDifficulty)` 的方法——这是**完成键格式化方法**：参数难度为 `WorldDifficulty.Normal` 时直接返回原键字符串；否则返回格式 `原键 + 难度分隔标记 + 难度枚举名`（`WorldDifficulty.ToString()`，即 `Nightmare`、`Inferno1` 等枚举常量名）。难度分隔标记字面量可从该方法的字符串字面量引用槽解析取得（也可在实机非空集合中按“非普通难度后缀”形态交叉核对）。
2. 在 `SaveSystem` 静态方法中找 `static bool (string, WorldDifficulty)` 且方法体直接调用上述键格式化方法的精确完成查询方法。实现期复核注记：本版本有两个函数体长度相同的同签名静态方法，但它们**读取的是两个不同的静态 `HashSet<string>` 字段**（一个读第一个集合即已访问集合，另一个读第二个集合即完成集合），因此不能凭“调用键格式化方法的同签名方法”的并集直接定位。正确组合是：用第 3 点带难度分隔标记字面量的 `bool (string)` 任意难度完成查询方法锁定的集合偏移（本机为第二个 `HashSet<string>`），再核对至少一个调用键格式化方法的 `bool (string, WorldDifficulty)` 精确查询方法也读取该同一偏移。三个集合分别对应已访问、已完成、已解锁交互对象；实机核对中前两个集合里的键能分别命中全地图名集合、随游玩进度增长，第三个命中 0 个。另外，键格式化方法同时引用复合格式字符串字面量与纯分隔标记字面量，提取纯分隔标记时需排除含 `{`/`}` 的复合格式串；扫描无展开项方法或含内部片段入口的函数体时不应按“下一个 `.pdata` 起点”截断，应按连续 `int3` 填充终止。
3. 在 `SaveSystem` 的静态 `bool (string)` 方法中，读取同一完成键集合并同时包含“直接 `Contains`”与“拼接难度分隔标记后做前缀 `StartsWith`”两条路径的，就是**任意难度完成查询**。其语义为：
   - 完成键集合 `Contains(原键)` 为真 → true；
   - 否则以 `原键 + 难度分隔标记` 为前缀，在该集合的现有键中做 **ordinal、大小写敏感**的前缀匹配，任一匹配即 true（原方法用跨度逐字节比较内联实现）。

**只读重算解锁时不需要调用上述任何游戏方法**，只要取得该 `HashSet<string>` 的全部字符串元素（见 3.3 的集合遍历约束）并在本地做 `HashSet` 成员判断与前缀匹配即可。键集合规模可能超过 256，探针/实现中的集合元素上限应设得足够大（如 100,000），并严格校验 `_count`/`_lastIndex` 与底层数组长度。

### 3.2 前置与可用性的完整判定链

**地图资产键的纯只读获取（不调 `Object.GetName`）**：

- `GameAreaManager` 单例（自类型静态字段）末尾有一个 `MapData[]` 类型的实例引用字段（本机数组 81 个元素，覆盖全部地图资产），是仓库当前代码之外本轮新确认的全地图入口。
- `Object.GetName(map)` 返回的是原生 `UnityEngine.Object` 的名称。从托管对象沿父类链找到 `UnityEngine.Object.m_CachedPtr`（`u64` 原生指针，0 表示原生对象已销毁）后，名称在原生对象头之后的一个固定位置，采用 Unity 短字符串内联（SSO）布局：**32 字节内联缓冲，最后一个字节存 `31 - 字符长度`**（例如 6 字符时该字节为 25、14 字符时为 17、7 字符时为 24），正文位于缓冲起始、以 NUL 结尾。当长度为 0 或 `size` 越界（`0 < size < 31` 不成立）、NUL 位置不对或正文不是可打印 ASCII（字母数字及少量符号）时判为解析失败。
- **免硬编码偏移的自洽定位**：在原生指针偏移 `0x20..0x80`（每 8 字节一档，属于探针内部定位参数，不作为文档规范常量）中选取满足以下三项排序目标最佳的候选：① 非空 `Prerequisite` 提取出的名称也落在全部地图名集合内的数量最多；② 能提取合法名称的地图数最多；③ 去重名称数最多。实机结果 81/81 全部合法且互异、77 个非空前置地图的名称 100% 落在该集合内。若某版本地图名超过 31 字符导致自洽失败，实现应把该结果标为“键名解析不可用”而不是猜测字符串，不要用解析失败的键去查完成集合（会把已解锁误判为未解锁）。
- `MapData` 的显示名本地化方法本身也是先取资产名、再用正则去掉末尾数字并走本地化查找；**解锁完成键用的是完整资产名（不去尾数字），显示名才会去尾数字**，两者不能混用。

**前置地图解析**：`MapNodeUI` 上并排放着 `Map`（`MapData`）、`Town`（`TownData`）、`Fishing`（`FishingMapData`）三个引用；`MapData.Prerequisite`、`TownData.Prerequisite`、`FishingMapData.Prerequisite` 都是各自类第一个未混淆实例引用字段（类型均为 `MapData`）。节点对应的前置地图按顺序取：`Town` 非空取 `Town.Prerequisite`，否则 `Fishing` 非空取 `Fishing.Prerequisite`，否则取 `Map.Prerequisite`。

**前置解锁判定（对应 `MapNodeUI` 前置布尔方法）**：

```text
前置地图 == null 或 前置地图原生指针 m_CachedPtr == 0  → true
前置地图键 = 前置地图资产键（若取不到则保守判 false 或未知）
若 当前节点 Map != null（战斗地图节点）：
    → 精确难度完成：完成键集合.Contains(键格式化(前置地图键, 当前选中难度))
否则（城镇/钓鱼节点）：
    → 任意难度完成：完成键集合.Contains(前置地图键)
                     或 存在以 (前置地图键 + 难度分隔标记) 开头的键（ordinal 大小写敏感）
```

**节点整体可用性总判定**与前置解锁是并列的多道检查，`MapNodeUI` 的总可用性方法依次要求：

1. 节点的 `Map.IsUnavailable`（若有 `Map`）与 `Fishing.IsUnavailable`（若有 `Fishing`）都为假；
2. 试玩版锁定：游戏配置 `GameConfig.IsDemo`（布尔字段）为真时，若节点对应数据上的 `IsLockedInDemo` 布尔字段为真则不可用（`MapData`、`TownData`、`FishingMapData` 各自都有 `IsLockedInDemo`）；
3. 上述前置解锁判定为真；
4. 若有 `Map`：`MapData` 的时间窗可用性检查方法为真。该方法针对限时地图类型（`MapType == CombatMapType.WorldBoss` 解析 `MapData.StartTime`/`EndTime` 字符串与当前 `DateTimeOffset` 比较时间窗，以及 `CombatMapType.Heroic` 结合静态活动状态），只处理时间/活动开放窗口，与前置完成无关。

另外 `TownPortalSystem` 的实际进图方法（写/动作方法，**只读实现严禁调用**）对普通 `MapData` 的前置检查比界面更严格：只要当前不在 `Combat` 区域或目标图不是当前图，`MapData.Prerequisite` 非空时**一律要求当前选中难度下的精确完成查询为真**（不区分节点类型，也不看任意难度完成）。做“刷图推荐候选关卡列表”时，推荐采用“**当前难度精确前置完成（或前置为空）+ 可用性检查通过**”作为保守门槛，并单独显示任意难度完成的差异项。

**Mythic（神话裂隙）层数解锁**（`SaveSystem` 上两个相关静态布尔方法）：

- 最低难度门槛：当前选中难度枚举值 `>= GameConfig.MinMythicDifficulty`（`GameConfig` 上的 `WorldDifficulty` 字段，本机值对应 `Inferno1`）。不满足则所有 Mythic 层数锁定。
- 层数门槛：给定 `MapData` 与目标 `tier`（Int32），若最低难度门槛未过、或 `tier` 不在 `1..=100`，返回 false；`tier == 1` 直接返回 true；更高层 `tier` 要求完成键集合中存在由“地图资产键 + 固定神话层数分隔标记 + `tier - 1`”构成的键（该分隔标记字面量同样可从对应神话键格式化静态方法 `static string (MapData, int)` 的字面量引用槽取得）。实机结构核对显示该 Mythic 键方法引用地图名与十进制层数拼接，完成键集合遍历用于做后缀/精确匹配时以集合内键格式实测核对。

### 3.3 运行时 `HashSet<string>` 遍历布局

本机 Unity 6 运行时的 `HashSet<string>` 使用**旧 `_slots` 布局**（运行时类字段包含 `_buckets`、`_slots`、`_count`、`_lastIndex`、`_freeList`、`_version`，没有 `_entries`）：

- 有效元素范围：`0 .. _lastIndex`（而不是 `_count`），数组字段为 `_slots`；
- 槽元素为值类型结构体，字段含 `hashCode`、`value`、`next`（具体字段偏移须从数组类 `element_class` 的运行时字段表读取，并减去对象头差 `entry.instance_size - array_class.element_size`）；
- 仅当槽的 `hashCode >= 0` 且 `value`（字符串对象指针）非 0 时取该字符串（字符串读取用 `RuntimeTypes::string`）。空集时 `_slots` 也可能为空数组或 0，应直接返回空集合。
- 代码仍建议保留 `_entries` 布局分支以兼容布局更新（`_entries` 时按 `_count` 与 `Next >= -1` 过滤，与 `state_probe` 一致），两种分支都要先校验字段存在再读内存。

## 4. 入场材料余额与配额

### 4.1 需求字段与难度掩码过滤

- `MapData.EntryRequirements` 是 `MapEntryRequirement[]`（引用类型数组，元素指针从数组数据区按 8 字节读取）。
- `MapEntryRequirement` 继承自 `MaterialRequirement`：
  - 基类 `MaterialRequirement`：`Item`（`ItemData` 引用）、`Amount`（Int32 需求数量）；
  - 子类新增 `Difficulties`（`WorldDifficultyMask` 枚举，Int32）。**注意它有 8 字节对齐填充**，不能假定它紧挨着 `Amount` 的 4 字节之后；实现一律按未混淆字段名 `Difficulties` 经运行时类字段表取偏移。
- `WorldDifficultyMask` 枚举常量：`None=0, Normal=1, Nightmare=2, Inferno1=4, All=-1`（以 `enum_constants` 核对）。
- 游戏按难度过滤的方法（返回迭代器）按位判断：`(req.Difficulties & (1 << (int)当前难度)) != 0` 时保留该项。若当前难度枚举值超出 `0..31`，移位语义需防御性处理（超出则判无匹配或按掩码异常报告）。原游戏迭代器遇数组中 null 元素会抛空引用异常；**外部只读实现应跳过 null 元素并记一条数据异常提示，不能照抄崩溃行为**。对于 `req.Item` 为 null 或原生对象已销毁（`m_CachedPtr == 0`）的项，游戏的入场检查跳过该项（视为不消耗材料），只读重算也按跳过处理并单列计数。

### 4.2 `Inventory` 的精确持有量口径

`Inventory` 是 `MonoBehaviour` 单例（自类型静态字段），相关字段：

| 位置（按职责与类型识别） | 类型 | 语义 |
| --- | --- | --- |
| `Capacity` | Int32（未混淆字段名） | 背包格数上限（本机 60） |
| 格子数组字段（`InventorySlot[]` 唯一实例字段） | `InventorySlot[]` | 背包格子数组。`InventorySlot` 为引用类型（元素为对象指针），字段有 `Item`（`ItemData`）、`Count`（Int32）、`ItemUid`（String）、`Locked`（Boolean） |
| 材料/数量字典字段（`Dictionary<ItemData, System.Int32>` 唯一实例字段） | `Dictionary<ItemData, Int32>` | 以 `ItemData` 对象为键的 Int32 数量表。由游戏的增减方法直接维护（扣减到 0 移除键并触发变化回调），**不是从格子数组推导的缓存** |

游戏统一的精确持有量查询方法（接收一个 `ItemData` 返回 Int32）逻辑为：

```text
若 item == null：返回 0
若 item.Type == ItemType.Material（枚举常量 Material，值 1）：
    返回数量字典中该 item 键对应的值；查不到键返回 0
否则：
    遍历格子数组，累加 slot != null 且 slot.Item == item 的 slot.Count
```

`ItemData` 上的 `Type`（`ItemType`）与 `Rarity`（`ItemRarity`）、`Icon`（`Sprite`）、`MaxStackSize`、`MaxCarry` 均为未混淆字段名。`ItemType` 枚举常量为 `Material=1, Consumable=2, Equipment=3, RandomEquipment=4, Rune=5, Gem=6, Commodity=7`（起点是 1 不是 0）。注意该字典值元素是 `Int32`（值类型），`RuntimeTypes::dictionary_entries` 只支持引用键值字典，这里必须用 `RuntimeTypes::dictionary_layout` 取得 `entries`、`count`、`stride`、`key`、`value` 偏移后按 4 字节读取 `Int32` 值，并自行从运行时条目类找到 `next`/`Next` 字段偏移过滤空闲槽（`next >= -1`）。

**不要混淆的其他查询方法**（游戏中同名近似职责容易误认）：

- 有纯按格求和的方法（不看材料字典）；
- 有只查数量字典的方法；
- 有计算“还能放入/携带多少数量”的方法，以及返回剩余可携带上限的方法（结合 `ItemData.MaxCarry` 和玩家身上的携带上限加成表计算，无上限时返回 `int.MaxValue`）。这些方法服务于拾取容量判断，**不能当入场材料余额**。

**实机核对证据**（本地角色）：背包 60 格全空（非空槽 0），而数量字典有 48 个条目，其中 `ItemType.Material` 有 31 项（总数量约 300 万，随游戏行为实时增减），另有 17 项非材料条目；材料的字典值与格子求和全部不等（格子求和为 0）。这说明：材料余额完全由字典承载、与格子数组解耦；而字典里又确实混有非材料键，因此非材料必须按格子求和，直接整表读字典当全部余额是错的。字典键 `ItemData` 资产名可通过存档系统实例上唯一的 `Dictionary<string, ItemData>` 字段反查（`auxiliary.rs` 的 `read_item_assets` 已有同样思路），用于把材料余额显示到刷图推荐界面。

### 4.3 整体入场资格与世界首领配额

`TownPortalSystem` 有一个静态布尔方法（参数 `MapData`）做“现在能否进图”的材料/配额综合检查（不写任何东西，但纯只读外部进程同样不调用它，而是按下列逻辑重算）：

1. `map` 非空且原生对象存活（`m_CachedPtr != 0`）；
2. `MapData` 时间窗可用性检查为真（与第 3.2 节时间窗同一检查）；
3. `SaveSystem` 单例非空；若 `MapData.MapType == CombatMapType.WorldBoss`（值 4），要求 `SaveSystem` 的世界首领剩余次数方法返回值非 0；
4. 遍历按当前难度过滤后的 `EntryRequirements`（跳过 `Item` 为空或原生已销毁的项）：要求第 4.2 节的统一精确持有量 `>= req.Amount`（金额比较按 Int64 提升防止相加溢出，原方法逐项比较 Int32 即可，因为余额非负）。全部通过才返回 true。

**世界首领剩余次数口径**（`SaveSystem` 无参实例方法，只读重算说明）：在线模式（`CharacterMode == Online`）读云端客户端计数容器，本地模式读 `SaveContainer` 中的 `WorldBossEntries`（字段类型为 `WorldBossEntryState`，未混淆字段名 `day` Int64 与 `used` Int32）；与当前周期窗口起始日/时间戳比较：同一周期则剩余 `max(0, 每日上限(100) - used)`，跨周期则返回 `100`。`SaveContainer` 可从 `SaveSystem` 的 `SaveContainer` 类型实例字段只读取得。`WorldBossEntryState` 也出现在 `RunPlan.worldBossEntries` 字段中。首版界面若只需要材料检查，可先对非 `WorldBoss` 地图完整重算，对 `WorldBoss` 额外读取并展示 `used` 与周期日供参考。

## 5. 可选游戏处置日志

### 5.1 结构识别与字段布局

- **日志条目类型**（混淆类型，按结构唯一识别）：非泛型、非枚举的普通引用类，有且只有 4 个实例字段，按偏移升序类型依次为：`System.String`、`UnityEngine.Color`、`NotificationCategory` 枚举、`System.DateTime`。全 Assembly-CSharp 扫描只有一个类型满足该四元组（实例尺寸 56 字节）。其中 `NotificationCategory` 枚举含 `ItemAcquired`、`ItemDisposed` 常量，枚举常量值为 `None=0, ItemAcquired=1, ItemDisposed=2, Progression=3, ServerError=4, ItemLost=5, Death=6`（以 `enum_constants` 核对）。
- **日志持有类**（纯静态类）：全 Assembly-CSharp 静态字段扫描中，唯一声明了 `List<上述条目类型>` 静态字段的类型（它同时还有一个 `Action` 类型的变更通知静态字段，可辅助核对）。日志列表对象从该类静态区读取；`List<T>` 的 `_size` 为当前条数、`_items` 为底层对象引用数组（元素为 8 字节对象指针，读取 `[0 .. _size)` 并校验 `_size <= _items.Length`）。
- **容量上限与驻留性质**：写入方法会清理文本中的换行符、追加条目并触发变更事件；当条数超过 **1000** 时把数组前移一位并把 `_size` 截回 **1000**。列表只在内存驻留，游戏重启即清空，界面日志面板逐条取字符串字段填进文本控件。
- **实机核对**：本轮在本地角色上观察到日志从空（`_size=0`、底层数组容量 0）随游戏进程实时增长到 1、6、10 条（`_size` 与 `_items.Length` 的倍增扩容 4→8→16 完全正常），当前出现的类别为 `Progression`（升级/进度提示），按枚举名分类计数无需读取文本正文即可工作。

### 5.2 为什么只能作“可选参考”

1. 条目里**只有已本地化的字符串**，物品名、数量都混在格式化文本里，随语言变化，且没有 `ItemData` 指针、没有 `uid`、没有 `dropId`、没有结构化数量；
2. 1000 条上限意味着刷图久了旧条目会被挤掉，高频掉落场景可能丢日志；
3. 分类 `ItemAcquired(1)`、`ItemDisposed(2)`、`ItemLost(5)` 能告诉我们“游戏认为发生了获得/处置/丢失事件”（特别是自动分解、自动出售这类不经过背包的事件在游戏内会先消耗物品），**适合做界面上的可选原始事件流展示或异常提示**，但绝不解析文本里的数量累加当掉落总数。

## 6. 累计掉落统计与刷图推荐的只读建模建议

### 6.1 累计掉落统计：基线 + 全容器去重（规避搬运与换装重复计数）

单纯比较两个时刻的背包快照，无法区分“刷图新掉了 1 件”与“从仓库搬回背包 1 件”，也无法区分“背包里原有 1 件还在”与“卖掉旧的 1 件又掉了 1 件”。结合本预研的只读路径，推荐两层口径同时计算并在界面标明：

- **按品质/品类的净新增留存（适合无 `uid` 的可堆叠物品：符文、宝石、材料、消耗品）**：
  - 以**全部容器之和**作为同一物品定义 `asset`（`ItemData` 资源名）的总量：背包格子数组 `Count` 之和 + 仓库格子数组（`Storage` 单例的 `InventorySlot[]` 实例字段）`Count` 之和 + `Inventory` 材料数量字典值之和（仅材料，非材料走格子）+ 穿戴装备槽中的对应项 + 马车与地面的 `LootDrop` 数量（见下）。
  - 因为搬运与换装只在容器之间移动数量，**全容器总和不变**；会话开始时记基线总量，运行期 `max(0, 当前总量 - 基线总量)` 就是未被消耗掉的净新增。被自动分解/出售的消耗导致净新增下降，可在界面同时显示“净留存增量”与由日志类别 `ItemDisposed` 提示的“存在自动处置”。
- **按实例 `uid` 首见去重（适合有唯一 `ItemUid` 的装备、仆从装备等实例物品）**：
  - 会话开始时收集所有容器中的 `uid` 集合：背包 `InventorySlot.ItemUid`、仓库 `InventorySlot.ItemUid`（已有 `GameConnection::snapshot` 的 `SlotSnapshot.uid` 可直接复用）、穿戴装备（`EquipmentManager` 单例上唯一的 `Dictionary<EquipSlotId, System.String>` 实例字段保存槽位到装备 `uid` 的映射，另有对应的 `Dictionary<EquipSlotId, ItemData>` 保存定义对象）。
  - 之后每次只读轮询，凡是不在“已见 `uid` 集合”里的非空 `uid` 计入累计新掉落集合（统计累计“曾获得过”）；同一 `uid` 在背包→穿戴→仓库之间移动不会重复计数。已见集合永不因物品被卖出/分解而删除，从而“累计获得”与“当前仍持有”两个数字都能给出。
  - 无 `uid` 或 uid 读取失败时（`SlotSnapshot.issues` 非空）不要按格子序号去重（堆叠/合并会改格子号），退回上面的全容器总量差分。
- **地面掉落 `LootDrop` 与马车列表**：`GameManager` 上有 `List<LootDrop>` 类型实例字段（`state_probe` 已读其 `_size`），`HorseCarriage` 单例上有 `Capacity` 和多个 `List<LootDrop>` 引用字段。`LootDrop`（尺寸 216）上有未混淆的 `ItemRarity` 字段，以及 `ItemData` 引用字段、紧邻的 Int32 数量字段、两个布尔字段与若干字符串字段（其中一个保存 uid/掉落标识字符串）。地面与马车中的对象在拾取/卸货后会转移进背包，**不要把地面计数直接累加进背包计数**（会重复）；地面与马车只用于“当前尚未入包掉落”的展示或辅助追踪同一实例引用指针。

### 6.2 刷图经验与效率推荐的输入与校准存储

- **单局经验期望**：
  - 在线计划关卡（有 `RunPlan` 时，见 `m12a-spike.md`）：计划怪部分为精确值 `Σ_{波 w} Σ_{组 e ∈ w.enemies} e.count * e.xp`；若某些波由非计划遭遇池补充刷怪，可注明“仅统计计划怪经验，非计划补充怪另计”。
  - 无计划关卡：按 2.3 非计划公式与 `EncounterData` 池或实测击杀数估算，`XPGain` 作为可校准参数。
- **金币与掉落期望**：计划波次金币直接取 `WaveLoot.gold`（再注意是否受难度 `GoldBonusPerMapLevel` 或 `MapData` 金币倍率修正——掉落预览页直接展示计划物化的数值，刷图收益期望以实测入账金币差分为准）；经验/效率的“单位时间效率”分母来自**本机实测通关耗时**。
- **通关耗时的纯只读测量**：不需要读取游戏内部计时器字段（混淆整数字段多义性强）。复用 M8 已实机验证的局边界信号：处于战斗区、`GameManager` 当前地图非空、本局计划从出现（非空）到清空（null）且完成界面标志为真/回城，测量助手进程本地单调时钟 `Instant` 的间隔作为“本局耗时”（首波 `initialSpawnDelay` 等延迟同样包含在实测耗时里，正好符合刷图效率口径）。多轮滑动平均/中位数作为各关卡的实测耗时样本。
- **校准数据持久化**：属于助手自身计算的运行数据，存 `<数据目录>\runtime\map_efficiency.json`（schema 带版本号与 `catalog_source` 来源指纹，游戏版本变化时旧样本自动失效），遵循 D-009（不入库）与 D-010/privacy（不上传，不触网）。排序支持“固定时长完整通关收益”（单局期望收益，与耗时无关或按可容纳局数折算）与“单位时间效率”（收益 / 实测平均耗时）两种模式，并在缺样本时回退到标称/默认耗时并明确标注“尚未校准”。

## 7. 纯只读隔离与异常防御要求

1. 进程句柄权限只用 `GameProcess`（`PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`），绝不调用 `GameConnection` 的写入接口，不调用 `write_probe live` 等带动作子命令。
2. 所有从游戏内存读到的指针、数组长度、集合计数、字符串长度先限幅再读：单字符串长度上限建议 ≤512 码元，波次/物品/词条数组上限 ≤100,000，日志 `_size <= 1000` 且 `<= _items.Length`。
3. 所有枚举字段（`GameArea`、`GameState`、`CharacterMode`、`ItemType`、`ItemRarity`、`StatType`、`ModifierType`、`NotificationCategory`、`WorldDifficulty`）的字段识别用“枚举常量集合”匹配（如 `GameArea` 匹配 `Combat`/`Town`/`Fishing`，`ItemType` 匹配 `Material`/`Equipment`/`RandomEquipment`），避免按字段偏移硬编码。
4. 解密失败（`decode_int`/`decode_long` 哈希校验不通过）时不要静默返回 0 当真实数值，应标记本次字段读取异常并触发下一次重读。
5. 外部重算不调用 `Object.GetName`、`Player` 属性汇总虚方法、属性汇总辅助静态类的静态汇总方法、`Inventory` 余额方法、`MapData` 倍率方法或 `SaveSystem` 任何静态方法；全部以只读字段 + 本地等价公式重算。

## 8. 实机验证覆盖与限制

已实机核对（本地角色，PID 运行时采样）：

- `PlayerData` 等级与经验解码成功，并与战斗中 `Player` 实体的继承等级字段、`CurrentXP` 完全一致（观察到 1 级 0 经验、5 级 186 经验两个采样点同步一致）；
- `GameConfig` 经验参数读取与升级经验重算成功；当前选中难度为 `Normal`，`DifficultyTiers` 共 3 档，当前档 `ExpMultiplier = 1.0`、`LootBonusPerMapLevel = 0.0`，`MinMythicDifficulty` 对应 `Inferno1`；
- 全地图 `MapData[]` 81 个元素，原生资产键读取自洽校验通过（81/81 互异，77 个非空前置名称全部命中）；前置为空的地图 4 个，前置非空 77 个；在完成键集合有 3 个普通难度键的采样点上，按当前难度精确完成与按任意难度完成重算出的“前置已解锁”地图均为 3 个（普通难度下两者一致，分歧只在存在非普通难度完成键时出现）；
- 背包材料字典与格子求和分支验证（见 4.2）；当前难度（`Normal` 掩码 `1`）下有 15 张地图含过滤后入场材料要求，共 15 个有效条目，实机按统一余额公式重算全部足额；
- 日志列表 `_size` 与 `_items` 读取、按 `NotificationCategory` 分类计数成功（实测 `Progression` 条目从 0 增至 10，底层容量按 4/8/16 倍增）。

限制与后续验收项：

- 本轮测试角色以本地角色为主，完成键全部为普通难度键，未实机覆盖非 `Normal` 难度的派生完成键与 `levelFactor` 中非计划经验公式运行值；派生键格式、任意难度前缀比较与经验公式均已做指令级反汇编核对。
- 可选处置日志实机采样到的类别为 `Progression`，`ItemAcquired`/`ItemDisposed`/`ItemLost` 类别的实际文本形态未在本轮展开（按设计也不依赖文本内容）。
- `WorldBoss` 每日次数在在线模式下的云端计数容器偏移本轮未做在线实机重算，首版可先展示本地 `SaveContainer` 计数并对在线模式标注以游戏内显示为准，或在 M12b 实现验收时补一次在线只读核对。
- `XPGain` 玩家汇总值因依赖游戏内虚方法/静态汇总链，纯只读不做无损重算；在线计划地图经验期望不依赖它，非计划地图按参数处理并如实标注。

## 9. 参考资料

- 本仓库 `docs/clean-room.md`、`docs/privacy.md`、`docs/decisions.md`（D-003、D-004、D-009、D-010、D-015）、`docs/managed-spike.md`、`docs/game-types.md`。
- 本仓库代码接口：`crates/deskrawl-game/src/obscured.rs`、`crates/deskrawl-game/src/runtime.rs`、`crates/deskrawl-game/src/il2cpp.rs`、`crates/deskrawl-game/src/auxiliary.rs`（资产名反查与本地化表）、`crates/deskrawl-game/src/character.rs`（`PlayerData` 定位）、`crates/deskrawl-game/src/snapshot.rs`（槽位快照与 `Recorder` 一致性重读模式）、`crates/deskrawl-game/examples/state_probe.rs`。
- IL2CPP 运行时公开资料（对象头类指针、静态字段区指针、数组长度与数据区布局、托管 UTF-16 字符串布局）；Unity 官方文档（`ScriptableObject`、`Object.name` 与原生对象生命周期）。
