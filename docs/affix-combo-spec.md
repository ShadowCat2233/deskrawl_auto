# 词条组合规则规范（M15 对齐补齐，AC1）

本文规定“按装备组织的词条组合”数据模型、三值判定、文档操作、HTTP 接口与前端交互。本规范为独立撰写的功能需求，不引用任何外部助手项目的源码、界面原文或资源。

## 1. 定位与既有规则的关系

- 既有通用规则（`rules.json`，schema 1）保持不变。词条组合是独立文档 `config/affix-combos.json`（`DocumentKind::AffixCombos`，schema 1，JSON，原子写与替换前备份沿用 `store-spec.md`）。
- 词条组合按“装备分组 → 多个命名组合”组织。每个命名组合独立描述主词条、副词条、随机词条池三组条件及各自的命中门槛，比单一 `min_hits` 的通用规则表达力更强。
- 词条组合不写游戏内存，也不直接绕过既有写入门禁：预演为纯只读；对预演命中的锁定动作项，由前端收集格子列表后走既有 `/inventory/lock` 接口（预演 `dry_run` → 用户确认 → `apply`、存档备份、首次单件限制与回执全部复用）。

## 2. 数据模型与校验（`AffixComboDoc`）

顶层对象只允许 `schema`（固定 `1`）与 `groups`（数组，缺省为 `[]`），拒绝任何未知字段。

### 2.1 装备分组 `AffixComboGroup`

| 字段 | 类型 | 约束 |
| --- | --- | --- |
| `equip_slot` | 字符串（必需） | 装备部位枚举常量名；非空，长度 ≤ 64；编译时须在 `EnumKind::EquipSlot` 中存在 |
| `asset` | 字符串或 `null`（可选，缺省 `null`） | 具体装备资源名；非空字符串（去除首尾空白后非空，原样保留）且字符数 ≤ 128；`null` 表示该部位通用分组 |
| `combos` | 数组（可选，缺省 `[]`） | 该分组下的命名组合；每组 ≤ 50 个 |

- 分组唯一键为 `(equip_slot, asset)`（区分 `null` 与字符串）；同一文档内不得出现两个键相同的分组。
- 分组总数 ≤ 200；全文档组合总数 ≤ 1000。
- 序列化时固定输出 `{"equip_slot": ..., "asset": ..., "combos": [...]}`（`asset` 为 `null` 也输出）。

### 2.2 命名组合 `AffixCombo`

| 字段 | 类型 | 约束与默认 |
| --- | --- | --- |
| `id` | 字符串（存储文档中必需） | 格式同通用规则 id（首字符小写字母或数字，其余小写字母/数字/`-`，长度 ≤ 64）；全文档唯一。`/save` 与预演 `draft` 的输入允许省略或传空串，由接口层分配最小未占用的 `combo-N`（`N` 从 1 起）后填入再调用 `from_value` 校验；导入文档中的组合必须自带合法唯一 `id` |
| `name` | 字符串（必需） | 去除首尾空白后字符数 1–64；序列化保留去除首尾空白后的文本 |
| `enabled` | 布尔（可选，缺省 `true`） | 仅启用组合参与“全部预演” |
| `action` | 字符串（可选，缺省 `"lock"`） | 只允许 `"lock"` 或 `"mark"`；`"mark"` 只标记不进入锁定清单 |
| `rarities` | 字符串数组（可选，缺省 `[]`） | 品质枚举常量名；空数组表示不限品质；编译时每个常量须在 `EnumKind::Rarity` 中存在 |
| `main` | 条件数组（可选，缺省 `[]`） | 主词条条件；每条条件格式与 `StatCondition` 完全相同；要求**全部命中** |
| `sub` | 条件数组（可选，缺省 `[]`） | 副词条条件数组 |
| `sub_min_hits` | 整数（可选，缺省 `sub.len()`） | 副词条至少命中条数；范围 `0..=sub.len()`（缺省即副词条全要） |
| `pool` | 条件数组（可选，缺省 `[]`） | 随机词条池条件数组 |
| `pool_min_hits` | 整数（可选，缺省 `0`） | 随机词条池至少命中条数；范围 `0..=pool.len()`；`0` 表示不约束随机词条池 |

