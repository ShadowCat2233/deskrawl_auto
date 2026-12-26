# M12a 规范：在线关卡波次掉落预览（纯只读）

本规范依据 `docs/m12a-spike.md` 的预研结论编写，实现在线关卡各波次计划奖励的只读预览页签。遵循 `clean-room.md`、`privacy.md` 与 `decisions.md`（D-003、D-004、D-009、D-010、D-016）：只以只读权限打开游戏进程，不调用游戏函数，不模拟输入，不写入游戏内存、存档、注册表或本地历史文件，不联网。本文不出现内存偏移数值、混淆方法名、混淆字段名与游戏字符串字面量原文；只出现未混淆的类型名/字段名、枚举常量名、接口路径与职责描述。

## 1. 范围

- `deskrawl-game`：新增只读模块 `wave_plan`，在连接定位阶段识别本局计划相关类型、字段与单例引用槽，在运行时执行七条门禁、解析波次计划与物品定义基础字段、校验地图原生资产名一致性，并做复制前后字节重读与结构复核。
- `deskrawl-core`：新增纯函数模块 `plan_preview`，负责计划品质/部位/词条字符串与游戏结算一致的解析及回退语义、构造合成 `Slot` 并复用 M5 `evaluate`/`combine` 计算已启用规则高亮（纯显示，绝不触发动作）。
- `deskrawl-app`：`GameBackend` 新增默认不支持的 `wave_plan_preview` 接口与 `GameReader` 实现；`App::plan_preview_json` 组装名称、图标资源名、品质色、词条标签与规则判定结果；新增 `GET /api/v1/plan/preview`。
- `deskrawl-http` 前端：新增“掉落预览”页签 `plan`。仅在页签激活时以 2 秒周期请求接口，切页立即停止定时器并清空页内缓存与 DOM。

不在本阶段：本地角色的遭遇池掉落预览、累计掉落统计与刷图效率推荐（M12b）、地图名称本地化显示（首版标题直接显示只读到的地图标识 `mapId`）、世界首领剩余次数展示、对计划奖励的任何游戏内操作。

### 1.1 在线首采补验

本机测试存档仅有本地角色（`Local`），在线非空 `RunPlan` 的实机字段样本尚未采集（详见 `m12a-spike.md` 第 9.2 节）。本规范按静态已证的字段结构与门禁定稿；第 2.4 节门禁第 7 条（`mapId` 与 `ActiveMap` 原生资产名相等）保持启用，若首次在线实机核对发现 `mapId` 并非原生资产名，接口与页面会明确返回/显示“计划与当前关卡标识不一致”的诊断状态，届时再修订对应关系。

## 2. `deskrawl-game` 只读采集（`src/wave_plan.rs`）

### 2.1 类型与字段识别（连接时一次完成，不依赖混淆名）

以下类均按 metadata 类型名在 `Assembly-CSharp.dll` 中唯一匹配（`unique_named`）；单例类要求恰有一个自身类型的静态字段作为单例引用（`AuxiliaryType`/`singleton_type` 模式），并收集其类型信息引用槽地址列表。

| 逻辑对象 | 类型名 | 字段定位规则（均要求非静态、非 const 且唯一，除特别说明外） |
| --- | --- | --- |
| 游戏管理器 | `GameManager` | 单例；`GameState` 枚举实例字段（含 `MainMenu`、`Playing` 常量，取枚举基础类型字节数）；未混淆字段 `ActiveMap`（类型 `MapData`）；类型为 `RunPlan` 的实例字段（本局计划）；类型为 `WaveManager` 的实例字段 |
| 区域管理器 | `GameAreaManager` | 单例；`GameArea` 枚举实例字段（含 `Combat`、`Town`、`Fishing` 常量）；类型为 `MapData[]` 的实例字段（全地图数组，用于原生名称自洽定位） |
| 波次管理器 | `WaveManager`（**不走单例槽**，只经 `GameManager` 的 `WaveManager` 字段取得对象指针） | 类型为 `RunPlan` 的实例字段（计划引用，唯一）；计划有效布尔字段（见 2.1.1 指令识别）；类型为 `MapData` 的实例字段集合（可多个） |
| 存档系统 | `SaveSystem` | 单例；角色模式枚举实例字段（含 `Local`、`Online` 常量）；物品字典实例字段（`FieldInfo.type_name` 的 Display 写法为 `System.Collections.Generic.Dictionary<System.String, ItemData>`——`string` 实参展开为 `System.String`——精确匹配且唯一） |
| 本局计划 | `RunPlan` | 未混淆字段：`mapId`（`String`）、`difficulty`（`String`）、`mythicTier`（`Int32`）、`waves`（`RunWave[]`） |
| 波次 | `RunWave` | `wave`（`Int32`）、`type`（`String`）、`level`（`Int32`）、`enemies`（`PlanEnemy[]`）、`loot`（`WaveLoot`） |
| 波次奖励 | `WaveLoot` | `gold`（`Int32`）、`potionCharges`（`Int32`）、`items`（`PlanItem[]`） |
| 计划物品 | `PlanItem` | `dropId`、`baseItemId`、`slot`、`rarity`（均 `String`）、`itemLevel`、`sockets`、`qty`（均 `Int32`）、`ancient`、`blackMist`（均 `Boolean`）、`modifiers`（`PlanModifier[]`） |
| 计划词条 | `PlanModifier` | `stat`（`String`）、`type`（`String`）、`value`（`Single` 明文浮点） |
| 计划怪物 | `PlanEnemy` | `count`（`Int32`）、`xp`（`Int64`）、`isBoss`（`Boolean`） |
| 物品定义 | `ItemData` | `Type`（`ItemType` 枚举）、`Rarity`（`ItemRarity` 枚举）、`EquipSlot`（`EquipSlotType` 枚举）、`UsableClasses`（`HeroClass` 枚举）、`MaxStackSize`（`Int32`）、`AncientOf`（`ItemData` 引用） |
| 地图定义 | `MapData` | `MapType`（`CombatMapType` 枚举，取基础类型字节数）、`Prerequisite`（`MapData` 引用，用于原生名称自洽定位） |

#### 2.1.1 `WaveManager` 计划有效布尔字段的指令级识别

`WaveManager` 上存在多个 `Boolean` 与 `MapData` 实例字段，不能仅靠相邻字段位置猜测有效标志。采用磁盘 `GameAssembly.dll` 离线反汇编识别（`scan_loader_stores`）：

