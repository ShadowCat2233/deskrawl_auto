# 规则引擎规范（deskrawl-core，M5a）

`deskrawl-core` 定义物品模型、规则模型、三值判定、可达性校验与预览计算。纯计算：无 I/O、无异步运行时、无平台 API，只依赖 `serde`、`serde_json`、`thiserror`。

M5 分两步：

- **M5a（本文）**：核心模型与规则引擎；`deskrawl-game` 提供枚举目录与快照到核心模型的转换。
- **M5b**：物品显示名与本地化文本的技术预研和实现，另行成文。M5a 的界面标签只用枚举常量名。

## 1. 物品模型

核心模型与 `game-spec.md` 第 3.3 节的快照一一对应，但与读取实现解耦：

```text
Snapshot   { captured_at: String, complete: bool, issues: Vec<String>, containers: Vec<Container> }
Container  { kind: ContainerKind(Inventory | Storage), available: bool, slot_count: u32, slots: Vec<Slot> }
Slot       { index: u32, count: i32, uid: Option<String>, slot_locked: bool,
             item: Option<ItemDef>, instance: InstanceState, issues: Vec<String> }
ItemDef    { item_type: i32, equip_slot: i32, base_rarity: i32, class_mask: i32, max_stack: i32 }
InstanceState = None            // 没有 uid（null 或空字符串，可堆叠物品）
              | Missing         // uid 非空，但注册表中查不到
              | Present(Instance)
Instance   { item_level: i32, rarity: i32, locked: bool, affixes: Vec<Affix>,
             upgrade_level: Option<i32>, is_ancient: Option<bool>, is_black_mist: Option<bool> }
Affix      { stat: i32, kind: i32, value: Option<f32> }   // value 为 None 表示完整性校验失败
```

- 词条数值在核心中用 `f32` 保存，与游戏内存中的位模式一致。
- 快照中的整数是游戏枚举的数值。

## 2. 枚举目录

枚举数值可能随游戏版本重排，所以规则一律按**常量名**保存，判定时经枚举目录解析为数值。

```text
EnumCatalog { enums: BTreeMap<EnumKind, Vec<(String, i64)>> }
EnumKind = ItemType | EquipSlot | Rarity | HeroClass | Stat | ModifierKind
```

- 目录由 `deskrawl-game` 在运行时从 `global-metadata.dat` 读出，对应快照字段的声明类型：
  - 物品定义的 `Type`、`EquipSlot`、`Rarity`、`UsableClasses`；
  - 词条的属性枚举与数值类型枚举。
- 目录不入库，测试使用虚构的枚举名（如 `StatA`、`RarityEpic`），不得出现游戏真实常量名。
- 查询：`value_of(kind, name) -> Option<i64>`；`name_of(kind, value) -> Option<&str>`（同值多名时取声明顺序第一个）。
- 职业是位标志枚举：规则中的职业以名称列表保存，解析为掩码按位或。

## 3. 规则文档

存储于 `deskrawl-store` 的 `Rules` 文档（`config/rules.json`，schema 1）。核心负责解析与校验，store 只做持久化。

```json
{
  "schema": 1,
  "affix_capacity": { "RarityEpic": 4, "RarityLegend": 5 },
  "rules": [
    {
      "id": "r-7f3a9c",
      "name": "高力量武器",
      "enabled": true,
      "action": "lock",
      "filter": {
        "containers": ["inventory", "storage"],
        "item_types": ["TypeWeapon"],
        "equip_slots": [],
        "rarities": ["RarityLegend"],
        "classes": [],
        "level": { "min": 800, "max": null },
        "locked": null,
        "ancient": null
      },
      "stats": [
        { "stat": "StatA", "kind": null, "op": "gte", "value": 10.0 },
        { "stat": "StatB", "kind": "KindPercent", "op": "between", "value": 0.05, "value2": 0.2 }
      ],
      "min_hits": 2
    }
  ]
}
```

### 3.1 字段约束