- 条件格式与校验完全复用 `StatCondition`：`{stat, kind, op, value, value2?}`，`stat` 非空字符串，`kind` 为字符串或 `null`，`op` 为 `gte`/`lte`/`between`，数值为有限浮点数，`between` 必须提供 `value2` 且 `value <= value2`，`gte`/`lte` 不得提供 `value2`；同一池内不允许完全相同的条件。
- 单个条件池 ≤ 16 条（`MAX_STATS`）；三个池条件总数 ≤ 32 条。
- 序列化输出全部字段（含 `id`、`enabled`、`action`、`rarities`、`main`、`sub`、`sub_min_hits`、`pool`、`pool_min_hits`）。

## 3. 编译与三值判定

- `AffixComboDoc::from_value(value: &Value, affix_capacity: &BTreeMap<String, u32>) -> Result<Self, Vec<RuleError>>`：
  - 先做顶层/分组/组合结构检查，错误一次性收集，路径形如 `groups[0].combos[1].sub_min_hits`（根错误用 `$`）。
  - 各池条件与 `rarities`、`action` 的解析通过构造临时 `RuleSet`（`min_hits` 设为该池门槛，`filter.equip_slots` 填 `[equip_slot]`，`filter.rarities` 填 `rarities`，`action` 用 `"mark"` 解析条件后替换）调用 `RuleSet::from_value` 完成，错误路径中 `rules[0].stats` / `rules[0].filter.rarities` 前缀改写为对应组合路径（`stats` → `main`/`sub`/`pool`，`min_hits` → `sub_min_hits`/`pool_min_hits`）。
  - `affix_capacity` 传入非空时，`RuleSet::from_value` 会按 `rarities` 做容量可达性校验；`rarities` 为空时传空 map 跳过单品质容量耦合（避免对跨品质组合误判）。
- 名称编译 `AffixComboDoc::compile(&self, catalog: &EnumCatalog) -> Vec<CompiledComboEntry>`：
  - 每个组合独立编译，结果 `status` 为 `RuleStatus`（复用 `Valid(CompiledCombo)` / `Invalid(Vec<RuleError>)`）；某组合常量名无法解析只影响该组合，不影响文档加载或其它组合判定。
  - `CompiledCombo` 含 `equip_slot: i64`、`asset: Option<String>`、三个 `CompiledRule`（main/sub/pool，均只填 `equip_slots`、`rarities` 与各自 `stats`/`min_hits`，其余过滤字段为空/None）及门槛。
- 单格判定 `evaluate_combo(compiled: &CompiledCombo, group: &AffixComboGroup, container: ContainerKind, slot: &Slot) -> ComboEvaluation`：
  - 输出 `{verdict: Verdict, matched_affixes: Vec<u32>}`，其中 `verdict` 为 `Match` / `NoMatch` / `Unknown(Vec<String>)`（复用 `eval::Verdict`）。
  - 先判格子基本数据：`slot.item` 缺失或 `slot.issues` 非空 → `Unknown`；部位不等于 `group.equip_slot` 值 → `NoMatch`。
  - `asset` 过滤：`group.asset` 为 `Some(want)` 时，`item.asset` 为 `None` → `Unknown(["物品资源名未解析"])`，不等于 `want` → `NoMatch`；`group.asset` 为 `None` 时不按资源名过滤。
  - 三个子池分别调用 `eval::evaluate`（对当前 `container` 与 `slot`）：
    - main：`main` 为空视为 `Match`，否则取 main 子规则判定 `verdict`；
    - sub：`sub_min_hits == 0` 视为 `Match`，否则取 sub 子规则判定 `verdict`；
    - pool：`pool_min_hits == 0` 视为 `Match`，否则取 pool 子规则判定 `verdict`。
  - 按三值逻辑与合并：任一 `NoMatch` → `NoMatch`；否则任一 `Unknown` → `Unknown`（拼接各池原因）；全部 `Match` → `Match`。`matched_affixes` 收集所有为 `Tri::True` 的条件在子判定中给出的词条下标（去重排序，供界面高亮）。
  - 因各子规则的 `filter.rarities` 相同，`evaluate` 内部对 `rarities` 的检查在各池一致，最终合并结果等价于“品质匹配且三池分别满足各自门槛”。

