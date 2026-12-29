# M16 规范：宝石 10 合 1 原生制作与战斗技能预设自动切换

本文依据 `m16-native-spike.md`（本仓库自研只读预研证据）与既有架构规范撰写。**代码与离线门禁已实施（D-051）**；最终编码参数、字段数与原因码映射以本文件第 7 节及代码常量为准，实机验收项见 `docs/pending-user.md` P-012。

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
- D-051：M16 实施定稿（命令编号、`settings.m16` 字段名、14 字段与原因码映射）。

## 7. 实施定稿参数（代码常量权威，D-051）

- **`CommandKind` 编号**：初版 M16 为 `ArmM16 = 27`、`M16Query = 28`、`M16CraftRecipe = 29`、`M16EquipSkill = 30`，M16b 追加 `M16MerchantBuy = 31`（协议版本仍为 v4，`SHM_SIZE` 与布局偏移不变；响应标志位现已补齐 `FLAG_M16_ARMED = 1 << 6`）。`M16Query` 的 `arg` 为 `M16QueryKind`（`CraftRecipes=1`、`AbilityBook=2`、`MerchantShops=3`），`p0=offset`（0..=4096），`p1=limit`（1..=32），`p2/p3` 必须为 0，不走载荷区；`M16CraftRecipe`、`M16EquipSkill` 与 `M16MerchantBuy` 走 JSON 载荷区并严格拒绝未知字段与越界参数。
- **白名单规模**：初版 M16 为 7 方法 / 3 单例 / 14 字段；经 §8（M16b）与 §9（D-053）扩充后，当前 `M16Actions` 固定 **11 方法、5 单例、18 字段、3 常量与 `reads.save_busy`**。初版 14 个字段在草案 12 项基础上增加 `area_game_area`（`GameAreaManager` 区域枚举字段）与 `save_character_mode`（`SaveSystem` 角色模式字段），使组件能在回调内独立校验城镇区域与本地（非 Online）角色模式；`M16Actions` 字典字段按 `Dictionary<System.String, ...>` 前缀/后缀校验类型全名，`craft_can_craft` 与 `craft_execute` 校验同宿主类。实机识别结果：初版 7 个方法 token 依次为 `0x6000a6b`（`die`）、`0x6000a70`（`dij`）、`0x60001be`（`bfh`）、`0x60001bf`（`bfi`）、`0x60001c0`（`bfj`）、`0x60001de`（`bgs`）、`0x60001e3`（`bgx`）。适配包 `generate` 与 `discover_executor_entries` 自动写入 `actions.json` 可选 `m16` 段。
- **独立状态槽与缓存**：组件 `ExecutorState.m16` 独立管理（`ArmM16` 原子替换，`Probe` 独立复核，`Unload`/panic 清空），不改 M13/M14 白名单。宿主 `NativeSessionCache` 增加 `m16_armed`；`m16_with_session` 在会话重建时同步清 `m14_armed`/`m16_armed`，`ArmM16` 失败只清自身标志并返回错误，不关闭已就绪的 M14 会话。
- **堆实例枚举**：`Il2cppRuntime::instances_of_class`（默认返回空，生产 `sys.rs` 用进程内 `VirtualQuery` 只读扫描 `MEM_PRIVATE` + `PAGE_READWRITE` 提交页，仅匹配对象头类指针），候选仍须经 `object_alive`、物品字典反查与全部字段合法性校验后，按 `(output_asset, gold_cost, 聚合排序材料列表)` 内容签名要求**恰好 1 个**匹配。
- **不新增 `RefusedReason`/`Outcome` 枚举与响应标志位**：复用现有编码——非 Local 或非城镇返回 `Refused(WrongGameStateOrArea)`；存档忙返回 `Refused(SaveBusy)`；找不到/重复配方、未知技能返回 `Refused(ItemNotFound)`；材料金币 `can_craft=false` 或技能等级/已学门禁不过返回 `Refused(EntryRequirementsFailed)`；`bgx` 标签拒绝且槽未变返回 `Refused(CooldownOrNotReady)`；`dij` 返回 `false` 或回读不一致返回 `Outcome::Unknown`（宿主只外部核验不重发）。`ArmM16` 成功以 `Outcome::Ok` 判定。
- **设置位置**：`settings.m16`（`M16Settings`，`#[serde(default)]` 且 `deny_unknown_fields`）：`gem_recipe_enabled`、`skill_preset_enabled`、`skill_auto_preset_enabled`、`confirm_auto`（全部默认 `false`）、`skill_presets: Vec<SkillPreset>`（`name` 1–64 唯一、`min_player_level` 1–200、`slots: [String; 4]` 非空技能不重复）、`risk_confirmed_at`。`SECTIONS` 支持 `"m16"` 重置。
- **API（全部 `/api/v1/m16/...`）**：
  - `GET /m16/craft/recipes`（query：`output_asset?`、`max_times?`（默认 5，限 1–10）、`reserve_gold?`）→ 10 合 1 配方选项、金币、执行计划预览、`pending` 与 `enabled`。
  - `POST /m16/craft/run`：`{output_asset, times: 1..=10, reserve_gold>=0, confirm_risk: true, expected_revision?}`。首次完整备份在开会话/装钩子**之前**完成（备份失败时 `open_session=0`、业务写命令 0、无 pending）；每次单件（固定 `count=1`）前独立备份并原子落盘 `runtime/m16-craft-pending.json`（记录材料/产物执行前快照），外部只读快照核验数量差闭环后才删 pending 进入下一轮；非 Ok/超时先外部核验（已生效则清 pending 停止后续，明确未生效则清 pending 停止，不确定则**保留 pending 冻结后续写入**）。`POST /m16/craft/pending/clear`（`{confirm_risk: true, intent_id}`）供人工核对后清除。
  - `GET /m16/skills`（技能目录、当前 4 槽、`player_level`、规划预览 `plan` 与 `settings.m16`）；`GET /m16/skills/presets` 与 `POST /m16/skills/presets`（合并 patch 保存，`expected_revision` 可选乐观锁；`skill_auto_preset_enabled=true` 要求同时 `confirm_auto=true` 且 `skill_preset_enabled=true`）。
  - `POST /m16/skills/apply`：`{preset_name?, confirm_risk: true}`（手动必须 `confirm_risk: true`；指定 `preset_name` 时该预设必须当前完全可执行，否则 400 且不发命令）。组件层 `M16EquipSkill` 强制 `bgx` 前先查 `ability_is_learned == true` 且 `ability_level_req <= player_level`（`player_level` 由宿主投递前外部 `CharacterEquipment.level` 现场重读），写后同回调 `bgs` 指针回读，宿主再外部查询确认槽位变化；任一槽失败立即停止后续槽。不支持空 key 卸下技能。
