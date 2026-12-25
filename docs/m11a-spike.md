# M11a 只读技术预研：角色已穿戴装备、职业与基础属性、仆从装备与词条

本记录基于本机游戏安装目录的 metadata 与运行中游戏的只读内存访问（不写游戏内存、不注入、不调用游戏函数、不模拟输入），以及 `GameAssembly.dll` 中数值包装类型的方法反汇编。遵循 D-009、D-015 与 `clean-room.md`：本文不包含任何真实游戏文本、物品名称、uid 原文、地址、偏移数值、token 或代码摘要。

配套探针：`crates/deskrawl-game/examples/character_probe.rs`（只读，输出仅到控制台）。

```
cargo run -p deskrawl-game --example character_probe -- [--game <游戏目录>] [--pid <PID>] [--items <EquipSlotType>] [--power]
```

`--items` 仅列出指定 `EquipSlotType` 的全部物品定义（资源名、类型、基础品质、固定词条数），用于构造复核夹具；`--power` 列出角色面板 `EquipmentUI` 的三个静态属性权重表（条件增伤权重，非完整战力公式）。

## 1. 范围与结论摘要

| 项目 | 结论 |
| --- | --- |
| 已穿戴槽位 | `EquipmentManager` 单例（MonoBehaviour）。静态 `EquipSlotId[] AllSlots` 给出全部 13 个槽位（顺序：Weapon、Helm、Chest、Pants、Boots、Belt、Ring1、Ring2、Necklace、Shoulder、Gloves、Back、Minion）。实例字段两个以 `EquipSlotId` 为键的字典：`Dictionary<EquipSlotId, ItemData>`（槽位 → 物品定义）与 `Dictionary<EquipSlotId, string>`（槽位 → 物品唯一 ID）。两个字典的 `_count` 恒等于 13（13 个键全部预置），空槽的值为空引用，读取时必须按非空值过滤 |
| 已穿戴装备实例 | 非空槽位的 uid 在物品注册表（`gw` 的静态 `Dictionary<string, GeneratedItemData>`，与背包同一张表）中查到装备实例；实例字段与背包完全同构：`ItemLevel`、`Rarity`、`Modifiers`（`StatModifier[]`）、`UpgradeLevel`、`UpgradeAttempts`、`RuneLevel`、`SocketCount`、`IsAncient`、`Locked`、`IsBlackMist`、`Bound`、`InstanceId`。词条解码沿用 M3b 的 `ObscuredFloat` 实现。已用单人测试角色夹具复核 4 个非空槽位（Weapon、Ring1、Ring2、Minion，见 2.4 节） |
| 与存档对照 | `SaveSystem` → `SaveContainer.LocalSlots` / `OnlineSlots`（`List<SaveSlotRecord>`）→ `SaveSlotRecord.Data`（`SaveData`）。`SaveData.EquipmentSlots` 为 `List<SavedEquipSlot>`（`SlotId` / `ItemName` / `ItemUid`），与运行时逐槽对应（实机 1 个槽位一致） |
| 英雄与职业 | `GameManager` 单例：`GameState`（MainMenu / Playing）、`AvailableHeroes`（`List<HeroData>`，本机 4 个）、当前 `HeroData` 引用。`HeroData`（ScriptableObject）有 `HeroName`、`Class`（`HeroClass` 位标志：None=0、Barbarian=1、Mage=2、Hunter=4、Monk=8、All=15）、`PrimaryStat`（Strength / Dexterity / Intelligence）、`StartingWeapon`、`Abilities` 等 |
| 职业掩码 | 物品定义的 `UsableClasses` 是 `HeroClass` 位掩码（实机初始武器掩码 = 9，即 Barbarian | Monk） |
| 角色基础属性 | `PlayerData` 单例：`PlayerName`、`Gold`（ObscuredInt）、`Level`（ObscuredInt）、`CurrentXP`（ObscuredLong）、`MaxHP` / `CurrentHP` / `MaxMana` / `CurrentMana`（明文 `long`）。`Player` 对象经 `GameManager` 的 `PlayerCombatController` / `PlayerTownController` / `PlayerFishingController` 的 `Player` 字段取得（三者都有）；`Player` 继承 `Character`：`_level`（ObscuredInt）、`BaseMaxHealth`、`BaseDamage`、`BaseMaxMana`（ObscuredLong）、`BaseMoveSpeed`、`BaseCritChance`、`BaseCritDamage`、`BaseAttackSpeed`、`BaseDodgeChance`（ObscuredFloat）等；`Player` 自身有 `BasePrimaryStat`（ObscuredFloat）、`BaseLifeOnHit`、`BaseLifeOnKill`、`BaseCooldownReduction` 等 |
| 属性聚合字典 | `Player` 有 7 个 `Dictionary<StatType, ObscuredDouble>`。实机 Lv1 角色：第一个字典 3 条，键与已穿戴武器的 3 条词条属性名完全一致，解码值也与这 3 条词条数值一致（`ObscuredDouble` 解码已校验通过）；另一个字典 1 条（移动速度百分比，基础值）。其余 5 个为空。各字典的语义（尤其哪一个代表最终面板值）尚未确认，见第 5 节开放问题 |
| 仆从定义与拥有 | `SlaveManager` 单例（MonoBehaviour）：`pcr` = `Dictionary<string, SlaveData>`（本机 69 条定义）；`pcv` = `List<SlaveData>`（已拥有，实机 1 个默认坐骑）；`pcw` 当前选中；`pcu` = `Dictionary<SlaveData, SlaveManager+jr>`（每仆从进度：`pcd` 等级候选、`pce` 经验候选、`pcf`/`pcg` 两个 `int[]`，实机 1 条：1、0、1、0）；`pde` = `bool[]` 长度 2 且全真；`pdd` 静态 `SlaveEquipSlot[]` = [Skill, Equipment] |
| 仆从解锁物品 ≠ 仆从装备 | `pcs` = `Dictionary<SlaveData, ItemData>`（实机 67 条）的值全部是 `Rein_*` 消耗品（`Type=Consumable`、`EquipSlotType=None`、`FixedStats` 为空），是每个仆从对应的解锁/召唤物品，**不是**装备栏，也不进入装备规则 |
| 仆从装备标识 | 装备部位 `EquipSlotType.Minion`（= 12）与 `EquipSlotId.Minion`（= 12）。全部物品定义按部位统计：None=421、Weapon=41、Helm=28、Chest=23、Pants=21、Boots=18、Belt=30、Ring=30、Necklace=22、Gloves=26、Shoulder=25、Back=12、Minion=4。4 件 Minion 装备均为 `Type=Equipment`（1 件传说 + 3 件稀有），`Effect=None`、`EquipmentEffects` 为空、`FixedStats` 为空（普通词条来自生成实例）。`EquipSlotId.Minion` 是角色装备面板的第 13 槽（`EquipmentUI` 有 `MinionSlot`）。Minion 槽真装备实例的读取与词条解码已复核（2.4 节） |
| 词条结构 | `StatModifier`（值类型，3 个字段）：`Stat`（`StatType` 枚举）、`Type`（`ModifierType`：Flat / PercentAdd / PercentMult）、`Value`（`ObscuredFloat`）。物品定义的 `FixedStats` 与装备实例的 `Modifiers` 都是 `StatModifier[]`；仆从装备实例的词条结构与角色装备完全相同（同一 `StatModifier` 与同一 `ObscuredFloat` 解码） |
| 仆从技能借用不是装备 | `SaveData.SlaveEquip`（`SavedSlaveEquip`：`BorrowedSlave`、`BorrowedKind`、`BorrowedIndex`）与 `SlaveManager` 的当前选择（`SlaveSkillKind` + 索引）描述的是“借用其他仆从的技能/被动”，与装备无关，不纳入 M11a 的装备规则 |