## 4. 文档操作纯函数（`rules_ops` 同层的 `affix_combo_ops`）

所有修改函数输入当前文档与参数，返回新文档与操作结果，不写盘；错误映射为 `AppError`：

- `save_combo(doc, group_ref, combo_value, catalog) -> Result<(AffixComboDoc, String, bool), AppError>`：
  - `group_ref` 为 `{equip_slot, asset?}`（字符串或 null，缺省 null）。`equip_slot` 必填非空字符串。
  - `combo_value` 为组合对象（`id` 可缺省或空串表示新建；若提供非空 `id` 且已存在，则原位替换该组合，但要求它当前就在 `group_ref` 指定的分组中，否则返回 400 `组合 id 已存在于其他装备分组`，防止误移动）。
  - 新组合 `id` 缺省时分配最小未占用 `combo-N`。新组合追加到目标分组 `combos` 末尾；目标分组不存在时新建并追加到 `groups` 末尾。返回 `(新文档, id, 是否新建)`。
  - 保存时若传入 `catalog` 为 `Some`，编译结果必须全部 `Valid`（本组合），否则返回 `RuleInvalid` 并把路径改写为 `combo.*`。
- `delete_combos(doc, ids: &[String], groups: &[GroupKey]) -> Result<(AffixComboDoc, usize), AppError>`：
  - `ids` 与 `groups` 至少一个非空，否则 400；`ids` 中不得重复，且每个 id 都必须存在，否则 404 `NotFound`。
  - `groups` 中每个分组键也必须存在，否则 404。同时满足删除：组合 id 在 `ids` 中，或所在分组键在 `groups` 中。删除后清理所有空分组（`combos` 为空的组从 `groups` 移除；原本就空且未被显式指定的分组保留原样即可——统一清理空分组更干净，规定统一清理 `combos` 为空的分组）。返回 `(新文档, 删除的组合条数)`。
- `copy_combos(doc, source_ids: &[String], source_group: Option<GroupKey>, targets: &[GroupKey], mode: ImportMode, snapshot: Option<&Snapshot>) -> Result<CopyResult, AppError>`：
  - 源集合：若 `source_ids` 非空则按文档顺序取这些 id（每个必须存在，否则 404）；否则若 `source_group` 为 `Some` 取该分组全部组合（分组必须存在，否则 404）；否则 400。源集合为空（分组内无组合）时返回 400。
  - 目标集合：若 `targets` 非空，直接使用；否则（隐式同部位目标）要求提供 `snapshot`（未提供或未连接时返回 400 `隐式同部位复制需要当前游戏快照，请显式指定 targets`），对每个源分组收集快照所有容器中出现过的 `(equip_slot == 源分组.equip_slot值 的枚举常量名, item.asset 为 Some(a))` 去重集合，剔除与源分组自身 `asset` 相同的项，生成目标键 `asset: Some(a)`。快照无可解析资源名的同部位物品且无其它显式目标时不报错，只要最终目标列表非空即可；若最终目标列表为空返回 400 `没有可复制的目标装备分组`。
  - **同部位限制**：对源分组 `G` 的每个组合，只允许复制到 `targets` 中 `equip_slot == G.equip_slot` 的目标分组。若某源分组在目标列表中没有任何同部位目标，返回 400 `目标列表中没有与源部位 <equip_slot> 相同的装备分组`。
  - 执行：按目标分组键定位或新建分组（保持目标列表首次出现顺序追加新组）：
    - `Append`：把该目标对应的每个源组合克隆为副本，分配全文档未占用的新 `id`，追加到目标分组末尾；目标分组内已有同 `name` 组合不去重（用户显式追加）。同一源组合复制到 N 个目标会产生 N 个不同新 id。
    - `Replace`：先把该目标分组原有 `combos` 清空，再放入按源集合顺序排列的副本；副本 id 分配规则：源 `id` 若未被“已保留的其它分组组合”或“本次已分配副本 id”占用则保留源 `id`，否则分配最小未占用 `combo-N`（多源映射同一目标时按顺序处理，不互相覆盖）。
  - 返回 `{copied: usize, created_groups: usize, document: AffixComboDoc}`，并保证结果通过 `from_value` 全量结构校验。