- **后台自动切换**：`App::spawn_skill_preset_watcher`（每 15 秒一次）仅在 `skill_auto_preset_enabled && confirm_auto && skill_preset_enabled` 同时为 true、已连接、非托管运行、空闲且运行时门（含本地角色、城镇）通过时计算规划，仅 `status == "planned"` 时调用自动应用并记 `m16` 日志。
- **前端**：在“合成与拍卖”页底部挂载 M16 双卡片（`view-m16.js` / 纯逻辑 `m16-logic.js`），通过静态脚本 `innerHTML`/`eval` 安全扫描与 Node 测试。

## 8. 神秘商人原生自动购买（M16b，D-052）

用户明确要求实现神秘商人自动购买，撤销 D-041 的 `plan_only` 限制；保留原有 `plan_merchant_purchase` 只读规划展示不变，新增可执行原生购买路径。

### 8.1 原生预研结论（静态 metadata 与精确函数边界反汇编）
- `MerchantUI` 是通用商店购买面板（`MerchantUI::Show(String, ItemData[], ItemData)` 支持 `MerchantCurrencyOverride` 材料/商品货币，非 Material/Commodity 回退金币），其单例 `<qts>` 在运行中常驻非空；购买方法 `iae` 不读面板槽位列表字段。
- `MerchantUI::iae(ItemData, System.Int32) -> System.Void`（本机 token `0x6001af7`，生成期按签名唯一识别不写死 token）：内部读取 `SaveSystem` 在线标志，非 0 直接提示 `UI.NoChestBuyOnline` / `UI.NoGearBuyOnline` 并返回（原生拒绝在线购买）；本地分支检查 `hzw` 价格、货币余额、背包容量（`Inventory::fuk`/`fur`）与 `UI.MaterialLimitReached` 后发放商品并保存。
- 禁止将 `hzy`（对 `RandomEquipment` 商品直接以 `count=10` 调用 `iae` 十连）或 `iak`（随机装备 roll 赌博）写入白名单；本实现只购买能通过 `save_item_dict` 按 `asset` 解析的确定性 `ItemData` 商品。