1. 在 `WaveManager` 的 `MethodInfo` 中找唯一一个满足“实例方法、返回 `System.Void`、恰有 1 个参数且参数类型全名为 `RunPlan`”的方法（计划装载方法）。按 `token`（低 24 位行号）在 `metadata().method_range(wm_index)` 对应的全局方法索引中匹配出代码 VA（VA 取自 `code::method_addresses` 解析的 `Il2CppCodeGenModule` 方法指针表）。
2. 从该 VA 直接用 `iced_x86::Decoder` 反汇编，范围上界取“下一个 `RUNTIME_FUNCTION` 起点 / 连续两个 `int3` 填充 / `0x800` 字节窗口上限”（取最先到达者；最多 2000 条指令）。**不能依赖 `function_containing` 或 `code::analyze`**：IL2CPP 无栈帧短 setter 可能没有 `.pdata` 函数展开项（实机已确认该方法 RVA 不在 `.pdata` 中，但计划引用字段写入与布尔字段写入均直接可解码）。
3. 单趟扫描收集对非栈寄存器（排除 `RSP/RBP/None` 与 `ip_rel`）的 `Mov` 内存写入位移：1 字节写入集合 `byte_stores` 与 8 字节写入集合 `qword_stores`。
4. 候选布尔字段为：`WaveManager` 自身声明的 `System.Boolean` 实例字段中，其 metadata 偏移**大于** `RunPlan` 计划引用字段的 metadata 偏移，且该偏移在 `byte_stores` 中；同时要求 `RunPlan` 字段偏移在 `qword_stores` 中。布尔候选要求**恰好 1 个**，指针写入核对不通过或布尔候选数不为一即识别失败（`unsupported_layout`，`issues` 附不含地址的 metadata 诊断文本，`waves` 恒空）。

#### 2.1.2 运行时类与字段偏移核对

- **单例类**（`GameManager`、`GameAreaManager`、`SaveSystem`）：在引用槽地址列表中取唯一已初始化（非 0、最低位不为 1）且去重后恰好 1 个的类指针，`read_class` 核对类名、命名空间、token；缓存类地址。读单例对象时核对静态区非空、单例指针非 0、`object_class` 等于已缓存类地址。
- **子对象**（`WaveManager`、`RunPlan`、`RunWave`、`WaveLoot`、`PlanItem`、`PlanModifier`、`PlanEnemy`、`MapData`）：对象指针非 0 后读 `object_class` 得运行时类，`read_class` 核对类名/命名空间/token 与 metadata 一致（这些类型预期无子类实例差异；若遇到派生类实例则拒绝解析并触发重读，避免字段语义错位）。字段偏移沿 `parent` 链向上最多 32 层查找同名字段，且其运行时偏移等于 metadata 偏移；找不到即失败重读。
- **物品定义 `ItemData`（允许派生类实例）**：物品字典的值可能是 `ItemData` 的子类对象（如实机中的随机装备子类）。读取时以 `object_class` 取实际运行时类，核对自身是否为 `ItemData` 或沿 `parent` 链在 32 层内到达 `ItemData` 声明类（核对 `ItemData` 类指针等于 metadata 对应运行时类），所用字段沿 `parent` 链按“字段名 + metadata 偏移”定位（不比较运行时类名等于 `ItemData`），并读取原生对象指针（见 2.3）确认非 0。物品定义**不缓存跨轮类指针以外的实例偏移假设**——字段偏移按实际类解析并校验 metadata 偏移相等，因而天然安全；同一次解析内可按实际类地址缓存解析出的偏移表以提高效率。

### 2.2 原生名称（`m_Name`）纯只读提取与自洽定位

不调用 `UnityEngine.Object.GetName`：

- 沿对象运行时类 `parent` 链（最多 32 层）找到 `namespace == "UnityEngine"` 且 `name == "Object"` 的父类，取其未混淆字段 `m_CachedPtr` 的运行时偏移；对象的原生指针 `native = read_u64(object + m_CachedPtr_offset)`。`native == 0` 视为 Unity 对象已销毁（物品字典解析与 `ActiveMap` 检查都会用到）。
- 托管字符串与原生 SSO 字符串读取：
  - 托管 `String`：按 `offsets.string_length` 读 `u32` 码元数（上限 `max_chars`：普通标识字段 512），再按 `offsets.string_chars` 读 `len * 2` 字节解码 UTF-16；空指针 `object == 0` 读作空字符串（对 `mapId` 另要求非空）。无效 UTF-16 或超长视为撕裂/异常并触发重读。
  - 原生名称短字符串（SSO）：读原生对象 `+ name_offset` 起 32 字节；`size = 31 - raw[31]`，要求 `1 <= size <= 30`、`raw[size] == 0`、前 `size` 字节全部为 ASCII 字母数字或 `_ - . 空格`。任一不满足返回 `None`。
- `name_offset` 自洽定位（首次使用时计算，成功后缓存在 `Mutex<Option<u64>>`）：
  - 读全地图数组 `MapData[]`（元素指针步长 8，上限 4096 张地图；空数组则失败），过滤非 0 元素；读各元素 `Prerequisite`（非空且不同的指针去重）。
  - 对候选偏移 `off`（`0x20..=0x80` 步长 8）统计 `(前置名落在本地图名集合中的个数 prereq_hit, 合法名称地图数 valid, 去重名称数 distinct)`；若前置非空数大于 0，还要求 `prereq_hit` 等于非空前置解析出合法名的个数（即所有能解析出名字的前置都落在地图名集合内）。
  - 按 `(prereq_hit, valid, distinct)` 字典序取最大偏移，要求 `valid >= 1` 且并列最大只有一个偏移；否则本轮定位失败（返回不可用/变化状态，下轮再试，不缓存失败结果）。
  - 之后每次读取 `ActiveMap` 原生名时若缓存的 `name_offset` 读取失败，清除缓存并在本轮重新自洽定位一次。

### 2.3 枚举数值与常量表

- 枚举字段宽度由 `model.scalar_kind(type_index)` + `scalar_size` 在 metadata 阶段确定，运行时按该宽度用 `read_int` 读取有符号整数。
- 枚举常量名比较：**不写死 `Combat`/`Playing`/`Online`/`Mythic` 的整数值**。识别时从 metadata 枚举常量表取得 `(name, value)` 并保存对应常量值：
  - `GameArea` 要求含 `Combat`、`Town`、`Fishing`；`GameState` 含 `MainMenu`、`Playing`；`CharacterMode` 含 `Local`、`Online`；`CombatMapType` 含 `Mythic`（`is_mythic_map` = `ActiveMap.MapType == 常量 Mythic 的值`）。
  - 显示给前端的 `area`、`game_state`、`character_mode` 输出对应枚举值的常量名（未知数值转十进制字符串，或置 `None` 并附带原始数值——首版按 `Option<String>` 常量名/数值字符串输出，与 `game_state.rs` 的 `EnumField::name_of` 一致）。

### 2.4 正式生产门禁（七条全部满足才解析计划）

进入读取后，先用一次 `Recorder` 记录包裹完成下列门禁读取：

1. `area == GameArea.Combat` 对应数值（区域为城镇 `Town` 或钓鱼 `Fishing` 时直接忽略计划引用）。
2. `game_state == GameState.Playing` 对应数值。
3. `character_mode == CharacterMode.Online` 对应数值（本地角色无服务器计划，返回原因“当前为本地角色，服务器掉落计划仅在线角色下发”）。
4. `gm_plan = read_u64(GameManager + plan_off)` 非 0，`wm_plan = read_u64(WaveManager + plan_off)` 等于 `gm_plan`，且 `wm_valid` 布尔字段**原始单字节严格等于 `1`**（读到 `2..=255` 非 0 非 1 值视为读取撕裂，进入重读而不是当作 `true`）。
5. `active_map = read_u64(GameManager + ActiveMap)` 非 0，`native_pointer(active_map)` 非 0；`WaveManager` 的所有 `MapData` 类型实例字段值集合中至少有一个等于 `active_map`（因实机该类有两个 `MapData` 字段，修正 `m12a-spike.md` 中“唯一 `MapData` 字段”的表述）。
6. `waves_arr = read_u64(gm_plan + waves_off)` 非 0，数组长度 `read_u64(waves_arr + array_length)` 在 `1..=1000`。
7. `mapId` 非空（≤512 码元），且等于用 `name_offset` 从 `ActiveMap` 原生对象读出的 SSO 资产名（ordinal 大小写敏感逐字比较）。