- `import(doc, document: &Value, mode: ImportMode) -> Result<(AffixComboDoc, usize, Vec<(String, String)>), AppError>`：
  - 先用 `from_value(document, &BTreeMap::new())` 单独校验导入文档（`schema` 必须为 1，`groups` 可空），错误加前缀 `document`（`$` → `document`）。
  - `Replace`：直接以导入文档替换（保持导入内各组合原 id，因文档内部已校验唯一），`imported` = 导入组合总数。
  - `Append`：按分组键把导入分组并入现有分组；同分组键合并 `combos`，新分组追加到末尾；导入的每个组合若 `id` 与目标文档当前已占用 id 冲突，则改名为最小未占用的 `<原 id>-N`（`N` 从 2 起，超长截断原 id 至 `64 - suffix.len()` 字符，仅限 ASCII 故按字节截断安全）或 `combo-N`（原 id 为空不可能发生，因 `from_value` 已要求非空唯一 id），记录 `(原 id, 新 id)` 到 `renamed`；返回 `(新文档, 导入组合数, renamed)`。
- `preview` 参数过滤 `select(doc, ids: Option<&[String]>)`：未传 `ids` 或 `null` 时选全部 `enabled == true` 的组合；传 `ids` 时按给定 id 选（不存在的 id 返回 404，允许预演禁用组合以便调试）。

## 5. HTTP 接口（挂载于 `/api/v1/affix-combos`）

| 方法 | 路径 | 请求体 | 成功响应 |
| --- | --- | --- | --- |
| GET | `/affix-combos` | — | `{document, revision, status: [{id, valid, errors}], document_status}`；未连接枚举目录时 `valid` 为 `null`、`errors` 为 `[]`（与 `/rules` 一致） |
| POST | `/affix-combos/save` | `{group: {equip_slot, asset?}, combo: {...}, expected_revision}` | `{combo_id, created, document, revision}`；已连接时校验名称可解析 |
| POST | `/affix-combos/delete` | `{ids?: [...], groups?: [{equip_slot, asset?}], expected_revision}` | `{deleted, document, revision}` |
| POST | `/affix-combos/copy` | `{source_ids?: [...], source_group?: {equip_slot, asset?}, targets?: [{equip_slot, asset?}], mode: "append"|"replace", expected_revision}` | `{copied, created_groups, document, revision}`；隐式目标读取当前内存快照 |
| POST | `/affix-combos/import` | `{document: {...}, mode: "append"|"replace", expected_revision}` | `{imported, renamed: [{from, to}], revision}` |
| GET | `/affix-combos/export` | — | `200` JSON 附件，`Content-Disposition: attachment; filename="affix-combos.json"`，正文为格式化后的 `document`（含尾部换行，与 `/rules/export` 一致） |
| POST | `/affix-combos/preview` | `{ids?: [...], draft?: {group: {...}, combo: {...}}}` | `{captured_at, combos: [...]}`，见下 |

- 所有写接口走 `documents` 互斥锁 + `check_revision(DocumentKind::AffixCombos, expected_revision)`；`expected_revision` 缺失/非字符串返回 400；不符返回 409 `conflict`。写盘用 `store.save_as(DocumentKind::AffixCombos, &doc)`，成功后更新 `inner.affix_combos` 与 `inner.affix_combos_status = DocStatus::Ok` 并调用 `publish_state()`。
- 日志（`app.log`）category 用 `"affix_combos"`，事件名：`affix_combo_saved`、`affix_combos_deleted`、`affix_combos_copied`、`affix_combos_imported`；detail 记录 revision 与数量，不记录完整词条数值或游戏文本。
- `/state` 的 `documents` 增加 `"affix_combos": inner.affix_combos_status`；前端 `documentWarnings` 增加对应提示（标签“词条组合”）。
- 文档损坏或版本过新启动时：以默认空文档运行，`document_status` 为 `"corrupt"` / `"too_new"`，文件不被覆盖（写入仍按存储层 `TooNew`/备份规则处理；`corrupt` 文件由 `save_as` 先备份再替换，与规则页一致）。