## 2. 装备槽位与已穿戴装备

### 2.1 `EquipmentManager`

| 字段 | 说明 |
| --- | --- |
| 静态自身类型字段 | 单例（`MonoBehaviour`，场景对象） |
| 静态 `EquipSlotId[] AllSlots` | 槽位全集与顺序，实机 13 个：Weapon、Helm、Chest、Pants、Boots、Belt、Ring1、Ring2、Necklace、Shoulder、Gloves、Back、Minion |
| `Dictionary<EquipSlotId, ItemData>` | 槽位 → 物品定义对象；13 个键全部存在，空槽值为空 |
| `Dictionary<EquipSlotId, string>` | 槽位 → 已穿戴物品的唯一 ID；13 个键全部存在，空槽值为空 |

注意：

- `_count` 不能当作非空槽数（恒为 13）；需要逐条读取条目并过滤空值。两个字典的条目键是 `EquipSlotId` 枚举（32 位整数），值分别为引用类型（物品定义对象、字符串对象），不属于现有 `RuntimeTypes::dictionary_entries` 支持的“键值都是引用”的情形；实现时应按运行时字典布局（条目步长、key/value 在条目内的偏移）自行解码枚举键，或扩展通用字典读取。
- 游戏未进入角色（主菜单）时单例已存在，但字典的条目数组尚未创建；读取报错时应按“尚未进入角色”处理，而不是失败中止。
- 进入角色后，槽位全集以 `AllSlots` 与 `EquipSlotId` 常量表交叉核对；数量、名称或顺序不一致时应视为游戏版本不支持，不猜测。