| 字段 | 约束 |
| --- | --- |
| `rules` | 0–200 条；`id` 互不相同 |
| `id` | `^[a-z0-9][a-z0-9-]{0,63}$` |
| `name` | 去除首尾空白后 1–64 个字符，不含控制字符 |
| `action` | `lock`、`move_to_storage`、`move_to_inventory`、`mark`（`mark` 只在预览中标记，不产生写操作） |
| `filter.*` 列表 | 空列表表示不限；元素不得重复；名称必须能在枚举目录中解析（见 3.3） |
| `filter.containers` | 元素为 `inventory` 或 `storage` |
| `filter.level` | `min`、`max` 为整数或 `null`，都给出时 `min <= max` |
| `filter.locked`、`filter.ancient` | 布尔或 `null`（不限）。`locked` 指装备实例的锁定标志 |
| `stats` | 0–16 条 |
| `stats[].op` | `gte`、`lte`、`between`；`between` 必须给出 `value2` 且 `value <= value2`，其他运算不得给出 `value2` |
| `stats[].value`、`value2` | 有限数（非 NaN、非无穷），按 `f32` 舍入后保存与比较 |
| `stats[].kind` | 数值类型名或 `null`（不限） |
| `min_hits` | 整数，`0 <= min_hits <= stats.len()`；`stats` 非空时至少为 1 |
| `affix_capacity` | 键为品质名，值为 1–32 的整数；可为空对象 |

- 未知字段一律拒绝。
- 完全相同的两条 `stats` 条件视为重复，拒绝。
- 错误信息为简体中文，并带 JSON 路径，如 `rules[3].stats[1].value2：between 必须提供上限`。
- 一次校验返回全部错误，而不是遇到第一个就停止。

### 3.2 可达性

保存前必须校验 `min_hits` 理论上可达。用户需求：不允许保存永远不可能命中的规则。

- 规则限定了品质（`filter.rarities` 非空），并且这些品质**全部**在 `affix_capacity` 中有值时，取其中最大的容量 `C`；否则不做容量校验。
- 一条词条只有一个属性和一个数值，因此只能满足同一属性（且数值类型相容）下取值区间有公共点的那些条件。
- 计算 `C` 条词条最多能同时满足的条件数 `max_hits(C)`，必须精确：
  - 按（属性、数值类型）分组；`kind` 为 `null` 的条件可以与该属性任一数值类型的词条匹配；
  - 每条词条选择一个属性、一个数值类型和一个取值，计入它满足的条件；
  - 条件数不超过 16，可以用穷举或动态规划，但必须与暴力枚举的结果一致（属性测试）。
- 若 `min_hits > max_hits(C)`，报错：`品质 RarityLegend 最多 5 条词条，这些条件最多同时命中 3 条，命中数量至少为 4 无法达成。` 文案中的品质名（取枚举常量名）和数字按实际填写。品质有多个时，品质名列出容量最大的那个。

另外提供 `observed_capacity(snapshot, catalog) -> BTreeMap<String, u32>`：统计快照中每个品质装备实例出现过的最多词条数，供界面建议 `affix_capacity`。核心不内置任何品质的容量数值。

### 3.3 解析

`RuleSet::compile(doc, catalog) -> Result<CompiledRuleSet, Vec<RuleError>>`：

- 结构与字段约束错误（3.1）、可达性错误（3.2）阻止保存。
- 名称无法在目录中解析（例如游戏更新后改名）是**编译**错误，但不阻止加载文档：对应规则标记为 `invalid`，预览中列出原因，不参与判定。
- 只要有任一已启用规则为 `invalid`，`CompiledRuleSet::write_allowed()` 为 `false`。M7 的写操作必须检查它。

## 4. 三值判定

判定结果 `Verdict = Match | NoMatch | Unknown(reasons)`。核心原则：**数据缺失只会导致 `Unknown`，永远不会因此得出 `Match`；只有 `Match` 才会产生写操作。**

单条规则对单个格子的判定顺序：

1. 容器不在 `filter.containers` 中：`NoMatch`。
2. 格子 `item` 为 `None` 或格子有 `issues`：`Unknown`。
3. 物品定义层面的过滤（类型、部位、职业：规则职业掩码与物品 `class_mask` 有交集）：不满足即 `NoMatch`。
4. 需要装备实例的过滤与条件：`level`、`locked`、`ancient`、任一 `stats` 条件，或 `rarities`（见第 5 步）。
   - `InstanceState::None`：`NoMatch`（可堆叠物品不是装备）。
   - `InstanceState::Missing`：`Unknown`。
   - `ancient` 有值而实例 `is_ancient` 为 `None`：`Unknown`。
5. 品质：有实例时用实例 `rarity`，否则用物品定义的 `base_rarity`。
6. 过滤全部满足后，计算条件：
   - 某条件为“真”：存在一条词条，属性相同、数值类型相容、`value` 非空且满足运算（`gte`：`v >= value`；`lte`：`v <= value`；`between`：`value <= v <= value2`，以 `f32` 比较）。
   - 某条件为“未知”：不为真，且存在属性相同、数值类型相容、`value` 为空的词条。
   - 其余为“假”。
   - 记 `hits` 为真的条数，`unknown` 为未知的条数：`hits >= min_hits` 为 `Match`；`hits + unknown >= min_hits` 为 `Unknown`；否则为 `NoMatch`。
   - `stats` 为空时，过滤满足即 `Match`。