**门禁不满足时的返回**：`status` 为 `"unavailable"`，`waves` 为空数组，`map_id`/`difficulty` 等计划字段为 `None`（`area`、`game_state`、`character_mode` 若已成功读出则如实返回用于诊断），`reason` 给出面向用户的中文短说明（不暴露内存地址），例如：

- 区域非战斗区：`"当前不在战斗关卡区域，进入在线战斗关卡后显示掉落预览"`
- 游戏状态非 `Playing`：`"游戏尚未处于进行中状态"`
- 角色模式非在线：`"当前为本地角色，服务器掉落计划仅在线角色下发"`
- 计划引用为空、不同对象或有效标志为 `false`：`"服务器掉落计划尚未就绪或正在切换关卡"`
- `ActiveMap` 或波次数组异常：`"当前关卡或波次列表尚未就绪"`
- 地图标识不一致：`"计划与当前关卡标识不一致"`（同时把 `map_id_matches` 诊断布尔值或专门 `reason_code` 放入 JSON，便于在线首采核对——见 4.2 节 `reason_code` 枚举，不返回原始字符串之外的额外内存信息）。

**绝不沿用上一轮旧计划**：后端每次请求独立读取，内存中不保存上一次计划快照（`GameConnection` 只缓存类地址、`name_offset` 这类布局级信息，不缓存计划内容）。

### 2.5 计划内容解析规则

门禁全部通过后继续用同一个 `Recorder` 解析（全部内存读取——含 `read_class`、字符串长度与字符区、数组长度与元素区、对象字段——都必须经过同一个 `Recorder`，不得绕过）：

1. **本局头部**：`difficulty`（字符串，`None`/空串归一化为 `Option::None` 或保留 `Some` 原文——空串按 `Some("")` 原样返回或前端忽略，统一 `String` 原样返回）、`mythicTier`（`i32`）。`runId` 不读取（首版不需要，减少读取面）。`is_mythic_map` 按 `ActiveMap.MapType == Mythic` 计算。
2. **波次数组**：按 `array_data` 起、步长 8 读取 `waves_len` 个元素指针；单元素为 `0`（null 波）时该波条目返回空占位（`wave: 0`、`wave_type: ""`、`loot_present: false`、空 `items`、`gold: 0`、`potion_charges: 0` 等）并在 `issues` 记一条中文提示，不 panic。非空元素核对 `RunWave` 类后按字段读取。
3. **字符串数组项**：`PlanItem.modifiers` 与 `RunWave.enemies`、`WaveLoot.items` 数组引用为 `0` 时按空数组处理；非 0 时数组长度上限均为 `100_000`，超限报错进入重读。`items` 或 `enemies` 中出现 `0` 元素指针时跳过该元素并记一条 `issues`（不计入物品条数）。
4. **计划物品与物品字典解析**：
   - 先从 `SaveSystem` 单例读物品字典对象：字典指针为 `0` 时视为空映射（所有物品 `def = None`，均无法解析跳过）。非 `0` 时读取全部有效条目（键为托管字符串、值为对象指针；条目上限 `100_000`，底层 entries 数组长度 `>= count` 且合理），键字符串长度上限 512；构造本轮内存内的 `HashMap<String, u64>`（`baseItemId -> ItemData 地址`，同键后出现的覆盖或先出现保留均可，字典键本不重复）。字典键读取失败视同撕裂重读。
   - 对每个 `PlanItem.baseItemId`（长度上限 512；`0` 指针读作空串）：在映射中查到地址 `item_obj != 0` 时，核对它是 `ItemData` 或其派生类实例且 `native_pointer(item_obj)` 非 0，读出 `PlanItemDefData { item_type, base_rarity, equip_slot, class_mask, max_stack, has_ancient_of }` 及 `native_alive: true`；查不到、指针为 `0` 或 `m_CachedPtr == 0` 时 `def = None`（前端据此置灰提示“实际结算将被跳过”，不计入有效件数）。
   - 枚举整数字段用字段声明的标量宽度经 `read_int` 读取后转 `i32`（转换超出 `i32` 范围报错重读）；`ItemData` 的 `UsableClasses` 按标量宽度读（底层 `Int32`）。`AncientOf` 字段为 8 字节引用，读 `read_u64 != 0` 得 `has_ancient_of`。
5. **布尔字段严格读取**：`PlanItem.ancient`、`PlanItem.blackMist`、`PlanEnemy.isBoss` 原始字节为 `0` 或 `1` 时正常返回，其他字节值报错进入重读（不静默 `!= 0`）。
6. **浮点读取**：`PlanModifier.value` 读 4 字节小端 `f32` 位模式转 `f32`（明文，不解密）。若 `!value.is_finite()`（NaN/Inf），保留原值返回给上层，前端显示“数值异常”（序列化时避免直接输出非法 JSON 浮点——见 4.2 节处理：非有限 `f32` 序列化为字符串或 `null` + 原值提示；首版在 core 层把非有限值规整为 `None` 并在词条上加 `value_invalid: true` 标记）。
7. **波次汇总统计（game 层算好整型）**：
   - `enemy_count`：该波 `enemies` 中所有 `count > 0` 项的 `count` 之和（`i64` 饱和相加）。
   - `boss_groups`：`isBoss == true` 且 `count > 0` 的怪物组数。
   - `planned_xp`：该波 `Σ (i128::from(count.max(0)) * i128::from(xp.max(0)))`，钳制到 `i64::MAX`（`xp <= 0` 按 0 计，防脏数据负经验）。
   - `WaveLoot` 为 `null`（指针 0）时：`loot_present = false`、`gold = 0`、`potion_charges = 0`、`items = []`；否则 `loot_present = true`，`gold`/`potionCharges` 原样读取（展示正数时前端过滤 `> 0`）。
   - `total_planned_xp`：全部波次 `planned_xp` 饱和相加。

### 2.6 复制前后一致性重读与重试

在 `wave_plan.rs` 内实现私有的 `Recorder<'a, M: MemoryReader + ?Sized>` 装饰器（参照 `snapshot.rs` 的同名私有实现，增加记录总量上限保护）：