### 2.2 槽位到装备实例

读取路径与背包一致（`docs/game-types.md` 的 M3b 部分）：

1. 由槽位 uid 在物品注册表（`ItemRegistry`）字典中查到 `GeneratedItemData` 对象；
2. 按 `InstancePlan` 读取 `ItemLevel`、`Rarity`、`Modifiers`（`StatModifier[]`，词条按 `AffixPlan` 解码 `ObscuredFloat`）、`UpgradeLevel`、`IsAncient`、`IsBlackMist` 等；
3. 物品定义对象经物品目录（`ItemCatalog`）取得资源名与显示名，并经 `DefinitionPlan` 读取 `Type`、`EquipSlot`、`Rarity`、`UsableClasses`、`MaxStackSize`。

实机证据（Lv1 单人角色，1 个非空槽位 Weapon）：物品定义 `Type=Equipment`、`EquipSlot=Weapon`、基础品质 Common、职业掩码 9（Barbarian | Monk）；实例 `ItemLevel=10`、品质 Common、远古=false、黑雾=false，3 条词条全部解码且完整性校验通过（StatType 为 WeaponSpeed、WeaponDamage、AttackSpeed，均为 Flat）。

### 2.3 存档对照（`SaveData`）

- `SaveSystem` 实例字段（存档容器 `oyc`）→ `SaveContainer`：`LocalSlots`、`OnlineSlots`（均为 `List<SaveSlotRecord>`）。
- `SaveSlotRecord`：`Mode`（`CharacterMode`）、`ProfileId`、`PlayerName`、`Level`、`HeroName`、`Data`（`SaveData`）、`SnapshotMythicRun`。
- `SaveData` 中与 M11a 相关的字段：`Level`、`BaseMaxHealth`、`BaseDamage`、`BasePrimaryStat`、`SelectedHero`（字符串）、`ActiveSlave`（字符串）、`EquipmentSlots`（`List<SavedEquipSlot>`）、`SlaveEquip`（`SavedSlaveEquip`）、`WorldDifficulty` 等。
- `SavedEquipSlot`：`SlotId`（即 `EquipSlotId` 的成员名）、`ItemName`、`ItemUid`。
- 实机：本地记录 1 个槽位（`SlotId=Weapon`、`ItemUid` 长度 36），与运行时 `EquipmentManager` 一致；在线记录存在（70 级角色）但本次采样读到的 `Data` 字段为默认空数据（不读取在线存档内容）。

### 2.4 多槽位与 Minion 槽真装备复核

为复核双戒指槽（Ring1 / Ring2）与 Minion 槽的真装备读取，给单人测试角色（仅用于预研，复核后已还原存档）临时装备了两枚戒指与一件 Minion 装备（资源名 `RareRing1`、`LegendaryRing2`、`RareMinionGear1`，各带独立 uid 与 2–4 条 `Modifiers`，覆盖 Flat / PercentAdd / PercentMult 三种 `ModifierType`），重新进入角色后用 `character_probe` 复核：