### 8.2 白名单扩充（并入独立 `M16Actions`，M13/M14 不变）
- `M16MethodKey` 由 7 扩至 **9 项**：`merchant_unit_price`（`Static`，`MerchantUI::hzw` 实为静态方法 `(ItemData)->System.Int32`）与 `merchant_buy_execute`（`Singleton` `merchant_ui`，`(ItemData,System.Int32)->Void`）。实机生成期识别 token 分别为 `0x6001aef` 与 `0x6001af7`。
- `M16SingletonKey` 由 3 扩至 **4 项**：`merchant_ui`（类名 `MerchantUI`，自类型静态字段）。
- `M16FieldKey` 由 14 扩至 **15 项**：`mui_currency_item`（`MerchantUI` 上 `value_type=="ItemData"` 的唯一实例字段 `qtx`）。
- `CommandKind` 追加 `M16MerchantBuy = 31`（JSON 载荷参数 `base_item_id`、`currency_asset?: String|null`、`max_unit_price: i32`），不改动既有编号。

### 8.3 组件执行契约（`Command::M16MerchantBuy`）
顺序门禁（同一回调内完成）：
1. 线程、适配包摘要、存不忙、`save_character_mode` 可读且不等于 `character_mode_online`（非 Local 拒绝）。
2. 由 `save_item_dict` 字典精确匹配字符串键 `base_item_id` 取得唯一 `ItemData*`（字典枚举值找到且类对象有效），找不到返回 `Refused(ItemNotFound)`。
3. 货币上下文核对（防错扣金币）：读 `mui_currency_item`（`qtx`）：
   - `currency_asset == None`：要求 `qtx == null`，否则拒绝（`Refused(WrongGameStateOrArea)`，result JSON `{"error":"currency_context_mismatch"}`）；
   - `currency_asset == Some(a)`：要求 `qtx != 0` 且 `qtx` 通过物品字典反查出的资源名 `== a`，否则同样拒绝。
4. 调用 `merchant_unit_price`（`hzw(item)`）得单价 `price`，要求 `0 < price <= max_unit_price`，否则 `Refused(EntryRequirementsFailed)`。
5. 单次调用 `merchant_buy_execute`（`iae(item, 1)`，`ReturnKind::Void`）：`ManagedException` → `Failed(ManagedException)`；正常返回 → `Outcome::Ok`，`returned_a = price`（报价），由宿主外部只读快照核验真实扣款与到货，绝不重发。