### 5.1 预演输出结构

`POST /affix-combos/preview` 为纯只读（不开钩子、不写盘、不联网）：
- 要求已连接且存在当前快照与枚举目录，否则返回 `AppError::NotConnected`（409）。
- `draft` 与 `ids` 互斥，同时非空传 `400`。
- `draft`：格式 `{group: {equip_slot, asset?}, combo: {...}}`，`combo.id` 可缺省（用 `"draft"` 作为临时 id，若是合法 id 则用其自身）。临时把分组与组合组装成单组 `AffixComboDoc` 校验（错误路径改写为 `draft.group` / `draft.combo`），编译要求 `Valid`（失败返回 400 `rule_invalid`，路径前缀 `combo.`），对该单个组合求值（忽略其 `enabled`）。
- 非草稿：按 `select` 规则选取组合，取编译状态为 `Valid` 且（`ids` 未指定时 `enabled`）的组合进行求值；若所选组合含 `Invalid`（名称解析失败），在输出该组合项中标记 `invalid: true` 与 `errors` 数组，`matched`/`unknown` 为 0、`items` 为空，不中断其它组合预演。
- 对每个待评估组合，遍历快照所有容器的所有非空格子：
  - 先跳过非装备实例（`InstanceState::Present` 之外的格子直接跳过，不进入该组合 items）；
  - 调用 `evaluate_combo`；`verdict` 为 `Match` 或 `Unknown` 的格子加入 `items`（`NoMatch` 不列出）；
  - 每格对象：`{container: "inventory"|"storage", index, uid, uid_digest, locked, name, asset, equip_slot, rarity, verdict: "match"|"unknown", reasons: [...]}`；`uid_digest` 由 `deskrawl_game::uid_digest(uid)` 计算（无 uid 为 `null`）；`name` 取物品目录当前语言显示名，取不到回退 `asset`，再回退 `"物品#<index>"`；`locked` 用 `slot.is_locked()`；`equip_slot` 与 `rarity` 为 `{name, label}`（无目录 label 时用常量名或 `null`）。
  - 每组合最多列出 500 条 `items`，超出时截断并置 `truncated: true`（`matched_count` 与 `unknown_count` 统计全部命中数，不受截断影响）。
  - 组合输出项：`{id, name, enabled, action, group: {equip_slot, asset}, valid: bool, errors: [...], matched_count, unknown_count, truncated, items}`。
  - 顶层返回 `{captured_at, snapshot_complete, selected: <评估的组合数>, combos: [...]}`。

## 6. 前端界面（新标签页“词条组合”）