- `odv` / `odw` 各有 4 个非空槽位（Weapon、Ring1、Ring2、Minion），`_count` 仍为 13；
- Ring1 与 Ring2 的物品定义均为 `EquipSlotType.Ring`，分别对应 `EquipSlotId.Ring1` / `Ring2` 两个键，互不干扰；两槽实例的 `ItemLevel`、品质（Rare / Legendary）与词条全部解码且完整性校验通过（Ring1 4 条：PercentMult 0.05、Flat 15、Flat 0.02、Flat 120；Ring2 3 条：Flat 0.12、PercentAdd 0.1、Flat 0.01）；
- Minion 槽读到真装备实例（`EquipSlotType.Minion`、`Type=Equipment`、品质 Rare）：`ItemLevel` 与 2 条词条（PercentAdd 0.1、Flat 0.005）解码与校验通过——仆从装备的实例词条与角色装备使用同一 `StatModifier` 结构与解码路径；
- `SaveData.EquipmentSlots` 4 条（Weapon、Ring1、Ring2、Minion）与运行时逐槽一致（`ItemName`、`ItemUid` 长度均正常）；
- `PlayerData.MaxHP` 由 100 变为 220（Ring1 的 `MaxHealth` Flat 120 生效），说明装备词条与角色数值的联动可观测；
- `Player` 的 `pmu` 字典由 3 条变为 5 条，键为已穿戴装备词条属性的并集：`WeaponSpeed=1.07`（= 0.95 + 0.12）、`WeaponDamage=25.1`、`AttackSpeed=0.062`、`CritChance=0.02`、`MaxHealth=120`；其中 Minion 槽装备的 2 条词条没有按同名数值相加体现（`AttackSpeed=0.062` = 武器 0.002 + Ring2 的 0.01 + Ring1 的 PercentMult 0.05，不含 Minion 的 Flat 0.005；`WeaponDamage=25.1` 也不等于简单的 Flat / PercentAdd 混合结果）——`pmu` 的合并方式未确定，且 Minion 装备的词条可能不计入角色属性字典（与“仆从装备独立”一致），需规范阶段结合游戏面板确认；
- `Player` 的 `pnb`、`pnd`（`List<EquipmentEffectBehavior>`）由 0 变为 1；其具体语义未确认，本记录不据此下结论。

## 3. 英雄、职业与基础属性

### 3.1 当前英雄与职业

- `GameManager`：静态单例，`GameState`（MainMenu / Playing）、`AvailableHeroes`（`List<HeroData>`）、当前 `HeroData` 引用（混淆字段名）、三个 `Player*Controller` 引用、`HorseCarriage`、`WaveManager` 等。
- `HeroData`（ScriptableObject）：`HeroName`（字符串）、`PrimaryStat`、`Class`、`StartingWeapon`（`ItemData`）、`Icon`、`Abilities`（`List<AbilityData>`）等。
- 实机（新建 Barbarian 角色）：`Class=Barbarian`、`PrimaryStat=Strength`、`StartingWeapon` 与 `EquipmentManager` 的 Weapon 槽是同一个物品定义；`Abilities` 14 个。
- `HeroClass` 是位标志：`None=0`、`Barbarian=1`、`Mage=2`、`Hunter=4`、`Monk=8`、`All=15`；`PrimaryStat`：`Strength=0`、`Dexterity=1`、`Intelligence=2`。

### 3.2 角色数值的来源

| 来源 | 字段 | 形式 | 实机（Lv1） |
| --- | --- | --- | --- |
| `PlayerData` 单例 | `PlayerName` | 字符串 | 存在 |
| | `Level` | ObscuredInt | 1（校验通过） |
| | `Gold` | ObscuredInt | 校验通过 |
| | `CurrentXP` | ObscuredLong | 0（校验通过） |
| | `MaxHP` / `CurrentHP` / `MaxMana` / `CurrentMana` | 明文 `long` | 100 / 100 / 100 / 100 |
| `Character`（`Player` 的基类） | `_level` | ObscuredInt | 1（校验通过） |
| | `BaseMaxHealth`、`BaseDamage`、`BaseMaxMana` | ObscuredLong | 100、0（BaseMaxMana 未单独打印） |
| | `BaseMoveSpeed`、`BaseCritChance`、`BaseCritDamage`、`BaseAttackSpeed`、`BaseDodgeChance` | ObscuredFloat | 字段存在，解码同 `ObscuredFloat`（M3b） |
| `Player` | `BasePrimaryStat`、`BaseLifeOnHit`、`BaseLifeOnKill`、`BaseCooldownReduction` | ObscuredFloat | `BasePrimaryStat=10` |
| | 7 个 `Dictionary<StatType, ObscuredDouble>` | 属性聚合字典 | 见 3.3 |
| | `List<StatModifier>`（2 个）、`List<EquipmentEffectBehavior>`（3 个） | 列表 | Lv1 均为空 |

