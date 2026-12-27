# M16 规范（草案）：宝石 10 合 1 原生制作与战斗技能预设自动切换

本文只依据 `m16-native-spike.md`（本仓库自研只读预研证据）与既有架构规范撰写，供实现组按洁净室流程实现。未实施前 `roadmap.md` M15 行保持“进行中”，不得提前标已完成。

## 1. 总体隔离原则（沿用 D-026 / D-037 模式）

- **不改** `ManagedActions`（33/9/29/13）与 `M14Actions`（19/8/51/3）固定集合；**不改** `M14QueryKind` 1..=8。
- 新增 `actions.json` 可选段 `m16`（`M16Actions`），使用独立 `ArmM16` 命令与独立组件状态槽，`NativeSessionCache` 增加 `m16_armed`（若开 `ArmManaged` 或 `ArmM14` 各自独立补发逻辑互不干扰）。
- 协议版本保持 v4（共享块 64 KiB 与结果区不变），`CommandKind` 在现有最大值之后顺延追加新枚举值（不改动已有编号）：`ArmM16`、`M16Query`、`M16CraftRecipe`、`M16EquipSkill`。组件解码遇到未知 `kind` 仍按原规则拒绝；旧宿主对新组件与新宿主对旧组件须靠 `actions.json.m16` 段缺失或 `ArmM16` 结果拒绝而安全报错，绝不按旧偏移错译参数。
- 协议载荷只携带**资源名/技能 key/整数/布尔**，绝不携带裸对象指针、方法地址或任意字段偏移（所有偏移、方法句柄与单例信息由 `actions.json.m16` 白名单经 `ArmM16` 校验后装入组件固定表）。

## 2. `M16Actions` 白名单定稿（由 `deskrawl-game` 新增 `m16_entries.rs` 本机推导生成并校验）

`M16Actions` 精确包含 **7 方法、3 单例、12 字段、固定整型常量表**（`const ALL` 数组长度断言 + `deny_unknown_fields`）。所有偏移与类/方法句柄由生成期按 metadata 推导，组件在 `ArmM16` 时逐项核对签名（参数类型全名、返回类型全名、是否静态）与字段偏移，不符即拒绝装载。

### 2.1 `M16MethodKey`（7 项）

| 键 | `ManagedMethodMode` | 目标类与精确签名 | 生成期结构定位规则 |
| --- | --- | --- | --- |
| `craft_can_craft` | `Static` | `fb` `(RecipeData) -> System.Boolean`（`die`） | 先按 `RecipeData`（未混淆类名 `RecipeData`）的参数签名集合定位 `fb`：全类型扫描，要求类恰好有 8 个方法、全部 `is_static=true` 且实例字段数为 0，且这 8 个方法第一参数类型名均为 `RecipeData`。该类恰有 2 个 `(RecipeData)->Boolean` 方法（`die`、`dil`）；`die` 为其中**直接调用该类 5 个 `(RecipeData)->Int32` 方法之一（`dii`）**者（反汇编已核实 `die` 在 VA `0x1807fe138` 调用 `dii`）。生成期用 IL 指令/方法体调用目标 token 计数做唯一性核验：恰好 1 个候选才通过，否则报错不生成。 |
| `craft_execute` | `Static` | `fb` `(RecipeData, System.Int32) -> System.Boolean`（`dij`） | 上述 `fb` 类中唯一签名 `(RecipeData, System.Int32)->System.Boolean` 的方法（实机唯一为 `dij`）。 |
| `ability_by_key` | `Singleton`（receiver `ability_book`） | `PlayerAbilityBook` `(System.String) -> AbilityData`（`bfh`） | `PlayerAbilityBook` 类内唯一 `(String)->AbilityData` 实例方法（反汇编核实读 `[this+0x40]` 即 `mza` 字典 `TryGetValue`）。 |
| `ability_is_learned` | `Singleton`（receiver `ability_book`） | `PlayerAbilityBook` `(AbilityData) -> System.Boolean`（`bfi`） | `PlayerAbilityBook` 类内唯一 `(AbilityData)->Boolean` 实例方法（实机该类仅此一个此签名方法，反汇编读 `myx` 字典值 `>=1`）。生成期若发现多于 1 个则报错。 |
| `ability_level` | `Singleton`（receiver `ability_book`） | `PlayerAbilityBook` `(AbilityData) -> System.Int32`（`bfj`） | `PlayerAbilityBook` 类内唯一 `(AbilityData)->Int32` 实例方法（用于回执显示技能等级）。 |
| `ability_slot_get` | `Dynamic` | `PlayerAbilityController` `(System.Int32) -> AbilityData`（`bgs`） | `PlayerAbilityController` 类内唯一 `(Int32)->AbilityData` 实例方法（`0x60001de`）；`executor` 的 `Dynamic` 模式由组件在回调内传入 `PlayerAbilityController` 对象接收者。 |
| `ability_slot_equip` | `Dynamic` | `PlayerAbilityController` `(System.Int32, AbilityData) -> System.Boolean`（`bgx`） | `PlayerAbilityController` 类内唯一 `(Int32, AbilityData)->Boolean` 实例方法（`0x60001e3`，VA `0x1804d6ec0`）；生成期核对 `(Int32, AbilityData)->Void` 存在 2 个（`bgt`/`bgu`）仅用于类型存在性断言，不写入白名单（防误用无标签校验的 `bgt`）。 |