### 8.4 宿主、规划器与 API
- 设置：`settings.m16.merchant_buy_enabled: bool`（默认 `false`）。`M16Settings` 仍全默认关闭。
- Core 纯函数 `plan_merchant_buy_steps`：输入报价列表（`base_item_id`、`slot`、`price`）、货币预算（当前材料/灵魂碎片或金币数）、保留预算 `reserve`、最大件数 `max_count`（1..=20）、单价上限 `max_unit_price`；过滤 `price > 0 && price <= max_unit_price`，按报价顺序（或配置部位优先）累计选择满足 `已选总花费 + price <= budget - reserve` 的单件步骤（允许同商品重复购买多次直到件数上限或预算耗尽），纯函数返回步骤序列。
- API（挂 `/api/v1/m16/merchant/...`）：
  - `GET /m16/merchant/overview`：拉取 `M14Query(MerchantState)` 报价、`enabled`、当前金币、`currency_asset` 对应材料在背包的持有量、`pending` 标记。
  - `POST /m16/merchant/run`：`{currency_asset?: String|null, reserve_amount?: i64>=0, max_count: 1..=20（默认 1）, max_unit_price?: i32（默认 1000000）, quotes?: 可选显式报价数组覆盖（测试/指定目标）, confirm_risk: true, expected_revision?}`。开关未开或 `confirm_risk!=true` 返回 400；仅本地离线角色；有未闭环 pending 返回 409；首次备份先于开会话；逐步重新核算预算、逐件独立备份并写 `runtime/m16-merchant-pending.json`（记录 `currency_asset`、`base_item_id`、货币前值、目标物品背包数量前值），投递一次 `M16MerchantBuy` 后按下文第 4 项核验。仅成功回执和快照一致才继续下一件。
  - 购买和合成的非成功回执均停止本批次。只有确认生效，或明确未领取、未开始、前置拒绝且快照支持未执行时，才自动清除 pending。超时、通信异常或未知结果下，快照暂时无变化仍要保留 pending，禁止再次提交。
  - `POST /m16/merchant/pending/clear`：`{confirm_risk: true, intent_id}` 人工核对清除残留 pending。
- 前端：“合成与拍卖”页 M16 区域新增“神秘商人自动购买”卡片（报价表、币种与保留预算输入、最大件数与单价上限、开关与风险确认、执行结果与 pending 处理）。真机验收并入 `pending-user.md` P-013（需已原生解锁神秘商人的本地角色或金币模式可买商品环境）。

## 9. 离线神秘商人实机定稿与内存安全规范（D-053，D-052 实机修正）