- `Player` 对象经 `GameManager` 的 `PlayerCombatController`（战斗）、`PlayerTownController`（城镇）、`PlayerFishingController`（钓鱼）三个控制器各自的 `Player` 字段取得；任一引用非空即可。`Character` 的字段偏移取自基类运行时类（`Player` 运行时类只列出自身字段，不含继承字段；需沿运行时类父类链找到 `Character` 后再核对偏移）。
- `Player` 的基类字段布局在运行时与 metadata 一致；所有混淆数值都带完整性校验，校验失败时按“不可用/未知”处理，不得当作数值使用。

### 3.3 属性聚合字典

`Player` 有 7 个 `Dictionary<StatType, ObscuredDouble>`（键为 `StatType` 枚举，值为 `ObscuredDouble` 值类型）。实机 Lv1 角色（仅装备 1 件武器，3 条词条）：

- 第一个字典 3 条，键与武器 3 条词条的 `StatType` 一一对应，解码后的值（0.95、10、0.002 的单精度值）与词条数值完全相同——该字典是已穿戴装备词条的数值汇总（至少对 Flat 词条如此）；
- 另一个字典 1 条（`MoveSpeedPercent`，约 0.05），来源未定（可能是基础值或坐骑/成长带来的常量）；
- 其余 5 个为空。

7 个字典的各自语义（哪一个是最终面板值、是否含天赋/成长/Buff、三个 `ModifierType` 如何合并）尚未确认；这是后续“换装战力估算”规范化前必须回答的问题，本次预研只确认读取路径与解码正确性。多槽位夹具复核（2.4 节）给出的新观察是：装备两枚戒指与一件 Minion 装备后只有 `pmu` 的条目变化（5 条），且 Minion 装备的词条未按同名数值相加计入；`pmy` 的 1 条不受影响。

## 4. 仆从与仆从装备

### 4.1 `SlaveManager` 与 `SlaveData`

`SlaveManager`（MonoBehaviour，24 个字段）实机：

| 字段（含义） | 类型 | 实机 |
| --- | --- | --- |
| 定义表 | `Dictionary<string, SlaveData>` | 69 条（资源名 → 仆从定义） |
| 解锁物品表 | `Dictionary<SlaveData, ItemData>` | 67 条，值为 `Rein_*` 消耗品（`Type=Consumable`、`EquipSlotType=None`、无固定词条） |
| 已拥有列表 | `List<SlaveData>` | 1 个（默认坐骑） |
| 当前选中 | `SlaveData` | 默认坐骑 |
| 装备/技能借用选择 | `SlaveData`、`SlaveSkillKind`、`int` | 当前为空，`SlaveSkillKind=Passive`，索引 0 |
| 等级/经验表 1 | `Dictionary<SlaveData, ValueTuple<int, long>>` | 本机为空（条目数组尚未创建） |
| 等级/经验表 2 | `Dictionary<SlaveData, long>` | 本机为空（条目数组尚未创建） |
| 每仆从进度 | `Dictionary<SlaveData, SlaveManager+jr>` | 1 条：`pcd=1`、`pce=0`、`pcf` 长 1、`pcg` 长 0（`jr`：`int`、`long`、`int[]`、`int[]`） |
| 槽位解锁标志 | `bool[]` | 长度 2，均为真 |
| 静态槽位表 | `SlaveEquipSlot[]` | [Skill, Equipment] |

`SlaveData`（ScriptableObject）：`Species`（`SlaveSpecies`：Humanoid、Beast、Undead、Demon、Dragon、Elemental）、`Rarity`、`Capacity`、`Passives`（`SlavePassive[]`）、`Abilities`（`AbilityData[]`）等。