- 在 `规则` 标签后新增 `tab-combos`（`data-tab="combos"`，面板 `panel-combos`），`app.js` 注册 `createCombos`，纯逻辑拆到 `combos-logic.js`（无 DOM 依赖，供 Node 测试直接 import），DOM 全部使用 `dom.js` 的 `el`/`button`/`select`/`field`/`confirmDialog`（严禁 `innerHTML` 等）。
- 功能：
  1. 顶部栏：刷新、新建组合、导入（文件选择 `.json` + 追加/替换模式 + 确认）、导出 JSON、对勾选组合或全部启用组合执行“预演”。
  2. 部位筛选与分组浏览：按部位下拉过滤分组；每个分组卡片显示部位显示名与目标（具体资源名或“部位通用”）、组合数量，提供“整组复制”按钮；组内每个命名组合一行卡片：勾选框、启用复选框（切换即调 save）、名称、动作标签、品质、主/副/池要求摘要（`属性名 >= 值` 列表与门槛）、命中统计（有最近预演结果时）、按钮“编辑”“复制”“删除”（勾选多个后顶部“批量删除所选”）。
  3. 编辑器（内嵌面板）：目标部位下拉（`EquipSlot` 枚举，显示 label）；目标资源名输入（`datalist` 列出当前快照中该部位出现过的所有 `asset`，可留空表示部位通用）；名称；动作（锁定/仅标记）；品质多选（复选框）；三池条件编辑器（每条：属性下拉（`Stat` 常量 + label）、数值类型下拉（不限 + `ModifierKind`）、运算下拉、数值 1、数值 2（between 时显示）、删除条件按钮；每池“添加条件”按钮）；`sub_min_hits` 与 `pool_min_hits` 数字输入（实时按池长度夹取提示，提交前在 JS 端做基本校验：`name` 非空、`sub_min_hits` 在 `0..=sub.length` 整数、`pool_min_hits` 在 `0..=pool.length` 整数、`between` 上下限齐全且下限 ≤ 上限）。保存带当前 `revision`；成功后刷新列表并关闭编辑器；409 冲突提示重新加载。
  4. 复制对话框：显示源（单个组合或整组）；目标模式选择：“自动复制到快照中同部位的其它装备（按资源名）”或“指定目标装备分组列表”（可输入多个目标资源名，留空表示部位通用分组；要求源部位一致）；模式“追加（保留目标原有组合）/ 替换（清空目标原有组合）”。提交 `/copy`。
  5. 预演结果区：按组合分块列出命中/未知格子表格（位置、名称、品质、锁定状态、判定、原因），支持勾选单个组合的结果；底部按钮“对所选组合的锁定命中项预演并锁定”：收集所选组合中 `action === "lock"` 且 `verdict === "match"` 且 `!locked` 的去重格子 `{container, index, uid_digest}`，超过 `MAX_BATCH`（以 `/state` 或前端常量 50 为准，超限给出提示并截断到 50）时明确提示截断数；调用 `previewThenApply(ctx, {path: "/inventory/lock", body: {items}, title: "词条组合命中锁定"})`。
- 未连接游戏时：文档管理（增删改、复制、导入导出）仍可用；编辑器属性下拉若无 `/catalog`（未连接时 catalog 返回 not_connected）提供文本输入回退（`<input list=...>` 配空 datalist，允许直接填常量名）；预演按钮在未连接时禁用并提示“连接游戏后可预演词条组合”。
- 安全与测试：
  - `view-combos.js` 与 `combos-logic.js` 加入 `deskrawl-http` 的 `scripts_avoid_html_injection_and_eval` 扫描列表。
  - 新增 `web-tests/combos.test.mjs` 覆盖纯逻辑函数。
  - 更新 `logic.js` 的 `documentWarnings` 与 `logic.test.mjs`（含 `affix_combos` 警告与不传 `affix_combos` 时向后兼容——`names` 映射检查 `documents[key]`，缺省 undefined 不告警，因此旧测试断言长度不变仍然成立，只需新增覆盖）。

## 7. 验收标准

- `cargo test -p deskrawl-core affix_combo` 覆盖：结构校验（重复分组键、重复 id、未知字段、min_hits 越界、负数与非整数、三池超 16、总数超 32、between 边界与重复条件、name 长度）、默认值（sub_min_hits 默认全中、pool_min_hits 默认 0）、编译名称解析失败隔离、三池三值判定（main 全中、sub 部分命中门槛、pool 0 不约束、Unknown 传播与 NoMatch 优先、asset 匹配与 asset 缺失 Unknown、rarity 过滤）、序列化往返一致。
- `cargo test -p deskrawl-app --test affix_combos` 覆盖：7 个端点的正常往返、乐观锁 409、坏 id/跨分组替换报错、复制同部位过滤与隐式快照目标（FakeBackend 快照含 `blade_alpha` 与 `SlotHand`）、append 生成新 id 与 replace 清空目标组、导入合并改名与 `document.` 错误路径、导出附件头、未连接预演 409、草稿预演、鉴权（新端点加入 `api.rs` `ENDPOINTS`）、损坏文档状态在 `/state` 与 `GET` 中如实呈现且不自动覆盖。
- `cargo fmt --all -- --check`、全工作区 `clippy --all-targets --locked -D warnings`、工作区测试与全部 Node 测试通过。