- 结构：`inner: &'a M`（重读比对时直接调用底层 `inner.read_raw` 而非自身，避免重复记录）、`log: RefCell<Vec<(u64, Vec<u8>)>>`、`budget_bytes: Cell<usize>`（单次最多记录 32 MiB，超出后返回读取超限错误，视同本轮失败重读）。
- `MemoryReader::read_raw` 实现：先 `self.inner.read_raw(address, buf)?`，再把 `(address, buf.to_vec())` 记入 `log`。
- `unchanged()`：遍历 `log`，用 `self.inner.read_raw` 重读同地址同长度字节并逐字节比较；任一读失败或字节不同即返回 `false`。记录段数也设上限（如 200,000 段），防止超大日志导致重读耗时过长。
- 单次请求最多尝试 3 轮完整采集（门禁 + 解析 + `unchanged()` + 结构级复核）。两轮之间若需短暂间隔，用 `std::thread::sleep(Duration::from_millis(20))`（应用层调用在 `spawn_blocking` 中执行，不阻塞 Tokio 工作线程）。
- **结构级前后复核**（`unchanged()` 通过后立即用底层 `inner` 不经过记录器重读比对）：重新读取 `area`、`game_state`、`character_mode`、`gm_plan`、`wm_plan`、`wm_valid` 原始字节、`active_map`、`waves_arr` 指针与长度，要求与本轮第 2.4 节门禁刚读到的值逐一相等。任一变化视同本轮不一致，进入下一轮重试。
- 3 轮后仍不一致：返回 `status = "changing"`、`reason = "关卡数据正在变化，下次刷新重试"`、`waves = []`，计划字段全为 `None`（不返回半截数据，也不保留上一轮旧计划）。
- 门禁读取过程中若发生底层读取错误：若是 `GameError::ProcessExited` 原样向上返回 `Err`（让应用层走断连逻辑）；其余读取/结构/校验错误视同本轮失败参与最多 3 轮重试，3 轮均失败且从未进入过完整门禁判定（例如类 token 完全不匹配等持久性结构错误）时，返回 `status = "unavailable"`、`reason` 为脱敏中文说明（“掉落计划读取失败，将在下次刷新重试”，详细原因可放 `issues` 但**必须经脱敏**——`GameError` 的 `Display` 部分变体含地址，故统一使用固定中文原因文案或 `write::sanitize` 式映射，不把含地址的错误字符串直接返回给页面）。本模块运行时返回错误文案统一用固定中文句，`issues` 只写不含地址的固定分类说明（如“部分物品定义读取异常”）。

### 2.7 对外接口与 `GameConnection` 集成

- 新增公开类型（全部 `Serialize`，字段含义见 4.2 节）：

  ```text
  WavePlanStatus = "ready" | "unavailable" | "changing"
  WavePlanDefData { item_type: i32, base_rarity: i32, equip_slot: i32, class_mask: i32, max_stack: i32, has_ancient_of: bool }
  WavePlanModifier { stat: String, modifier_type: String, value: f32 }
  WavePlanItem { drop_id: String, base_item_id: String, slot: String, rarity: String, item_level: i32, ancient: bool, black_mist: bool, sockets: i32, qty: i32, modifiers: Vec<WavePlanModifier>, def: Option<WavePlanDefData> }
  WavePlanWave { wave: i32, wave_type: String, level: i32, enemy_count: i64, boss_groups: u32, planned_xp: i64, gold: i32, potion_charges: i32, loot_present: bool, items: Vec<WavePlanItem> }
  WavePlanPreview {
    status: WavePlanStatus, reason: Option<String>, reason_code: Option<String>,
    area: Option<String>, game_state: Option<String>, character_mode: Option<String>,
    map_id: Option<String>, difficulty: Option<String>, mythic_tier: Option<i32>, is_mythic_map: bool,
    total_planned_xp: i64, waves: Vec<WavePlanWave>, issues: Vec<String>
  }
  ```

  注：`WavePlanDefData` 另含 `native_alive` 信息不必单列——`def` 为 `Some` 即代表已通过字典命中与原生指针非 0 检查；`def` 为 `None` 即代表不可解析跳过。
- `lib.rs` 导出上述类型。
- `connection.rs`：`Auxiliary` 增加 `wave_plan: WavePlanRuntime`；`locate` 中调用 `WavePlanTypes::identify(&model)`、把其索引并入 `indices` 以复用同一次 `type_info_slots_for` 批量查询，随后 `into_runtime` 绑定槽地址。`GameConnection` 新增：

  ```text
  pub fn wave_plan_preview(&mut self) -> Result<WavePlanPreview, GameError>
  ```

  先 `self.refresh()?`（进程退出时 `refresh` 返回 `GameError::ProcessExited` 原样上抛），再调用 `self.aux.wave_plan.read(&self.process, self.runtime.offsets())`。枚举常量名比较所需常量值在 `identify` 阶段从 metadata `enum_constants` 取好存于 `WavePlanRuntime`，运行时不依赖 `EnumCatalog`。

## 3. `deskrawl-core` 纯函数映射与规则高亮（`src/plan_preview.rs`）

### 3.1 输入与输出

纯函数模块不读取进程内存，不接触 `ItemCatalog`（本地化名称与颜色留给 `deskrawl-app` 组装），只依赖 `EnumCatalog`、`CompiledRuleSet` 和 `eval`。

输入（由 app 层从 `deskrawl-game` 的 `WavePlanItem` 转换）：

```text
PlanDefInput { item_type: i32, base_rarity: i32, equip_slot: i32, class_mask: i32, max_stack: i32, has_ancient_of: bool }
PlanModifierInput { stat: String, modifier_type: String, value: f32 }
PlanItemInput {
  base_item_id: String, slot: String, rarity: String, item_level: i32,
  ancient: bool, black_mist: bool, qty: i32, modifiers: Vec<PlanModifierInput>,
  def: Option<PlanDefInput>,
}
```

输出 `PlanItemEval`：

```text
PlanItemEval {
  resolvable: bool,               // def.is_some()；false 时其余判定字段按安全默认给出，前端不展示高亮
  rarity_value: i64,              // 解析或回退（数值 0）后的品质数值
  rarity_constant: Option<String>,// name_of(Rarity, rarity_value)，未知数值时为 None
  rarity_fallback: bool,          // PlanItem.rarity 未精确/数字解析到 ItemRarity 时 true
  equip_slot_value: i32,          // 部位数值（PlanItem.slot 有效非 None 时用其值，否则回退 def.equip_slot）
  equip_slot_from_plan: bool,     // true 表示部位取自 PlanItem.slot，false 表示回退 ItemData.EquipSlot 或 0
  affixes: Vec<PlanAffixEval>,    // 与游戏转换一致的词条列表
  outcome: Outcome,               // 仅 resolvable 时按规则计算；不可解析时给 NoMatch（前端也不显示高亮）
  decider_name: Option<String>,   // 决定 outcome 的规则显示名（entry.name）
  active_rule_names: Vec<String>, // 评估中为 Match 或 Unknown 的已启用规则名（按文档顺序，供悬停说明；上限截断前 8 条）
}
```

`PlanAffixEval`：`{ stat: i32, kind: i32, value: Option<f32>, value_valid: bool, stat_fallback: bool, kind_fallback: bool }`（`value_valid` 即 `value.is_finite()`；非有限值时 `value` 存 `None` 以免序列化非有限 JSON 数值）。

### 3.2 枚举解析与游戏 `Enum.TryParse` 对齐