`SlaveEquipSlot` 枚举：`Skill=0`、`Equipment=1`；用于 `SlaveEquipSlotUI.Slot`、`SlaveEquipUI.Slots` 与静态 `SlaveManager` 槽位表——是仆从面板的两个槽位（技能借用与装备展示），其中 `Equipment` 槽对应的装备定义就是下节的 Minion 装备。

### 4.2 仆从装备（`EquipSlotType.Minion`）

- 部位枚举：`EquipSlotType`：None=0、Weapon=1、Helm=2、Chest=3、Pants=4、Boots=5、Belt=6、Ring=7、Necklace=8、Gloves=9、Shoulder=10、Back=11、Minion=12；`EquipSlotId` 的 13 个成员（0–12）与之一一对应（`Ring` 对应 `Ring1`/`Ring2` 两个槽，`Minion` 对应 `Minion` 槽）。
- 全部物品定义按部位统计见第 1 节；`EquipSlotType.Minion` 共 4 件，全部是 `Type=Equipment` 的 `ItemData`（无派生类），`Effect=None`、`EquipmentEffects` 空、`FixedStats` 空——它们的普通词条来自生成实例（与角色装备相同的 `GeneratedItemData.Modifiers`），装备在角色面板的 `EquipSlotId.Minion` 槽（第 13 槽）。
- `EquipmentUI` 有 13 个 `EquipmentSlotUI`（含 `MinionSlot`）；`SlaveEquipUI` 另有 `SlaveEquipSlotUI[] Slots`（按静态 `SlaveEquipSlot[]`：Skill、Equipment），不参与装备数据存储。
- 规则区分“角色装备”与“仆从装备”的依据：装备部位为 `EquipSlotType.Minion`（或槽位 `EquipSlotId.Minion`）；其余 12 个部位为角色装备。实现上宜在 `deskrawl-core` 的物品/规则模型中增加“装备归属（角色/仆从）”维度，而不是按物品名称判断。

### 4.3 词条结构

- `StatModifier`：`StatType Stat`、`ModifierType Type`、`ObscuredFloat Value`（值类型，3 个字段）。`ModifierType`：Flat / PercentAdd / PercentMult。
- 物品定义的 `FixedStats`（`StatModifier[]`）与装备实例的 `Modifiers`（`StatModifier[]`）同构；仆从装备没有固定词条，其实例词条同样走 `GeneratedItemData.Modifiers`。
- 解码复用 M3b 的 `ObscuredFloat` 规则（`docs/game-types.md`）；`StatType` 枚举（67 个常量）已由 `EnumCatalog` / `AffixPlan` 覆盖。

## 5. 其余混淆数值（ObscuredInt / ObscuredLong / ObscuredDouble）

M11a 需要的角色数值多了三种包装类型（此前只实现了 `ObscuredFloat`）。本次用 `write_probe disasm` 反汇编 `ACTk.Runtime.dll` 的三个解密方法，并用实机值校验通过：

| 类型 | 有效字段（未装箱） | 解码 | 完整性校验 |
| --- | --- | --- | --- |
| `ObscuredInt` | `hash: i32`、`hiddenValue: i32`、`currentCryptoKey: i32`、`fakeValue: i32` | `value = (hidden - key) ^ key` | 对 `value` 的 4 个小端字节做与 `ObscuredFloat` 相同的变体 FNV-1a（初值 `0x811C9DC6`、乘数 `0x01000192`），最低位置 1，等于 `hash` |
| `ObscuredLong` | `hash: i32`、`hiddenValue: i64`、`currentCryptoKey: i64`、`fakeValue: i64` | 同上（64 位运算） | 低 4 字节的变体 FNV 结果算术右移 2 位，异或高 4 字节的变体 FNV 结果（最低位置 1），等于 `hash` |
| `ObscuredDouble` | `hash: i32`、`hiddenValue: i64`、`currentCryptoKey: i64`、`fakeValue: f64`、`hiddenValueOldByte8: 8 字节` | 隐藏值 8 字节按 `[1,0,2,3,7,4,6,5]` 置换后与密钥异或得到 `double` 的位模式 | `((bits >> 16) 的低 32 位 + 0x7E3779B9 + ((高 32 位 ^ 低 32 位) * 0x1F)) mod 2^32`，等于 `hash` |