1. **离线商品与货币事实（实机只读验证）**：离线神秘商人（区域 `MysteriousMerchantArea`，显示名 Mystery Vendor；原生解锁条件等级 20、2000 金币、3 个 `Skull`）由城镇 NPC `DialogueInteractable` 承载，其 `MerchantStock`（`ItemData[]`，偏移 336）含 10 个 `RandomEquipment` 盲盒模板（`RandomHelm`/`RandomChest`/`RandomBelt`/`RandomBoots`/`RandomNecklace`/`RandomPants`/`RandomRing`/`RandomGloves`/`RandomShoulder`/`RandomWeapon`），`MerchantCurrencyOverride`（偏移 344）为 `SoulShard`（`ItemData`，`Type=1`）。云端 `SaveSystem.oyh`（`GambleSlotStock[]`）离线恒空。所有盲盒模板与 `SoulShard` 均在 `SaveSystem` 物品字典 `oyx`（`Dictionary<string, ItemData>`，919 项）中可按资源名解析。
2. **货币上下文与原生扣款**：`MerchantUI.hzz()`（余额查询）与 `iaa`（扣款）均按 `MerchantUI.qtx`（`mui_currency_item`，偏移 192）决定扣材料还是金币：`qtx` 非空走 `Inventory::fuz`（材料字典 `pmt`：`Inventory+64` 的 `Dictionary<ItemData, Int32>`），为空走 `PlayerData.Gold`。组件购买前若 `qtx` 与请求 `currency_asset` 不符，先在 `DialogueInteractable` 中找到匹配 `MerchantCurrencyOverride`（金币模式找 `MerchantCurrencyOverride` 为空的商店）且 `MerchantStock` 非空的商店，调原生 `MerchantUI::Show(string, ItemData[], ItemData)`（`merchant_show`）同步 `qtx` 并复核；仍不符则拒绝（`WrongGameStateOrArea`），绝不错扣。余额门禁调 `hzz`（`merchant_balance`）要求 `balance >= hzw(item)`，再固定 `count=1` 调 `iae(item, 1)`（`RandomEquipment` 由 `iae` 内部原生分派离线 `iah`→`LootManager` 本地摇装与 `fuf` 入包；不把写死 10 连的 UI 包装 `hzy` 或写 `gambleDraw` 队列的 `iak` 列入白名单）。
3. **报价来源**：`M16Query` 新增 `M16QueryKind::MerchantShops = 3`，组件分页返回场景内各 `DialogueInteractable` 非空商店商品行 `{currency_asset, base_item_id, slot, price}`（`price` 用 `hzw` 原生计算）与 `mui_currency_asset`/`mui_currency_balance`。宿主 `overview`/`run` 按 `currency_asset` 过滤并去重，空/失败回退 `MerchantState`。宿主材料预算与外部核验通过 `Inventory.pmt` 字典纯外部 `ReadProcessMemory` 读取（不走装备背包槽快照）。
4. **购买外部核验**：单件实际扣款必须等于成功回执中的正成交价，且成交价不高于报价。无成功回执时以报价核对。普通商品目标数量须恰好增加 1。上述 10 个盲盒按模板解析装备部位，要求背包占格和对应部位的装备格数各增加 1。pending 的 `equipment_before` 保存装备类型、部位及购买前对应格数，旧记录缺失该字段时须人工核对。
5. **组件内存安全硬规范（防止扫描误命中导致 IL2CPP AV）**：
   - `Il2CppClass.fields` 为 32 字节内联 `FieldInfo` 数组；`FieldInfo.offset`（+0x18）含装箱对象头（最小字段偏移为 16），非装箱 `Entry` 结构体字段相对元素起点的偏移 = `FieldInfo.offset - min_off`；`elem_step` 用 `il2cpp_array_element_size`（实测 24），数组数据起点 `data_off = (0x18 + 8) & !7 = 32`。字典有 `_buckets` 与 `_entries` 两个数组字段，必须按元素含恰好 2 个引用字段筛选。
   - `dict_ref_entries` 内所有条目 key/value 指针读取均经 `VirtualQuery` 验证可读（`safe_read_u64`），`item_asset_map`/`M16MerchantBuy` 在 `read_string` 前必须先 `safe_ref_handle` 验证 key。
   - 新增 `Il2cppRuntime::safe_ref_handle`（默认实现兼容测试 FakeRt，生产 `sys.rs` 纯内存不调 IL2CPP：8 字节对齐、类指针非可执行页可读、`image` 非空且在非可执行可读页、`name` 指针前 3 字节为可打印 ASCII）；对**任何**来自堆扫描或字段读取的对象指针，必须先过 `safe_ref_handle` 再调用 `object_alive`/`array_len`/`read_ref` 等 IL2CPP 导出（这些导出内部会读类继承表，垃圾类指针会无保护 AV 崩游戏）。
   - `instances_of_class` 候选必须 16 字节对齐、对象头 `+0x10` 的 `m_CachedPtr` 非空可读且原生首 8 字节为 `MEM_IMAGE` 模块 vtable，并去重后输出；绝不在扫描层提前被元数据表指针耗尽 `max`。
6. **运行期 DLL 部署铁律**：组件 DLL 一旦被 `WH_GETMESSAGE` 钩子加载进游戏进程便会驻留映射，**绝不原地覆盖运行中游戏所加载目录下的 `deskrawl_executor.dll`**（映像分页按需从新文件读页会错位崩溃）。迭代时必须换全新目录放置 EXE+DLL+SHA256，或先重启游戏再替换。
7. **实机验收记录**：本地离线角色（`M11aProbe`，DDS2 存档修改至 20 级并加入 `MysteriousMerchantArea` 解锁项）已实测：①10 部位 SoulShard 盲盒去重报价读取正确（单价 4–16 碎片）；②`RandomHelm` 盲盒连续购买 2 件全闭环（`SoulShard` 1994→1982，每次扣 6 且背包占格各 +1，实际新增 `CommonHelm2` 与 `UncommonHelm1` 两个不同品质头盔，独立备份生成、pending 清空）；③金币模式购买 `GemAmethyst1`（2000 金币）闭环（金币 99,998,944→99,996,944、背包 `GemAmethyst1` 0→1、pending 清空）；游戏进程全程稳定无崩溃。证据存于 `deskrawl_auto-acceptance/p013-20261228/RESULT.md`（P-013 已完成）。