游戏结算链对 `PlanItem.rarity`、`PlanModifier.stat`、`PlanModifier.type` 调用的是 `Enum.TryParse<T>(s, ignoreCase: false, out value)`：

- **大小写敏感**：不做忽略大小写匹配、不做去空格后模糊匹配（C# `Enum.TryParse` 会忽略首尾空白，故对 `s.trim()` 做匹配与游戏完全一致：精确常量名匹配用 `trim()` 后的字符串，数值字符串解析也用 `trim()` 后的字符串）。
- **数字字符串**：C# `Enum.TryParse` 接受整数字符串（如 `"0"`、`"3"`），解析为对应数值（即使该数值未定义为常量）。实现顺序：先按常量名精确查 `EnumCatalog::value_of(kind, s.trim())`；未命中且 `s.trim().parse::<i32>()` 成功时取该数值（按 `Int32` 底层枚举范围解析，超出 `i32` 范围视为解析失败；不强制在 `constants()` 中）。其余情况视为解析失败。
- **失败回退数值 0**：
  - 品质失败：`rarity_value = 0`，`rarity_fallback = true`（常量名经 `name_of(Rarity, 0)` 得到，本机为 `Common`）。
  - 词条 `stat` 失败：`stat = 0`，`stat_fallback = true`（本机数值 0 为 `Strength`）；词条 `type` 失败：`kind = 0`，`kind_fallback = true`（本机数值 0 为 `Flat`）。词条转换后的 `Affix.stat`/`Affix.kind` 用回退后的 `i32` 数值，与游戏内实际生成的 `StatModifier` 完全一致。
- **部位 `slot` 解析**（预研 4.4）：`slot` 经上述 `TryParse` 语义能解析为数值 `v`，且 `EnumCatalog::name_of(EnumKind::EquipSlot, v)` 为 `Some(规范名)` 且 `规范名 != "None"` 且 `v != 0` 时，`equip_slot_value = v as i32`（超 `i32` 范围按回退处理）、`equip_slot_from_plan = true`；否则回退取 `def.equip_slot`、`equip_slot_from_plan = false`（无 `def` 时回退 `0`）。即部位非法时回退物品定义默认部位。

### 3.3 合成 `Slot` 与规则高亮

仅当 `def.is_some()`（`resolvable`）时做规则评估：

1. 构造 `model::Slot`：
   - `index: 0`、`count: item.qty as i64`（按 `Slot.count` 的实际类型转换，核实现有 `model.rs` 中 `count` 字段类型后精确匹配）、`uid: None`、`slot_locked: false`、`issues: Vec::new()`。
   - `item: Some(ItemDef { asset: Some(item.base_item_id.clone()), item_type: def.item_type, equip_slot: equip_slot_value, base_rarity: rarity_value as i32（超范围按回退品质值）, class_mask: def.class_mask, max_stack: def.max_stack })`。
   - `instance`：当 `def.item_type == value_of(EnumKind::ItemType, "Equipment").unwrap_or(3)`（优先从 `EnumCatalog` 查 `"Equipment"` 常量值，不写死 3，查不到时回退 3）或 `!item.modifiers.is_empty()` 或 `item.item_level > 0` 时，使用 `InstanceState::Present(Instance { item_level: item.item_level, rarity: rarity_value_i32, locked: false, affixes, upgrade_level: None, is_ancient: Some(item.ancient), is_black_mist: Some(item.black_mist) })`；其余使用 `InstanceState::None`。
2. 对 `rules.active()`（只含已启用且 `RuleStatus::Valid` 的规则，按文档顺序）逐条调用 `eval::evaluate(rule, ContainerKind::Inventory, &slot)` 收集 `Evaluation`；用 `combine(evaluations.iter().map(|e| &e.verdict))` 得 `(outcome, decider_index)`。
   - `decider_name = decider_index.and_then(|i| rule_refs.get(i)).map(|(_, r)| r.entry_name_or_name)`——注意 `active()` 产出的 `(entry, rule)` 中规则名称字段在 `CompiledEntry.name`（核对 `compile.rs`：`active()` 返回的元组首元素 `&CompiledEntry` 含 `name: String`，用 `entry.name.clone()`）。
   - `active_rule_names`：遍历 `evaluations` 与对应 `entry`，收集 `VerdictKind::Match` 或 `VerdictKind::Unknown`（`e.verdict.kind()` 匹配）的规则 `entry.name`，去重（同名规则保留一次或按出现顺序保留，首版直接保留前 8 条不强行去重）并截断至最多 8 条。
3. 只输出 `Outcome` 与规则名称字符串，不读取 `entry.action` 做任何动作，不接触 `write_allowed`。

## 4. `deskrawl-app` 接口与 JSON（`src/app.rs`、`src/routes.rs`、`src/backend.rs`）

### 4.1 `GameBackend` 扩展

新增带默认实现的方法（与 `character_equipment`、`storage_state` 同模式）：

```rust
fn wave_plan_preview(&self) -> Result<deskrawl_game::WavePlanPreview, AppError> {
    Err(AppError::Game("当前后端不支持掉落计划读取".to_owned()))
}
```

`GameReader` 实现为 `self.with_connection(|c| c.wave_plan_preview())`（`with_connection` 已把 `GameError::ProcessExited` 转为 `AppError::GameLost` 并断开，其余 `GameError` 转为 `AppError::Game`）。所有测试 `FakeBackend` 无需强制实现（但测试替身增加对应覆盖字段以便集成测试）。

### 4.2 `GET /api/v1/plan/preview`

在 `routes::router` 增加 `.route("/plan/preview", get(plan_preview))`；handler 使用 `tokio::task::spawn_blocking` 调用 `app.plan_preview_json()`（与 `/character`、`/storage` 一致），返回 200 JSON。

未连接时后端 `GameReader` 返回 `AppError::NotConnected`（409）；接口本身不需要先有背包快照（只要求已连接且有 `enum_catalog`）。若 `enum_catalog` 为 `None` 但已连接，返回 `AppError::NotConnected`（前端在未连接时本就不轮询）。

响应 JSON 结构：

```json
{
  "status": "ready",
  "reason": null,
  "reason_code": null,
  "area": "Combat",
  "game_state": "Playing",
  "character_mode": "Online",
  "summary": {
    "map_id": "…或 null",
    "difficulty": "…或 null",
    "mythic_tier": 0,
    "is_mythic_map": false,
    "wave_count": 10,
    "valid_item_count": 20,
    "skipped_item_count": 0,
    "total_qty": 25,
    "total_gold": 1234,
    "total_planned_xp": 56789,
    "rules_available": true
  },
  "waves": [
    {
      "wave": 1, "wave_type": "", "level": 10,
      "enemy_count": 12, "boss_groups": 0, "planned_xp": 1200,
      "gold": 50, "potion_charges": 1, "loot_present": true,
      "items": [
        {
          "name": "显示名或 baseItemId", "icon_asset": "baseItemId 或 null",
          "category": "equipment", "category_label": "装备",
          "rarity": { "value": 3, "name": "Legendary", "label": "传说", "color": "#rrggbb 或 null", "fallback": false, "raw": "Legendary" },
          "rarity_color": "#rrggbb 或 null",
          "equip_slot": { "value": 1, "name": "Weapon", "label": "武器", "from_plan": true } ,
          "item_level": 12, "qty": 1, "ancient": false, "black_mist": false, "sockets": 0,
          "drop_id": "…", "base_item_id": "…",
          "resolvable": true,
          "skipped_reason": null,
          "modifiers": [
            { "text": "力量 +5", "stat_label": "力量", "kind_label": "固定值", "value": 5.0, "value_text": "5", "raw_stat": "Strength", "raw_kind": "Flat", "warning": null }
          ],
          "rule": { "outcome": "match", "decider": "规则名或 null", "active_names": ["…"], "highlight": true }
        }
      ]
    }
  ],
  "issues": []
}
```

