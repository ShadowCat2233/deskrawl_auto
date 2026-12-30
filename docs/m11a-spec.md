# M11a 规范：角色已穿戴装备只读、换装参考战力、仆从装备归属与规则复制

本规范依据 `docs/m11a-spike.md` 的预研结论编写，实现 M11 的第一个子阶段。遵循 `clean-room.md`、`privacy.md` 与 `decisions.md`（D-009、D-010、D-016）。

## 1. 范围

- `deskrawl-game`：只读读取角色已穿戴装备（13 个槽位，含 Minion 槽）、当前英雄职业与主属性、玩家等级与生命/法力；新增 `ObscuredInt` / `ObscuredLong` / `ObscuredDouble` 解码。
- `deskrawl-core`：规则筛选 `filter.equip_owner`（角色装备 / 仆从装备）；换装参考战力估算（纯计算，仅供参考）。
- `deskrawl-app`：`GET /api/v1/character`（已穿戴装备、基础信息与候选换装对比）、`POST /api/v1/rules/copy`（按装备复制规则）。
- `deskrawl-http` 前端：新的“角色”页；规则编辑器的“装备归属”筛选。

不在本阶段：背包 ↔ 仓库双向搬运、仓库分区整理、仆从独立规则文档与仆从面板（后续子阶段）；`Player` 的 7 个属性聚合字典语义仍为开放问题，本阶段不读取也不用于估算。

## 2. `deskrawl-game` 角色装备读取

### 2.1 类型与字段

| 逻辑部分 | 类型（metadata 名称） | 读取内容 |
| --- | --- | --- |
| 装备管理器 | `EquipmentManager`（静态自身单例） | 静态 `EquipSlotId[] AllSlots`（13 个槽位的顺序与名称来自 `EquipSlotId` 枚举常量）；`odv`：`Dictionary<EquipSlotId, ItemData>`；`odw`：`Dictionary<EquipSlotId, string>`（uid） |
| 当前英雄 | `GameManager`（静态单例）→ 唯一的 `HeroData` 类型实例字段 → `HeroData` | `Class`（`HeroClass` 位标志数值）、`PrimaryStat`（枚举值）及其常量名 |
| 玩家数据 | `PlayerData`（静态单例） | `Level`（`ObscuredInt`）、`MaxHP`、`CurrentHP`、`MaxMana`、`CurrentMana`（明文 `i64`） |

- 运行时类经类型信息引用槽或对象类指针取得；核对类名、命名空间、token 与所用字段的偏移（与 metadata 一致），不一致则该部分失败并记入 `issues`。
- 两个枚举键字典：`_count` 为 0 时视为空表；否则按运行时字典布局读取条目（键 32 位整数、值 8 字节引用）。
- 13 个槽位按 `AllSlots` 顺序输出；空槽 `item` 为 `null`、`instance` 为 `none`。
- 非空槽位：验证物品定义对象是 `ItemDefinition` 或派生类，按 `DefinitionPlan` 读取 `item_type`、`equip_slot`、`base_rarity`、`class_mask`、`max_stack`，资源名经存档系统物品字典反查（不可用时省略）；uid 非空时在物品注册表中查 `GeneratedItemData` 并读取实例（与背包快照同一 `InstancePlan` / `AffixPlan`）；uid 有值但注册表查不到为 `Missing`，uid 为空为 `None`。
- 不写游戏内存、不调用游戏函数；未进入角色（单例为空或字典为空）时对应部分失败并记入 `issues`。

### 2.2 数值解码（`obscured`）

三个新解码函数均带完整性校验，校验失败视为不可用/不读数：

- `ObscuredInt`：`value = (hidden - key) ^ key`；校验为对 4 个小端字节做变体 FNV-1a（与 `ObscuredFloat` 相同）后最低位置 1。
- `ObscuredLong`：同变换（64 位）；校验为低 4 字节 FNV 结果算术右移 2 位后异或高 4 字节 FNV 结果（最低位置 1）。
- `ObscuredDouble`：隐藏值 8 字节按 `[1,0,2,3,7,4,6,5]` 置换后与密钥异或得到位模式；校验为 `((bits >> 16) 低 32 位 + 0x7E3779B9 + ((高 32 位 ^ 低 32 位) * 0x1F)) mod 2^32`。
- 三个字段全为 0 表示默认结构，读为 0；各提供逆运算函数用于测试往返。

### 2.3 对外接口

`GameConnection::character_equipment(&mut self) -> Result<CharacterEquipment, GameError>`：