`ability_slot_get` / `ability_slot_equip` 的接收者对象由组件在每次执行回调内现场取得：`ability_book` 单例对象 → `book_player` 字段得 `Player*` → `player_ability_controller` 字段得 `PlayerAbilityController*`，逐层做空指针与类指针一致性检查，**绝不跨回调保存对象指针**。

### 2.2 `M16SingletonKey`（3 项）
- `ability_book`（`PlayerAbilityBook`）：自类型静态字段 `<myv>k__BackingField`（静态偏移 0，组件从类静态字段区基址读取并核对对象类指针等于 `PlayerAbilityBook` 类句柄；等价于静态 getter `bew` 的读取链，但用静态字段读取避免多一次函数调用——若仓库执行器已有单例静态字段读取统一封装则沿用封装）。
- `save_system`（`SaveSystem`）：供组件遍历物品字典反查 `ItemData` 资源名（单例识别规则与 `M14Actions` `save_system` 一致）。
- `area_manager`（`GameAreaManager`）：主城区域门禁，识别规则与 `M14Actions` `area_manager` 一致。

### 2.3 `M16FieldKey`（12 项，全部实例字段、字段名未混淆或按类型唯一）
1. `recipe_ingredients`：`RecipeData.Ingredients`（`CraftingIngredient[]`）
2. `recipe_output_item`：`RecipeData.OutputItem`（`ItemData`）
3. `recipe_output_qty`：`RecipeData.OutputQuantity`（`Int32`）
4. `recipe_gold_cost`：`RecipeData.GoldCost`（`Int32`）
5. `ing_item`：`CraftingIngredient.Item`（`ItemData`；`CraftingIngredient` 类名由 `recipe_ingredients` 元素类名取得）
6. `ing_amount`：`CraftingIngredient.Amount`（`Int32`）
7. `book_ability_dict`：`PlayerAbilityBook.mza`（字段类型 `Dictionary<String, AbilityData>`，按字段类型参数为 `AbilityData` 的 `Dictionary<String, T>` 识别）
8. `book_player`：`PlayerAbilityBook.mzb`（字段类型 `Player`）
9. `player_ability_controller`：`Player` 上字段类型为 `PlayerAbilityController` 的实例字段（实机 `prg`，按字段类型唯一定位）
10. `ability_level_req`：`AbilityData.LevelRequirement`（`Int32`）
11. `ability_name`：`AbilityData.AbilityName`（`String`，只读展示名）
12. `save_item_dict`：`SaveSystem` 上字段类型为 `Dictionary<String, ItemData>` 的实例字段（复用 `auxiliary.rs` 物品字典定位规则，供组件按 asset 名查 `ItemData` 指针）

### 2.4 固定整型常量（字典布局偏移，非地址）
`M16Actions.constants` 存放纯数值布局常量：`dict_entries_offset`、`dict_count_offset`、`entry_key_offset`、`entry_value_offset`（生成期由 `RuntimeTypes` 已推导的 Dictionary 布局写入并核对为正常用户态小偏移，`dict_entries_offset` 为 0 仅允许出现在明确的字典结构表内——实施时参照现有 `Dictionary` 布局校验写法）。`RecipeData` 数组读取使用 IL2CPP 数组标准偏移（长度 `+0x18`、首元素 `+0x20`），与 M14 组件既有数组读取一致。

## 3. 命令与行为契约

### 3.1 `M16Query`（只读，不触发写）
- `kind = 1`（`CraftRecipes`）：回传实机全部有效 `RecipeData` 配方摘要列表（`output_asset`、`output_qty`、`gold_cost`、`ingredients: [{asset, amount}]`、`can_craft: bool`（调纯检查 `craft_can_craft`））。上限 512 项，复用 16 KiB 结果区或分页游标（若结果超 16 KiB，结果区写不下——`dij` 50 个配方约 8 KB 可放下；加 `offset`/`limit` 参数分页，`limit <= 32` 每页保证 < 12 KiB）。
- `kind = 2`（`AbilityBook`）：回传 `mza` 全部技能 `[{key, name, level_req, learned, learned_level, equipped_slot: -1|0..3}]` 及当前角色等级（`equipped_slot` 通过 `ability_slot_get(0..3)` 指针比对计算；角色等级由宿主外部 `CharacterEquipment.level` 附带传入核对或由组件读 `PlayerData` 等级字段，推荐由宿主合并外部 `CharacterEquipment.level` 减少原生依赖）。