组装规则：

- **本地化语言 `lang`**：沿用 `effective_language(&inner)`，无物品目录时默认语言回退 `"English"`。
- **`name`**：`resolvable` 时 `item_catalog.item_name(&base_item_id, lang).unwrap_or(&base_item_id)`；不可解析（`def` 为 `None`）时 `item_catalog.item_name(...)` 若存在也可用，否则回退 `baseItemId`（前端名称旁显示未识别说明）。`icon_asset`：当 `base_item_id` 通过 `deskrawl_game::icons::is_valid_icon_asset` 时为 `Some(base_item_id)`，否则 `None`（前端用 `fetchIconDataUrl` 取图并自带首字占位回退；后端预览接口不触发图标提取或写盘）。
- **品质**：
  - `core::plan_preview` 输出 `rarity_value`、`rarity_constant`、`rarity_fallback`。
  - `name = rarity_constant`，`label` 在 `Some(const)` 时取 `item_catalog.enum_label(EnumKind::Rarity, const, lang).unwrap_or(const)`，否则用 `format!("#{rarity_value}")`；`color`：`black_mist` 时先取 `item_catalog.rarity_color("BlackMist")`，为 `None` 再回退 `rarity_constant.and_then(|c| item_catalog.rarity_color(c))`；非黑雾直接取 `rarity_color(const)`。
  - 顶层再放一个 `rarity_color` 与 `rarity.color` 相同的便利字段（或直接由前端读 `rarity.color`，只保留 `rarity.color` 一处即可，避免冗余——**只保留 `rarity.color`**）。
- **部位 `equip_slot`**：`{ value: equip_slot_value, name: enums.name_of(EquipSlot, v), label: 名称回退链（enum_label → 常量名 → 数值字符串）, from_plan: equip_slot_from_plan }`。
- **品类 `category`**：`item_catalog.item_category(base_item_id)` 存在时输出其 `as_str()` 与 `label()`；为 `None` 时按 `EnumCatalog::name_of(ItemType, item_type)` 调 `ItemCategory::from_item_type_name(...)` 回退（物品不可解析时传 `0` 或不传 `def` 的 `item_type`——用 `resolvable` 时的 `def.item_type`，不可解析时给 `"other"` / `"其他"`）。
- **词条 `modifiers` 每项**：
  - 有效数值 `v`（`Option<f32>`，`value_valid`）：`value_text` 在 core 或 app 用与前端 `formatValue` 一致的四位小数舍入格式化（或直接给 `value: Option<f32>` 由前端 `logic.js` 的 `formatValue` 格式化——**由前端 `formatValue` 格式化最统一**，后端 `value` 字段输出 `Option<f32>`（非有限已为 `None`）和 `value_valid: bool`）。
  - `stat_name`：若 `!stat_fallback` 且 `enums.name_of(Stat, stat)` 为 `Some(c)` 则取 `c`，否则取 `raw_stat`（用于回退标签展示时另算）；`stat_label`：`stat_fallback` 为 `false` 且 `name_of(Stat, stat)` 为 `Some(c)` 时取 `item_catalog.enum_label(Stat, c, lang).unwrap_or(c)`，否则取 `item_catalog.enum_label(Stat, &raw_stat, lang)` 或 `raw_stat`；`warning`：当 `stat_fallback` 为 `true` 时给中文警示“属性名未识别（游戏内将按默认属性结算）”，当 `kind_fallback` 为 `true` 或 `!value_valid` 时给对应中文警示（多条警示用顿号或分号合并为一条 `warning: Option<String>`，`None` 表示无警示）。
  - `kind_label`：`kind_fallback` 为 `false` 且 `name_of(ModifierKind, kind)` 为 `Some(c)` 时取 `item_catalog.enum_label(ModifierKind, c, lang).unwrap_or(c)`，否则取 `raw_kind`。同时保留 `raw_stat` 供需要时诊断展示。
  - `text` 不必后端拼好（前端用 `stat_label`、`kind_label`、`value_text` 组装展示，样式更灵活，并避免重复文本）。
- **规则编译**：`inner.rules.compile(enums)` 返回 `Ok(compiled)` 时逐物品调 `core::plan_preview` 传 `Some(&compiled)` 计算 `outcome`/`decider_name`/`active_rule_names`；若编译失败（`Err`）或 `inner.rules.rules.is_empty()` 时，传 `None`，输出 `outcome: "no_match"`、`highlight: false` 并在顶层 `issues` 追加一次“规则未编译或为空，本页暂不显示规则高亮”（编译失败时提示“规则编译失败，本页暂不显示规则高亮”，不阻断掉落预览本身）。`rule.highlight` = `resolvable && (outcome == Match || outcome == Unknown)`（无已启用规则时全部 `NoMatch`，不高亮）。
- **`reason_code`**：机器可读短码（`snake_case` 字符串），供前端展示图标/样式与在线首采核对使用：
  - 就绪时 `None`；门禁未放行分别为 `"not_in_combat"`、`"not_playing"`、`"not_online"`、`"plan_not_ready"`、`"map_not_ready"`、`"map_id_mismatch"`、`"waves_out_of_range"`（或合并进 `"plan_not_ready"`，细粒度码更便于首采诊断，全部支持）；连续重读不一致为 `"changing"`。
  - `game` 层 `WavePlanPreview` 直接携带 `reason: Option<String>` 与 `reason_code: Option<String>`，app 原样透传。
- **数值溢出保护**：`summary.total_qty` 用 `i64`（仅统计 `resolvable` 物品的正 `qty` 之和或全部 `resolvable` 物品的 `qty` 之和——口径：有效计划物品的 `qty` 饱和累加，`total_gold` 为各波 `max(0, gold)` 之和，`wave_count` 为 `waves.len()`）。`mythic_tier` 仅在 `is_mythic_map` 为真时非空返回（或原样返回由前端按 `is_mythic_map` 判断显示，选择后者保留原始信息）。
- **本地历史隔离**：`plan_preview_json` 不写 `inner` 状态字段（不需要存缓存，也不用改 `revision`），不写 `store`/磁盘文件、不发 SSE 事件、不触发 `monitor` 时间戳变更（避免掉落预览轮询连带触发背包全量快照刷新）。这一点很关键：**绝不调用会更新 `snapshot_at` 或触发 `labelled_preview` 的函数**。

## 5. 前端规范（`deskrawl-http` `web/`）