- 三个字段全为 0 表示从未赋值的默认结构，读为 0；`fakeValue` 只作诱饵，不参与解码与校验。
- 实机校验：`PlayerData.Level=1`、`Gold`、`CurrentXP=0`、`Character._level=1`、`BaseMaxHealth=100`、`BaseDamage=0`、属性字典 4 个 `ObscuredDouble` 值全部通过；`BasePrimaryStat` 用已有 `ObscuredFloat` 解码为 10。
- 实现时应在 `deskrawl-game` 增加 `ObscuredInt`/`ObscuredLong`/`ObscuredDouble` 的解码与逆运算（用于测试夹具），并按 M3b 的做法在完整性校验失败时返回“不可用”而不是数值。

## 6. 建议的读取路径（供 M11a 规范）

1. 连接后沿用现有流程定位逻辑类型；额外按未混淆的类型名（`EquipmentManager`、`GameManager`、`PlayerData`、`SlaveManager`、`HeroData`、`Player`、`Character`、`SaveSlotRecord`、`SaveData` 等）取得 metadata 类型索引，运行时类经类型信息引用槽或对象类指针取得并核对类名、命名空间与 token；字段偏移与 metadata 核对（不写死偏移）。
2. 已穿戴装备快照：`EquipmentManager` 单例 → 静态 `AllSlots` 校验 13 槽 → 两个枚举键字典 → 非空槽位的 uid 在注册表中查出实例并解码词条。与背包/仓库快照共用同一次一致性读取策略（读后复核，变化重试）。
3. 角色概况：`GameManager` 当前 `HeroData`（Class、PrimaryStat、StartingWeapon）→ `PlayerData`（Level、XP、HP/Mana）→ 控制器 `Player` 引用 → `Character` 基类字段与 `Player.BasePrimaryStat`、属性聚合字典。
4. 仆从概况：`SlaveManager` 的定义表、已拥有列表、当前选中与每仆从进度；`pcs` 的 `Rein_*` 消耗品不进入装备规则；仆从装备按 `EquipSlotType.Minion` 识别（包括背包/仓库/已穿戴槽中的 Minion 装备）。
5. 所有新增读取均只读；候选换装的战力估算为 `deskrawl-core` 的纯计算，不写内存、不调用游戏函数。

## 7. 开放问题与后续验收

1. **多槽位复核**：已在单人测试角色上用临时装备夹具完成双戒指槽（Ring1 / Ring2）与 Minion 槽真装备实例的复核（2.4 节）。仍建议在线角色恢复可用后，在真实高等级角色（多件已穿戴装备、强化等级、宝石孔等）上再验证一次，确认 `UpgradeLevel`、`SocketCount`、`SocketedGemBaseIds` 等字段对显示与估算的影响。
2. **属性聚合字典语义**：7 个 `Dictionary<StatType, ObscuredDouble>` 的各自含义（装备词条汇总已确认其一）、最终面板数值对应哪一个、三类 `ModifierType` 的合并公式（2.4 节的 `WeaponDamage=25.1`、`AttackSpeed=0.062` 尚不能由简单相加解释）、天赋/成长/Buff 是否计入，以及 Minion 槽装备词条是否计入角色属性字典，均需在规范阶段结合游戏面板对照确定。
3. **换装战力估算口径**：单目标参考战力的属性权重、与游戏面板的偏差说明、不模拟特殊装备效果（`EquipmentEffect_*`）的界定，由 `docs/m11a-spec.md` 规定。
4. **规则文档扩展**：区分角色装备与仆从装备的字段（按装备归属）、`POST /api/v1/rules/copy` 的请求体与错误码，由规范定义。
5. 仆从槽位解锁标志（`pde` 长度 2、静态 `pdd` = [Skill, Equipment]）与存档 `SavedStash.SkillSlotUnlocked` / `EquipmentSlotUnlocked` 的对应关系待确认（与装备规则无直接依赖）。

## 8. 参考资料

本次未使用外部资料：全部结论来自本机游戏 metadata、只读内存观察与 `GameAssembly.dll` 的方法反汇编（`write_probe disasm`）。若干混淆数值的解码公式以 `docs/game-types.md` 中 M3b 已确认的 `ObscuredFloat` 规则为基线。