### 3.2 `M16CraftRecipe`（写，单次只调一次 `craft_execute`）
请求 JSON：`{output_asset, ingredients: [{asset, amount}] (1–4 项), gold_cost: i64, count: u8 (1..=5，默认 1), expected_save_state}`。
组件顺序门禁：
1. 存档模式必须为 `Local`（组件读存档角色模式字段，非 `Local` 一律 `Refused(OnlineCharacter)`；原生 `dij` 在线也会拒，但组件必须前置拦）。
2. 当前区域为主城（复用 `GameAreaManager` 主城检查），存档不忙、无切图忙。
3. 按内容签名在堆中定位**唯一** `RecipeData`（找不到或多于 1 个返回 `Refused(RecipeNotUnique)`，不调用任何函数）。
4. 调用 `craft_can_craft(recipe)` 必须为 `true`，否则 `Refused(NotEnoughMaterialsOrGold)`，不调用 `craft_execute`。
5. 单次调用 `craft_execute(recipe, count)`（`Static` 两参），回执回传 `bool` 返回值与状态 `Ok` / `Unknown`（超时或投递不明返回 `TimedOut`/`Unknown`）。
6. 宿主在投递前强制完整存档备份并落盘 `runtime/m16-craft-pending.json`（含请求参数、执行前目标宝石在背包总数量、金币、时间戳）；超时/异常/重启只通过外部只读快照比对目标材料消耗量与产物数量核验，**绝不重发 `craft_execute`**；pending 未闭环前拒绝新的宝石制作；残留 pending 人工清除前必须重新外部只读快照核对。`fb` 内部已做金币/材料/背包满检查，宿主规划器仍预先按 `gold <= player_gold - reserve_gold` 截断批量。

### 3.3 `M16EquipSkill`（写，单槽原子装配）
请求 JSON：`{slot: 0..=3, ability_key: String}`。
组件顺序门禁（全部在同一回调内完成）：
1. 角色模式为 `Local`（或按设置允许在线角色仅在 `writes.allow_online` 且显式风险确认下——首版与 M14 成长一致默认仅 `Local` 写入更稳；若开放在线须文档写明 D-021 语义），存档不忙，城镇区域。
2. 由 `ability_by_key(key)` 解析 `AbilityData*` 非空；由 `craft/ability` 白名单字段 `ability_level_req` 读 `LevelRequirement`；调用 `ability_is_learned(ability)` 必须返回 `true`。
3. 角色等级门禁：请求 JSON 携带 `player_level: i32`（由宿主在每次投递前通过外部只读 `CharacterEquipment.level`（`PlayerData.Level` ObscuredInt 已解码）现场重读并填写），组件核对 `ability_level_req(ability) <= player_level` 且 `ability_is_learned(ability) == true`，任一不满足返回 `Refused(LevelOrLearnGate)` 不调用写方法；组件写槽前 `bgx` 再做槽位标签相容检查。
4. 单槽调用 `ability_slot_equip(controller, slot, ability)`（即 `bgx`）返回 `bool`；随后调 `ability_slot_get(controller, slot)` 回读指针是否等于 `ability`：相等且 `bgx` 返回 true → `Ok`；不等 → `Unknown`（或 `Refused` 若 `bgx` 明确返回 false 且槽位未变）。
5. 宿主 `equip_skill_preset` 逐步执行差异槽：每步前独立 D-016 完整存档备份、逐步回读核验，任一槽非 `Ok` 立即停止后续槽位（对齐 D-046 成长逐步门禁）。全程无“卸下/清空”命令（传 null 清空槽位不做，避免误清空玩家全部技能）。

## 4. 纯规划器（`deskrawl-core`，无 I/O）

### 4.1 宝石合成规划 `plan_gem_recipe`（可并入 `cube_plan.rs` 或新 `gem_recipe_plan.rs`）
输入：实机 `CraftRecipe` 列表（由 `M16Query(1)` 拉取）、目标 `output_asset`、背包中目标材料总持有数（按 `asset` 聚合堆叠 `count`）、当前金币、保留金币 `reserve_gold`、期望次数 `max_batches`。
逻辑：筛选 `OutputItem.asset == target_output && ingredients.len() == 1 && ingredient.amount == 10 && item_type == Gem` 的 10 合 1 配方（也支持从列表任选唯一匹配配方）；可执行次数 `n = min(max_batches, 背包材料数 / 10, (金币 - reserve_gold) / max(1, gold_cost))`；`n == 0` 返回空计划并附原因。产出计划为 `count` 参数序列（每次单步执行 `count=1` 以便逐步核验，或一次 `count=n` 后核验总增量——推荐**每次 `count=1` 循环逐步执行与回读**，与成长预设同风格，最简单可靠且天然支持断点核验）。