### 5.1 页签与生命周期

- `index.html`：在“角色”之后插入 `<button type="button" role="tab" id="tab-plan" aria-controls="panel-plan" data-tab="plan">掉落预览</button>`，并在 `panel-character` 之后插入 `<section class="panel" role="tabpanel" id="panel-plan" aria-labelledby="tab-plan" tabindex="-1" hidden></section>`。
- `app.js`：
  - `TABS` 在 `"character"` 后插入 `"plan"`。
  - 引入 `createPlanPreview` 并在 `start()` 中创建 `views.plan`。
  - `selectTab(name, focus)` 记录切换前的 `previousTab`：当 `previousTab !== name` 时先调用 `views[previousTab]?.hide?.()`（现有其他 view 未实现 `hide` 则安全跳过），再执行原有切换逻辑与 `views[name]?.show?.()`。
  - 监听 `window` 的 `pagehide` 事件，对当前 `views[activeTab]` 调用 `hide?.()`（页面卸载/关闭时立即停止轮询并释放内存计划数据）。
  - 连接状态变为非 `connected` 时，如果当前在 `plan` 页，下一 tick 会因接口 `409 not_connected` 自动转入未连接提示；同时在 `applyState` 非连接分支调用 `views.plan?.hide?.()`（或在 view 内监听 `state` 变化处理）——为保证切走/断连即清数据，在 `applyState` 非 `connected` 分支清空对 `plan` 的全局引用（本 view 不使用全局 `store` 存计划数据，`plan` 数据完全保存在 `view-plan.js` 闭包变量中，`hide()` 将其置 `null` 并清空 DOM）。
- `view-plan.js` 导出 `createPlanPreview(ctx, root)`，返回 `{ show, hide }`：

  - 内部状态：`timer: number | null`、`inFlight: boolean`、`generation: number`（每次 `show`/`hide` 自增，迟到响应发现 `gen !== generation` 直接丢弃）、`latest: object | null`（最近一次成功返回的数据，仅闭包持有）。
  - `show()`：先调 `stop()`（幂等清理旧定时器与在途代次）并自增 `generation`；渲染固定骨架（见 5.2）；立即执行一次 `tick()`；启动 `timer = setInterval(tick, 2000)`。
  - `tick()`：若 `inFlight` 或 `document.hidden` 为真则跳过本轮；置 `inFlight = true`，捕获本轮 `generation`；请求 `api.get("/plan/preview")`：
    - 成功：若 `gen === generation` 且定时器仍在运行，保存 `latest = data` 并调用 `render()`。
    - 失败：若是会话过期（`ApiError.info.sessionExpired`）静默忽略（全局已处理）；若 `gen === generation`，在状态横幅区显示中文错误（`not_connected` 显示“尚未连接游戏……”，其他错误显示“读取掉落预览失败：…”），并清空当前 `latest` 的计划列表（不保留旧局计划残留）。
    - `finally`：`inFlight = false`（仅当 `gen === generation` 时更新 DOM 状态）。
  - `hide()`：`clearInterval(timer)`、`timer = null`、`inFlight = false`、`generation += 1`、`latest = null`，`replace(root)` 清空全部 DOM。再次切回该页时 `show()` 从零重新拉取，绝不展示上一次离开时的旧计划。
  - 监听 `document` 的 `visibilitychange`：页面不可见时定时器 tick 自动跳过；重新可见且当前处于激活状态（`timer !== null`）时立即触发一次 `tick()`（切走标签页本身已由 `hide()` 停掉定时器）。

### 5.2 页面布局与展示

1. **固定顶部横幅（始终显示，门禁不满足时也显示）**：醒目提示“尚未结算计划，以实际获得为准。规则高亮按物品进入背包时的已启用规则判定，仅供参考，不会执行任何游戏动作。”
2. **工具栏**：“立即刷新”按钮（点击手动 `tick()`，正在请求时禁用）；右侧灰色小字显示自动刷新状态（“每 2 秒自动刷新（仅在本页打开时）”与最近刷新时间或状态文本）。
3. **状态/摘要区**：
   - 未连接：`store.state?.game?.status !== "connected"` 时显示“尚未连接游戏。连接在线角色并进入战斗关卡后显示掉落预览。”且不发起请求（`tick()` 开头判断 `ctx.connected()` 为假则直接渲染未连接态并返回，省掉无效 409 请求）。
   - `status !== "ready"`：显示 `reason`（回退按 `status` 给出的中文说明），底部仍有固定横幅，不渲染任何旧波次列表。
   - `status === "ready"`：摘要行显示当前关卡标识 `summary.map_id`（代码样式）、难度标签（`summary.difficulty` 非空时显示）、神话层数（`summary.is_mythic_map` 且 `mythic_tier` 非空时显示“神话层数 N”）、计划波数 `wave_count`、有效计划物品条目 `valid_item_count`（`skipped_item_count > 0` 时附加“（N 项无法解析将被跳过）”）、计划总经验 `total_planned_xp`（千分位格式化）、总金币 `total_gold`（`> 0` 时显示）。
4. **波次列表**：每波一个 `<details class="card plan-wave" open>`（前 10 波默认展开，更多波次可默认折叠——简单规则：`index < 10` 时 `open`，其余折叠以控制长图 DOM 开销）：
   - `<summary>`：第 `wave` 波（`wave_type` 非空时以括号附注，如“第 3 波（Boss）”——`wave_type` 是游戏原始字符串，作为文本节点渲染即可）、`level` 非 0 时显示等级、怪数 `enemy_count`（`boss_groups > 0` 时附“含首领组 X”）、计划经验 `planned_xp`、本波有效物品条目数。
   - 奖励区首行（`loot_present` 且 `gold > 0 || potion_charges > 0` 时显示）：`金币：{gold}` 与 `药水充能掉落：{potion_charges} 次`（对应项为 0 不显示）；`loot_present` 为 `false` 或本波无物品时显示“本波无计划物品奖励”。
   - 物品列表（两列自适应网格 `.plan-item-grid`）每张物品卡片 `.plan-item`：
     - 左侧图标：复用 `view-character.js` 的 `makeIcon` 模式（`isValidIconAsset(icon_asset)` 调 `fetchIconDataUrl(icon_asset)`，注意 `box.isConnected` 检查防迟到写入已卸载节点；失败回退名称首字占位块）。若 `resolvable == false`，整个卡片加 `.plan-item-skipped`（降低透明度、灰色边框），右上角显示“将跳过”徽标，卡片底部说明“该物品 ID 当前无法解析，实际结算将被跳过”，不显示规则高亮。
     - 名称行：物品 `name`（样式字重加粗），`qty > 1` 时右侧显示 `×{qty}`。
     - 徽标行：品质标签 `<span class="badge" style="color: ...">`（`rarity.color` 存在且符合 `#rrggbb` 格式时才内联 `style.color`，防 CSS 注入）；`ancient` 加“远古”小标签；`black_mist` 加“黑雾”小标签；`item_level > 0` 显示“等级 {item_level}”；部位标签 `equip_slot.label`（`from_plan == false` 且非装备类可只在 `title` 注明部位来自物品定义，避免界面过挤——装备/随机装备类显示部位标签）。
     - 规则高亮：`rule.highlight == true` 时卡片加 `.plan-item-match`（`outcome == "match"`）或 `.plan-item-unknown`（`outcome == "unknown"`）边框与底色高亮，并在卡片右上角显示“命中规则”或“规则待确认”徽标；命中/相关规则名放卡片 `title`（或悬停提示文本：`decider` 优先 + `active_names` 列表）。
     - 词条列表 `<ul class="plan-mod-list">`：每项显示 `stat_label`、`kind_label`（非 `Flat` 类型时或统一小字括号附注 `kind_label`，保持简洁：`kind_label` 非空时以 `（kind_label）` 或顿号附注——首版显示 `{stat_label}：{value_text}`，`kind_label` 作为灰色小字后缀 `{kind_label}`）、`value_valid == false` 时显示“数值异常”；`warning` 非空时该项词条下方/旁边显示 `warn` 色小字警示（带 `title=warning`），卡片角标处若有词条 `warning` 汇总显示一个“词条警示”小徽标提醒玩家。