关于 `Missing`：M5a 实测中观察到的 30 个“有 uid 却查不到实例”的格子，按 M7 预研（`write-spike.md` 第 2 节）是 uid 为空字符串的宝石（`max_stack` 999）。游戏只在 uid 非空时查找装备实例，空字符串与 null 等价，所以这些格子本来就没有实例。快照把空字符串 uid 读为 `None`，实例状态为 `InstanceState::None`。`Missing` 只用于 uid 非空却查不到实例的格子；这在正常游戏中不应出现，出现时判定为 `Unknown`，不做推断，并按 4.1 阻断其后的规则。

每次判定同时返回解释：每条过滤与条件的结果和对应词条下标，供界面展示命中原因。

### 4.1 规则组合

格子的最终结果按规则顺序（文档中的顺序）合并，只考虑已启用且有效的规则：

- 依次判定。遇到第一个 `Match` 时，若它之前没有任何 `Unknown`，最终结果就是该规则的动作。
- 若在第一个 `Match` 之前出现了 `Unknown`，最终结果为 `Unknown`：前面那条规则如果实际命中，本应由它决定动作，因此不执行任何动作。
- 全部 `NoMatch` 时最终结果为“无规则命中”。

## 5. 预览

`preview(snapshot, compiled, catalog) -> Preview`，纯函数：

```text
Preview {
  complete: bool,                 // 快照不完整时为 false
  slots: Vec<SlotPreview { container, index, outcome, rule_id: Option<String>, action: Option<Action>,
                           planned: bool, explanations: Vec<RuleExplanation> }>,
  per_rule: Vec<{ rule_id, matched, unknown }>,
  totals: { matched, unknown, no_match, planned_writes },
  invalid_rules: Vec<{ rule_id, reasons }>,
}
```

- 只列出非空格子，顺序为：先背包，后仓库，各自按格子下标排序。
- `planned` 表示这一格会产生写操作，必须同时满足：
  - 最终结果是 `Match`，动作不是 `mark`；
  - 动作有实际效果：已锁定的物品执行 `lock`、已在仓库的物品执行 `move_to_storage`、已在背包的物品执行 `move_to_inventory`，都不算写操作。
- 序列化为 JSON 时，枚举值附带常量名（如 `"rarity": {"value": 3, "name": "RarityLegend"}`），供界面直接显示。

## 6. 快照转换（deskrawl-game）

- `deskrawl-game` 新增依赖 `deskrawl-core`（`architecture.md` 已允许），提供：
  - `EnumCatalog` 构建：从 M3a 的 metadata 解析结果读取第 2 节所列枚举的常量名与数值；
  - 快照到 `deskrawl_core::Snapshot` 的转换。
- 现有快照 JSON 输出格式不变。
- `examples/snapshot.rs` 增加 `--rules <rules.json>` 参数：给出时用实时快照与规则文档计算预览，并打印摘要。

## 7. 验收

- 规则文档：每条约束各有正反例；错误带路径；多错误一次返回；未知字段拒绝；JSON 往返不变。
- 可达性：
  - `max_hits` 与暴力枚举一致（随机条件集、随机容量，至少 2000 组）；
  - 同属性区间相交与不相交、`kind` 为 `null` 与具体值混用的例子；
  - 用户需求的例子：容量 1、两个不同属性条件、`min_hits = 2` 必须报错。
- 三值判定属性测试（随机生成格子与规则，至少 5000 组）：
  - 把任一词条 `value` 置为 `None`，结果不会从 `NoMatch`/`Unknown` 变为 `Match`；
  - 把 `Unknown` 涉及的空值替换为任意具体值，结果只会落在 `Match` 或 `NoMatch` 中，并且与 `Unknown` 的定义一致；
  - 组合层面：存在前置 `Unknown` 时不产生写操作。
- 夹具快照预览测试：在 `crates/deskrawl-core/tests/fixtures/` 放虚构的快照与规则 JSON（虚构枚举名与数值，不含任何游戏导出数据），断言完整预览输出。
- `deskrawl-game`：`EnumCatalog` 构建在 `DESKRAWL_GAME_DIR` 下测试：6 个枚举都存在且非空，属性枚举常量数与 M3a 一致。实时测试在 `DESKRAWL_GAME_LIVE=1` 下把实时快照转换并对空规则集预览，`totals.matched == 0`。
- 质量门槛全绿。