### 4.2 技能预设规划 `plan_skill_preset`
配置结构（存 `settings.m14.skill_presets` 或独立 `settings.skill_presets`，`#[serde(default)]` + `deny_unknown_fields`，默认空列表/关闭）：
- `skill_auto_preset_enabled: bool`（默认 `false`）；
- `skill_presets: Vec<{ name: String, min_player_level: i32 (1..=200), slots: [String; 4] }>`（`slots` 元素为技能 `key`，空串 `""` 表示该槽“保持当前不变”）；同技能不得同时出现在同一预设的两个非空槽（校验报错）。
纯函数 `plan_skill_preset(player_level, presets, ability_states, current_slots) -> SkillPresetPlan`：
- 候选预设：满足 `min_player_level <= player_level` 且预设中所有非空技能均在 `ability_states` 中存在、`learned == true` 且 `level_req <= player_level` 的预设（严格过滤未解锁组合，防止规划出不可执行方案）；候选按 `min_player_level` 从高到低、再按配置顺序取第一个完全可执行预设。若无完全匹配预设，返回 `None`（保持当前技能不变，绝不部分套用）。
- 对比该预设 4 个非空槽与 `current_slots`：生成 `steps: Vec<{slot, ability_key, previous_key}>`（只列不同槽；同预设无差异槽返回 `already_active`）。

## 5. 设置、API、前端与测试

- 设置挂在 `settings.m14` 同层新嵌套对象 `skill_preset` 或在 M14 设置对象新增字段时——注意 `settings.m14` 有 `deny_unknown_fields`，新增字段必须加 `#[serde(default)]` 并更新 `Settings` 测试；更干净做法是在 `Settings` 顶层新增 `#[serde(default)] pub skill_preset: SkillPresetSettings` 与 `#[serde(default)] pub gem_recipe: GemRecipeSettings`（`deny_unknown_fields` 顶层同步登记），所有开关默认 `false`。
- API（挂 `/api/v1/m16/...`）：
  - `GET /m16/craft/recipes`（只读配方列表 + `plan` 参数计算计划）；
  - `POST /m16/craft/run`：`{output_asset, times: 1..=10, reserve_gold, confirm_risk: true, expected_revision}`——仅 `Local` 离线角色；每次单件前独立备份与 pending 落盘核验，连续执行最多 `times` 次，任何非 `Ok` 停止；
  - `GET /m16/skills`（只读技能列表、当前槽位与预设规划预览）；
  - `GET/POST /m16/skills/presets`（读/存预设配置，乐观锁 `expected_revision`）；
  - `POST /m16/skills/apply`：`{preset_name?, confirm_risk: true}`（手动应用选定或规划选出的预设，逐步备份与核验）；后台“按解锁等级自动切换”开关 `skill_auto_preset_enabled` 默认关闭，仅在托管未运行、游戏处于城镇空闲、已连接且本地角色时触发一次规划应用（开关开启本身不要求 `confirm_risk` 写内存确认，但每次真实切换仍走 `confirm` 门禁规则——建议手动 `apply` 必须 `confirm_risk: true`，自动后台切换额外要求设置里的 `confirm_auto: true` 并记入 D-051）。
- 前端在“合成与拍卖”页或成长相关区域新增两个卡片：宝石 10 合 1 制作（目标宝石下拉、材料库存与金币显示、执行计划预览、执行按钮）与技能配置（14 个技能列表含等级需求/是否已学/当前槽、4 槽预设编辑、按等级预览匹配预设、应用按钮与自动切换开关）。遵守无 `innerHTML`/eval 规范并加入 `http_api.rs` 扫描列表；新增纯 JS 逻辑模块与 Node 测试。
- 验收：
  - 协议层新命令编码/解码往返、坏长度/坏 magic 拒绝；组件 `M16Actions` 数量与签名固定断言测试。
  - core 规划器单元测试（配方预算截断、未解锁预设严格跳过、差异槽计算、同预设重复技能拒绝）。
  - app 模拟网关集成测试（备份失败不发请求、pending 未闭环拒绝叠加、非 Local 拒绝、异常只核验不重发、逐槽失败立即停止）。
  - 全套离线门禁通过后，交维护者按 P-011 同类风险确认流程做真机验收（P-012 记入 `pending-user.md`：在离线角色上用低阶宝石做一次 1→2 的 10 合 1 与一次低等级技能槽切换）。

## 6. 相关决策

- D-049：词条组合规则体系。
- D-050：M16 原生边界与隔离设计（见 `docs/decisions.md`）。
- 实现 M16 时可再追加一条实施记录决策（如 D-051）固定最终 `CommandKind` 编号与 `Settings` 字段名。