5. **安全与可访问性**：全部动态文本通过 `el(tag, { text: ... })`（`textContent`）写入，禁止 `innerHTML` 拼接任何接口返回值。面板 `aria-live="polite"` 状态区只在状态文本变化时更新，避免每 2 秒让读屏器重复朗读整页。

## 6. 测试与验收口径

1. **`deskrawl-core` 单元测试**（`src/plan_preview.rs`）：
   - 品质精确匹配、大小写不同（如全小写 `legendary`）→ 回退数值 0 且 `rarity_fallback == true`、常量名为 `Common`；数字字符串解析与非法字符串回退。
   - `slot` 为有效部位（含 `Minion`）→ `equip_slot_from_plan == true`；`slot` 为 `"None"`/空串/未知串 → 回退 `def.equip_slot` 且 `from_plan == false`。
   - 词条 `stat`/`type` 回退数值 0（`Strength`/`Flat` 的测试枚举值）且 `Affix` 数值与回退标志正确；非有限 `f32`（NaN/Infinity）输出 `value: None, value_valid: false`。
   - 高亮复用一致性：构造规则集与合成 `Slot`，比对 `plan_preview` 输出的 `outcome` 与直接用 `eval::evaluate`/`combine` 对同字段 `Slot` 计算的结果完全一致；禁用规则与无效规则不参与；无已启用规则时 `outcome == NoMatch`、`highlight` 为假；`def` 为 `None` 时 `resolvable == false`、`outcome == NoMatch`。
2. **`deskrawl-game` 单元测试**（`src/wave_plan.rs` 内部 `#[cfg(test)]`，用 `process::tests::FakeMemory`、`il2cpp::tests::{build_class, offsets, ClassSpec}` 构造纯内存模拟对象，不访问真实游戏进程）：
   - 手工构造 `WavePlanLayout`（全字段运行时偏移表 + 枚举常量值）与模拟对象图（单例静态区、对象类指针与类元数据、SSO 原生缓冲、托管 UTF-16 字符串、`RunWave`/`PlanItem` 引用数组、`Dictionary<string, ItemData>` 桶/条目数组），调用与 `GameConnection` 共用的读取入口 `read_plan(mem, offsets, &layout)`：
     - 门禁逐条拦截：非 `Combat`（即使计划非空也不解析 `waves`）、非 `Playing`、非 `Online`、GM 与 WM 计划不同对象、`wm_valid` 为 `0`、WM 的 `MapData` 集合不含 `ActiveMap`、`mapId` 与原生名不等、`waves` 长度为 0。
     - 门禁全部满足时解析出完整波次、物品、词条与 `PlanEnemy` 汇总（`enemy_count`、`planned_xp`），字典含派生类 `ItemData` 实例（父链字段偏移定位）正常解析，`baseItemId` 未命中与 `m_CachedPtr == 0` 时 `def` 为 `None`。
     - 布尔字段出现 `2`、字符串长度超限、数组长度超上限 → 不输出 `ready` 半截数据。
     - 撕裂重试：用 `FakeMemory` 的“第 n 次读取后修改”钩子在首遍解析后篡改 `RunPlan.mapId` 或某波物品数量字段 → `Recorder.unchanged()` 返回 false 并自动重读，后续未再变化时成功返回新值（`ready`）；若每次重读后都被篡改则返回 `status == changing` 且 `waves` 为空。
     - 原生名称偏移自洽定位：构造 5 个模拟地图（部分带 `Prerequisite` 指针对象），在原生对象 `+0x38` 写入合法 SSO 名称，验证自动定位到正确偏移且 `ActiveMap` 名称读取正确；缓存偏移后改写缓存场景验证重新定位。
3. **`deskrawl-app` 集成测试**（`tests/plan_preview.rs`）：
   - 未连接时 `GET /api/v1/plan/preview` 返回 409 `not_connected`。
   - 用 `FakeBackend` 注入 `status = ready` 的计划（含普通装备、随机装备、未命中物品、大小写错误品质、非法词条字符串、`qty = 3` 堆叠物），预置匹配品质的规则 → 校验响应 `summary` 计数（`valid_item_count` 排除未命中项）、名称本地化、`rarity.color`（含黑雾键优先）、`icon_asset` 合法性过滤（含 `../` 的恶意 `base_item_id` 时 `icon_asset` 为 `null`）、`rule.outcome`/`highlight` 与词条 `warning` 文案。
   - `status = unavailable`（如 `reason_code = "not_online"`）时 `waves` 为 `[]`、`reason` 原样返回。
   - 规则编译失败（`compile` 返回 `Err`）时不阻断预览（`issues` 有提示且不高亮）；引用未知枚举名但 schema 合法的规则由 `compile` 标为 `Invalid` 并返回 `Ok`，经 `active()` 跳过而不高亮（预置 `rules.json` 场景覆盖）。
   - 连续调用两次接口后，检查助手数据目录（`data_dir`）内没有新增任何计划相关文件或历史存档文件。
4. **前端测试**：`web-tests/` 现有 node 测试全部通过；如向 `logic.js` 新增纯函数（例如计划词条数值显示文本或千分位整数格式化函数），补充对应 node 测试用例（非有限数、负数、`qty <= 1` 不显示后缀等）。
5. **工程门禁与本机实机核对**：
   - `cargo fmt --all`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked`（至少完整跑过受影响 crate 与全工作区无回归）、`node --test` 前端测试。
   - 在本机运行中的游戏上通过临时只读示例调用 `GameConnection::connect` + `wave_plan_preview()`（游戏进程权限仅只读）：验证类型识别（含计划装载方法指令识别布尔偏移、单例槽定位）在本机 metadata 上零报错通过，本地角色在城镇返回 `status == "unavailable"` 且 `reason_code == "not_in_combat"`（门禁 1 先于在线判定），进入战斗区则返回 `reason_code == "not_online"`，不写入游戏内存。
6. **提交**：更新 `docs/roadmap.md` 与 `CHANGELOG.md`，提交带 `-s`（Signed-off-by），不含 `.workbuddy/` 或 `target/`。