```text
CharacterEquipment {
  hero_class: Option<i32>, primary_stat: Option<i32>, primary_stat_name: Option<String>,
  level: Option<i32>, max_hp/current_hp/max_mana/current_mana: Option<i64>,
  slots: Vec<EquippedSlot>, issues: Vec<String>,
}
EquippedSlot { slot: String, slot_value: i32, uid: Option<String>,
               item: Option<ItemDef>, instance: InstanceState }
```

仅进程退出等连接级错误返回 `Err`；各部分读取失败只记 `issues`（该部分为 `None` 或空槽位列表）。

## 3. `deskrawl-core`：装备归属筛选

- 规则文档 schema 仍为 1；`filter` 增加**可选**字段 `equip_owner`：`"character"`（只匹配角色装备）、`"minion"`（只匹配仆从装备）、`null` 或省略（不限）。旧文档无需迁移；值为 `null` 时序列化省略。
- 装备归属由物品定义的 `equip_slot` 判定：部位常量为 `Minion` 的是仆从装备，其余为角色装备。
- 编译：规则设置 `equip_owner` 且枚举目录中 `EquipSlot` 没有 `Minion` 常量时，该规则无效（路径 `rules[i].filter.equip_owner`，原因“枚举目录中没有装备部位 Minion，无法按装备归属判定”）。编译结果新增 `equip_owner` 与 `minion_equip_slot` 字段。
- 判定：在物品定义过滤阶段检查（`Subject::EquipOwner`），确定满足/不满足，不引入 `Unknown`；判定顺序在装备部位之后、职业之前。
- 解析错误：`equip_owner` 不是字符串、`null`、`character`、`minion` 时报结构错误（带 JSON 路径）。

## 4. `POST /api/v1/rules/copy`：按装备复制规则

请求：`{ "rule_id": "<来源规则 id>", "equip_slot": "<EquipSlotType 常量名>", "name": "<可选新名称>", "expected_revision": "<规则文档 revision>" }`

行为：

1. 在规则文档中找到 `rule_id`；找不到返回 `400 invalid_request`。
2. 复制整条规则：新 `id` 为来源 id 追加 `-copy`（冲突时依次 `-copy2`…，总长不超过 64，字符集保持 `[a-z0-9-]`）；新名称取请求的 `name`（去首尾空白后非空），未给出时为 `来源名称（equip_slot）`（名称总字符数不超过 64）。
3. 把副本的 `filter.equip_slots` 设为 `[equip_slot]`，`filter.equip_owner` 设为 `character`（`equip_slot` 为 `Minion` 时为 `minion`）；其余字段（容器、类型、品质、职业、等级、锁定/远古、词条条件、动作、启用状态）保持与来源一致。
4. 追加到规则文档末尾并按 `rules/save` 相同规则整体校验（结构、可达性、名称经枚举目录可解析）；失败返回 `400 rule_invalid`，错误路径以 `rule` 开头。
5. `expected_revision` 不匹配返回 `409 conflict`；成功后返回 `{rule: 新规则, revision: 新 revision}`，写 `rules` 分类日志（事件 `rule_copied`）。

## 5. `deskrawl-core`：换装参考战力

纯计算模块 `power`：**仅供参考，不是游戏的实际战力公式，不模拟特殊装备效果**。

- `score_affixes(affixes, catalog) -> PowerScore { offense, defense, total, counted, uncounted }`
  - 逐词条：数值缺失/非有限 → `uncounted`；属性常量名或数值类型常量名不在目录 → `uncounted`。
  - 数值类型为 `Flat` 取原值；`PercentAdd` / `PercentMult` 取百分点（值 × 100）；其他类型名 → `uncounted`。
  - 按属性常量名查固定权重表（`stat_weight`），未列出的属性 → `uncounted`；贡献分别累加到 `offense`、`defense`；`total = offense + defense`。
  - 权重表（进攻, 防御）：`WeaponDamage`/`Damage`/`Strength`/`Dexterity`/`Intelligence` (1, 0)；`DamagePercent` (200, 0)；`AttackSpeed` (300, 0)；`WeaponSpeed` (200, 0)；`CritChance` (300, 0)；`CritDamage` (40, 0)；七类元素/持续伤害 (25, 0)；十类条件增伤 (20, 0)；`BasicAttackDamage` (40, 0)；`StrongAttackDamage`/`SpecialAbilityDamage` (20, 0)；`MaxHealth` (0, 0.2)；`MaxHealthPercent` (0, 60)；`Armor` (0, 1)；`ArmorPercent` (0, 50)；`MagicResist` (0, 0.6)；`MagicResistPercent` (0, 35)；`Dodge` (0, 200)；`DamageReduction` (0, 120)；`FinalDamageReduction` (0, 180)；`CritDamageReduction` (0, 80)；六类伤害减免 (0, 60)；`LifeOnHit`/`LifeOnKill` (0, 1.5)；`LifeRegen` (0, 0.5)；`HealingReceivedBonus` (0, 30)；`MaxMana` (0, 0.05)；`ManaRegen`/`ManaOnKill` (0, 0.5)；`ManaCostReduction` (0, 40)；`CooldownReduction` (0, 80)；`PotionCharges` (0, 10)；`Capacity` (0, 0.2)；`Thorns` (0, 0.2)；`ThornsDamagePercent` (0, 20)；`GoldFind`/`MagicFind`/`HpPotionFind`/`MaterialFind`/`XPGain` (0, 2)；`GemSlots` (0, 5)。其余属性（含 `MoveSpeed*` 等）权重为 0（不计入）。
- `compare_affixes(current, candidate, catalog) -> PowerComparison { current, candidate, delta }`，`delta = candidate.total - current.total`。
- 双戒指槽：候选装备的部位为 `Ring` 时，分别与 `Ring1` 和 `Ring2` 两个当前槽位独立比较。

## 6. `GET /api/v1/character`

需要已连接（否则 `409 not_connected`）。响应：

```text
{
  hero: { class: Named|null, primary_stat: {value, name}|null, level, max_hp, current_hp, max_mana, current_mana },
  slots: [ { slot, slot_value, uid, name, asset, category, owner: "character"|"minion", definition, instance_state, instance, power } ... ],  // 13 个
  candidates: [ { container, index, name, asset, category, owner,
                  comparisons: [ { slot, current: PowerScore, candidate: PowerScore, delta } ] } ],
  issues: [..], disclaimer: "换装参考战力仅供参考：…"
}
```

- `Named` 为 `{value, name, label}`（`label` 取物品目录的枚举显示名，可缺省为 `null`）；`definition`/`instance` 字段与快照预览的 `ItemView` 结构一致，词条附 `stat_label`。
- `slots` 中空槽只有 `{slot, slot_value, uid:null, item:null}`；非空槽的 `power` 为该装备词条的参考分。
- `candidates`：取自最近一次快照的背包与仓库（`available` 的容器）：
  - 只取有物品定义、实例为 `Present` 且格子无 `issues` 的装备；若已知英雄职业且 `class_mask & hero_class == 0` 则跳过；
  - 部位映射到目标槽位：`Ring → Ring1、Ring2`；`Weapon/Helm/Chest/Pants/Boots/Belt/Necklace/Shoulder/Gloves/Back/Minion` 为同名槽位；其他部位跳过；
  - 每个目标槽位计算 `compare_affixes(当前该槽词条（空槽为空表）, 候选词条)` 的参考分对比。
- 响应中的 `owner` 由物品定义的 `equip_slot` 是否为 `Minion` 判定。页面最多列出前 200 件候选。

## 7. 前端

- 角色面板：显示职业、主属性、等级、生命/法力、13 个槽位卡片（图标、名称、品质、归属）、选中槽位详情（定义、实例、词条与参考分）；下方列出候选装备及其对各槽位的参考分变化，并可为某件候选装备的某个目标槽位复制一条规则（选择来源规则后调用 `/rules/copy`）。页面醒目展示“仅供参考”的说明。该面板挂在“背包与仓库”页，玩家从主界面可达（见 `parity-ui-spec.md` 第 2.2 节）。槽位与候选对比读取 `power.total`。
- 规则编辑器新增“装备归属”下拉（不限 / 角色装备 / 仆从装备），规则摘要显示归属；旧规则缺省为不限。

## 8. 验收

- 核心：`filter.equip_owner` 的正反例、未知取值路径错误、缺 `Minion` 常量时规则无效、序列化省略；`power` 的权重、百分比折算、未计入计数与比较（单元测试）。
- 游戏：`ObscuredInt/Long/Double` 的往返与篡改检测；`character_live` 示例与 `character_probe` 在实机（单人测试角色夹具：Weapon、Ring1、Ring2、Minion 四槽）上验证读取与词条解码。
- 应用：`/character`（未连接 409、已穿戴槽位、参考分与候选对比、免责声明）、`/rules/copy`（生成 id、部位与归属、冲突、未知来源、未知部位、缺字段）集成测试。
- 前端：`node --test` 覆盖装备归属文本、草稿往返与参考分格式化。

## 9. 已知限制与开放问题

- `Player` 的 7 个属性聚合字典与 `Character` 基础字段本阶段不读取；换装参考分仅按词条权重估算，不等同于游戏面板的实际 DPS/坚韧/恢复。
- Minion 槽装备的词条是否计入角色属性字典未确认；参考估算对 Minion 槽同样计算，界面标注为仆从装备。
- 实机夹具使用单人测试角色；真实高等级角色的多槽位（含强化、宝石孔）待在线角色可用后复核。
