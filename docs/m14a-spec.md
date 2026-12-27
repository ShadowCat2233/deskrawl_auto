# M14a 细化规范：合成自动化、成长预设与神秘商人策略

依据 `docs/m11-m14-plan.md`、`docs/m14a-spike.md` 与决策 D-037 起。所有写入默认关闭，遵循 D-010、D-016、D-020、D-022、D-023、D-024。

## 1. 协议 v4 与 `M14Actions` 白名单

### 1.1 共享内存布局（协议 v4）

- `PROTOCOL_VERSION = 4`，`SHM_SIZE = 65536`，魔数仍为 `DKEXEC02`（版本不符由 `Block::decode` 拒绝）。
- 钩子消息名统一改为 `deskrawl_auto.executor.v4`（宿主 `app/sys.rs` 与组件 `lib.rs` 同步，测试断言后缀 `.v{PROTOCOL_VERSION}`）。
- 响应区 `256..1024` 保持不变；在保留字段区与响应末尾之外新增**结果区**：
  - `RESULT_CAPACITY = 16384`，`OFF_RESULT_LEN = SHM_SIZE - RESULT_CAPACITY`（49152），`OFF_RESULT_TEXT = OFF_RESULT_LEN + 4`，`RESULT_MAX_JSON = RESULT_CAPACITY - 4`（16380）。
  - `PAYLOAD_CAPACITY = OFF_RESULT_LEN - OFF_PAYLOAD`（48128），`PAYLOAD_MAX_JSON = PAYLOAD_CAPACITY - 4`（48124）。编译期断言 `OFF_PAYLOAD + PAYLOAD_CAPACITY == OFF_RESULT_LEN` 且 `OFF_RESULT_LEN + RESULT_CAPACITY == SHM_SIZE`。
  - 响应新增标志位 `FLAG_RESULT_PRESENT = 1 << 4` 与 `FLAG_M14_ARMED = 1 << 5`，`FLAGS_KNOWN` 包含全部已定义位。
  - `Response` 新增 `pub result: Option<String>` 字段（`with_outcome` 默认 `None`）。`Response::encode` 先清零响应区与结果区再写入；写 `result` 时检查 UTF-8 字节长度 ≤ `RESULT_MAX_JSON`（超出截断或拒绝——规范定为**超长不写入并视为编码错误**，`encode` 返回 void 由调用方保证长度，组件统一用有界构造器 `set_result_bounded` 截断到合法 JSON 或 `None`，或 `component_respond` 前组件内长度自检）。为保证 `Response::encode` 纯函数且唯一编码：`Response::encode` 若 `result` 字节长度超过 `RESULT_MAX_JSON`，只写入前 `RESULT_MAX_JSON` 字节中满足 UTF-8 字符边界的部分？**否，截断会破坏 JSON**。定案：`Response::encode` 对超长 `result` 不写入文本（写 `FLAG_RESULT_PRESENT` 但 len=0 会违反一致性），因此组件内部所有生成 `result` 的函数必须保证输出长度 `<= RESULT_MAX_JSON` 才设置 `Some`（配方/节点/库存列表条数有固定上限：配方最多 128 条、天赋/生活技能 key 字符串经长度与条数上限约束、商人库存最多 128 槽），同时 `Response::encode` 若遇超长 `Some` 则回退为写一条固定 JSON `{"error":"result_too_large"}`，保证编码/解码严格往返且状态合法。
  - 解码一致性：`FLAG_RESULT_PRESENT` 置位时 `result_len <= RESULT_MAX_JSON` 且尾部全 0 且文本为合法 UTF-8；未置位时 `result_len == 0` 且 `result_text` 区全 0。违反返回 `ProtoError::ResultMismatch`。
  - `Block::decode`：状态非 `Done` 时结果区（`OFF_RESULT_LEN..SHM_SIZE`）必须全 0；非载荷类命令（非 `Arm`/`ArmManaged`/`ArmM14` 及 M14 JSON 参数命令）要求 `OFF_PAYLOAD..OFF_RESULT_LEN` 全 0。
  - `Request::encode` 清零 `OFF_PAYLOAD..OFF_RESULT_LEN`（不动结果区）；`host_begin_at` 额外清零 `OFF_RESULT_LEN..SHM_SIZE` 后再置 `Requested`。
- `Command::map_id()` 仍只用于 `EnterMap`；M14 参数全部通过强类型 serde JSON 结构放在 `OFF_PAYLOAD`（与 `Arm` 同机制），组件 `decode_region` 用 `#[serde(deny_unknown_fields)]` 结构解码后重新执行 `validate_params()` 与规范字一致性核对（`arg()`、`param_words()`、`map_id()` 必须与线上一致）。

### 1.2 `CommandKind` 新增（20..=26）

| 编码 | `Command` 变体 | 载荷 JSON 类型 | 说明 |
| --- | --- | --- | --- |
| 20 | `ArmM14(M14ArmPayload)` | `M14ArmPayload` JSON | 独立 M14 槽原子启用；离线校验 + 进程内 token/签名/RVA/代码摘要/字段类型/单例自类型核对 |
| 21 | `M14Query { kind: M14QueryKind, channel: u32 }` | 无（`arg=kind.code()`，`p0=channel`） | `M14QueryKind`：1 `CubeRecipes`、2 `TalentState`、3 `LifeSkillState`、4 `MerchantState`、5 `AuctionListStart`、6 `AsyncPoll`、7 `AsyncClear`、8 `InventoryInstances`（只读枚举背包各格 `uid`、`gen.InstanceId`、孔数/强化等级/强化次数与纯谓词 `gpc` 可交易预检 `tradable`，绝不发起上传或改锁）。5 使用 `channel == 2`、6/7 使用 `channel`（1=合成、2=拍卖列表、3=拍卖上传），1/2/3/4/8 `channel` 必须 0 |
| 22 | `CubeTransmute { slots: Vec<u32>, uids: Vec<String> }` | `{slots, uids}` | 恰好 9 个互不相同的背包格下标（各 `< 4096`），9 个非空 `ItemUid`（各 1..=96 字节，仅 `[A-Za-z0-9_-]`） |
| 23 | `AuctionUploadStart { slot_index: u32, uid: String, instance_id: String }` | 同结构 | `slot_index < 4096`；`uid`、`instance_id` 各 1..=128 字节，仅 `[A-Za-z0-9_-]`（不满足则在协议层拒绝） |
| 24 | `AuctionLocalRemove { slot_index: u32, uid: String }` | `{slot_index, uid}` | `slot_index < 4096`，`uid` 1..=128 字节字符集同上；调用 `euu` 精确移除 + `eua(false)` |
| 25 | `TalentAddPoint { key: String, max_points_cap: u32 }` | `{key, max_points_cap}` | `key` 长度 1..=128 字节、UTF-8 无控制字符（字典 key 原样回传）；`max_points_cap` 协议粗筛 `1..=70`，宿主默认 70 |
| 26 | `LifeSkillLearn { key: String, max_cost: u32 }` | `{key, max_cost}` | `key` 同 25；`max_cost` 为组件允许支付的最高单点金币价（含保留预算截断后），`1..=1_000_000_000` |

- `Request::encode` 对 22..=26 序列化其强类型参数 JSON（紧凑、≤ 1 KiB）；`decode_region` 按 `CommandKind` 还原对应结构并调 `validate_params()`。载荷非空校验把 20 与 22..=26 归入「允许非零载荷」集合。
- `Response` 回传约定：
  - 异步发起类命令（`CubeTransmute`、`AuctionUploadStart`、`M14Query` 的 `AuctionListStart`）：成功接受并投递返回 `Outcome::Ok`，`returned_a = 1` 表示回调已同步完成、`0` 表示在途需轮询；`refused` 表示未发起任何游戏调用。
  - `AsyncPoll`：返回 `returned_a` = `0`（仍在途）、`1`（完成且游戏回调 `ok=true`）、`2`（完成但回调 `ok=false` 或被游戏拒绝）、`3`（槽空闲/无任务）；详细结果 JSON 写入 `Response.result`（含 `error`、`output_uid`、`upgraded`、`gold_cost`、`count`、列表 `listings` 或错误 `error` 字符串）。超过组件超时（默认 120 秒，以发起时单调毫秒比较，在 Poll 时计算）时 `AsyncPoll` 返回 `returned_a = 4`（超时，结果未知），并标记槽为超时关闭（不再接受迟到写入），宿主**绝不重发原请求**，只做只读核验。
  - `AsyncClear`：释放该 channel 的 GC 句柄、清空静态槽并复位，返回 `Outcome::Ok`。组件同一时刻每个 channel 最多一个在途任务，channel 非空闲时新发起返回 `Refused(Reentrant)`。

### 1.3 `M14Actions` 结构（`actions.json` 可选 `"m14"` 段）

```json
{
  "methods": [ExecutorEntry...],
  "singletons": [ManagedSingleton...],
  "fields": [ManagedFieldRead...],
  "constants": { "game_state_playing": 1, "game_area_town": 1, "character_mode_online": 1 },
  "reads": { "save_busy": { ... } }
}
```

- `M14ArmPayload` 外层与 `ManagedArmPayload` 同形：`adapter_id`、`assembly_size`、`assembly_mtime_unix`、`m14: M14Actions`（JSON 字段名扁平为 `adapter_id`/`assembly_size`/`assembly_mtime_unix`/`m14`）。
- `M14Actions` 离线校验：
  - `methods` 键集合精确等于 `M14MethodKey::ALL`（19 项：item_by_uid、cloud_requests_pending、cube_recipes、cube_transmute、cube_save、remove_by_uid_pred、inventory_has_uid、auction_tradable、auction_list_fetch、auction_upload、talent_by_key、life_skill_by_key、talent_invested、talent_can_add、talent_add、life_skill_level、life_skill_next_cost、life_skill_learn、life_skill_can_learn），无重复，`ExecutorEntry` 各项字段校验与 `ManagedActions` 相同（含 `receiver` 与单例表交叉一致：`ManagedMethodMode::Singleton` 方法的 `receiver` 按 `entry.class` 匹配 `singletons` 中 `class` 相同的单例条目）。
  - `singletons` 键集合精确等于固定 8 键：`game_manager`、`save_system`、`inventory`、`area_manager`（`GameAreaManager`，用于组件内核对主城区域常量）、`cloud_client`、`talent_book`、`life_skill_book`、`merchant_ui`（`merchant_ui` 在 M14a 神秘商人只读查询中不强制非空，仅元数据核对自类型静态字段）。单例方法 `receiver` 与对应单例一致。
  - `fields` 键集合精确等于固定键集（复用 M13 `FieldKey::as_str()` 同名键 + M14 新键字符串，全部为实例字段 `is_static=false`）：
    - 复用：`gm_game_state`、`gm_scene_busy`、`area_game_area`、`inventory_slots`、`inv_slot_item`、`inv_slot_uid`、`inv_slot_locked`、`item_type`、`item_rarity`、`save_character_mode`（类与静态性与 `FieldKey` 规则一致）。
    - 新键：`gen_instance_id`（`GeneratedItemData`，`System.String`）、`gen_upgrade_level`（`GeneratedItemData`，`System.Int32`，`UpgradeLevel`）、`gen_upgrade_attempts`（`GeneratedItemData`，`System.Int32`，`UpgradeAttempts`）、`gen_socket_count`（`GeneratedItemData`，`System.Int32`，`SocketCount`）、`cube_from`（`CubeRecipe`，`System.String`）、`cube_to`（`CubeRecipe`，`System.String`）、`cube_chance`（`CubeRecipe`，`System.Single`）、`cube_count`（`CubeRecipe`，`System.Int32`）、`cube_gold_cost`（`CubeRecipe`，`System.Int32`）、`cube_min_item_level`（`CubeRecipe`，`System.Int32`）、`cres_upgraded`（`CubeResult`，`System.Boolean`）、`cres_gold_cost`（`CubeResult`，`System.Int32`）、`cres_output_uid`（`CubeResult`，`System.String`）、`cres_output_item`（`CubeResult`，`System.String`）、`tal_max_points`（`TalentData`，`System.Int32`）、`tal_level_req`（`TalentData`，`System.Int32`）、`tal_prereq`（`TalentData`，`TalentData`）、`tal_demo`（`TalentData`，`System.Boolean`）、`tal_remaining`（`PlayerTalentBook`，`System.Int32`）、`ls_max_level`（`LifeSkillNodeData`，`System.Int32`）、`ls_prereq`（`LifeSkillNodeData`，`LifeSkillNodeData`）、`gs_gamble_stock`（`SaveSystem`，`GambleSlotStock[]`）、`gst_slot`（`GambleSlotStock`，`System.String`）、`gst_level`（`GambleSlotStock`，`System.Int32`）、`gst_items`（`GambleSlotStock`，`GambleStockItem[]`）、`gsi_base_item`（`GambleStockItem`，`System.String`）、`gsi_slot`（`GambleStockItem`，`System.String`）、`gsi_rarity`（`GambleStockItem`，`System.String`）、`gsi_price`（`GambleStockItem`，`System.Int32`）、`aui_enabled`（`AuctionListResponse`，`System.Boolean`）、`aui_listings`（`AuctionListResponse`，`AuctionListing[]`）、`al_instance_id`（`LedgerEntry`，`System.String`）、`al_base_item`（`LedgerEntry`，`System.String`）、`al_rarity`（`LedgerEntry`，`System.String`）、`al_cancel_in`（`AuctionListing`，`System.Int32`）、`al_pending`（`AuctionListing`，`System.Boolean`）、`al_received`（`AuctionListing`，`System.Boolean`）、`aer_error`（`AuctionErrorResponse`，`System.String`）、`aer_cancel_in`（`AuctionErrorResponse`，`System.Int32`）、`acr_mail_unclaimed`（`AuctionActionResponse`，`System.Int32`）。另含 `gsi_item_level`（`GambleStockItem`，`System.Int32`）等共 10 复用 + 41 新增 = **51** 个字段键（完整精确列表以 `m14_field_specs()` 为准）。
    - 字段类型表同时写入 `ManagedFieldRead.value_type`，组件 `arm.rs` 用 `il2cpp_field_get_type` + `il2cpp_type_get_name` 逐字核对。
  - `constants` 3 项均 `>= 0` 且 `< 1_000_000`，且 `game_state_playing != game_area_town` 不要求（不同枚举可能同值！只校验非负范围，`game_state_playing` 与 `game_area_town` 分属不同枚举不做交叉不等断言）。

#### `M14MethodKey` 19 项与生成器结构规则（不写死混淆名/token/RVA/偏移）

单例方法模式 `ManagedMethodMode::Singleton` 的接收者按 `entry.class` 在 `M14Actions.singletons` 中匹配同类单例。

| 键 `as_str()` | 模式/类 | 签名（metadata 参数与返回） | 结构识别规则（额外条件） |
| --- | --- | --- | --- |
| `item_by_uid` | Static（类由 M13 复用） | `(System.String) -> GeneratedItemData` | 直接复用 `ManagedActions` 的 `item_by_uid` 条目（键名改为 `item_by_uid`，不重新解析） |
| `cloud_requests_pending` | Static `GameManager` | `() -> System.Boolean` | 复用 M13 同名键条目 |
| `cube_recipes` | Singleton `SaveSystem` | `() -> CubeRecipe[]` | `SaveSystem` 实例方法、`params==[]`、`returns=="CubeRecipe[]"` 唯一 |
| `cube_transmute` | Singleton `SaveSystem` | `ewo` 两参签名（`String[]` + `Action<...CubeResult...>`） | `SaveSystem` 实例方法，`params.len()==2`，`params[0]=="System.String[]"`，`params[1]` 以 `System.Action<` 开头且含 `CubeResult`，`returns=="System.Void"` 唯一 |
| `cube_save` | Singleton `SaveSystem` | `(System.Boolean) -> System.Void` | `SaveSystem` 实例 `(Boolean)->Void` 方法中，代码分析含非栈寄存器 `cmp byte [reg+disp],0`（`disp>0`）且直接调用一个声明类为 `GameManager` 的方法；候选须唯一（对应 `eua`） |
| `remove_by_uid_pred` | Singleton `SaveSystem` | `(Func<String,Boolean>) -> Int32` | `SaveSystem` 实例方法，1 参且 `params[0]` 以 `System.Func<` 开头含 `System.Boolean`，`returns=="System.Int32"` 唯一（对应 `euu`） |
| `inventory_has_uid` | Singleton `Inventory` | `(System.String) -> System.Boolean` | `Inventory` 实例方法精确签名唯一（`fuo`） |
| `auction_tradable` | Static `AuctionUploadSlotUI` | `(ItemData, System.String) -> System.Boolean` | 固定类 `AuctionUploadSlotUI` 上精确签名唯一（`gpc`） |
| `auction_list_fetch` | Singleton `CloudClient` | `byz` 签名 | `CloudClient` 实例方法 1 参，参数类型以 `System.Action<` 开头且含 `AuctionListResponse`，返回 `Void` 唯一 |
| `auction_upload` | Singleton `CloudClient` | `bzd` 签名 | `CloudClient` 实例方法 3 参，前两参 `System.String`，第三参以 `System.Action<` 开头且含 `AuctionErrorResponse`，返回 `Void` 唯一 |
| `talent_by_key` | Singleton `SaveSystem` | `(System.String) -> TalentData` | `SaveSystem` 上精确签名唯一（`esp`） |
| `life_skill_by_key` | Singleton `SaveSystem` | `(System.String) -> LifeSkillNodeData` | `SaveSystem` 上精确签名唯一（`esn`） |
| `talent_invested` | Singleton `PlayerTalentBook` | `(TalentData) -> System.Int32` | `PlayerTalentBook` 上精确签名唯一（`gig`） |
| `talent_can_add` | Singleton `PlayerTalentBook` | `(TalentData) -> System.Boolean` | 先找类内唯一静态 `(TalentData, Dictionary<TalentData,Int32>) -> Boolean` 方法 `gin`（参数运行时类型名以 `System.Collections.Generic.Dictionary<` 开头）与 `gig` VA；候选 `(TalentData)->Boolean` 实例方法中直接调用同时包含 `gin` VA 与 `gig` VA 者须唯一（`gij`） |
| `talent_add` | Singleton `PlayerTalentBook` | `(TalentData) -> System.Void` | `PlayerTalentBook` 实例 `(TalentData)->Void` 方法中直接调用 `gij` VA 者须唯一（`gis`）。生成结果再做源码断言：绝不包含 `gix`（不调 `gij` 自然不会入选） |
| `life_skill_level` | Singleton `PlayerLifeSkillBook` | `(LifeSkillNodeData) -> System.Int32` | 该类恰有两个此签名方法；`life_skill_next_cost` 是其中带直接 `jmp` 到 `LifeSkillNodeData` 声明的方法（`cly`）者，另一个为 `ggj`。若候选数不为 2 报规则错误 |
| `life_skill_next_cost` | 同上 | 同上 | 如上 |
| `life_skill_learn` | Singleton `PlayerLifeSkillBook` | `(LifeSkillNodeData) -> System.Boolean` | 该类实例 `(node)->Boolean` 方法中直接调用声明类为 `PlayerData` 且签名 `(System.Int32)->System.Void` 的方法（扣金币链）者须唯一（`ggq` 学习执行方法） |
| `life_skill_can_learn` | Singleton `PlayerLifeSkillBook` | `(LifeSkillNodeData) -> System.Boolean` | 非 `life_skill_learn` 且直接调用 `life_skill_next_cost` VA 的该类实例 `(node)->Boolean` 方法须唯一（`ggp` 可学习纯检查） |

修正：`M14MethodKey` 共 **19 项**（上述 18 行 + `life_skill_can_learn`，并在 `item_by_uid` 之外把 `life_skill_can_learn` 一并纳入固定表）。

新字段偏移的结构识别（`FieldDesc.value_type` 即运行时类型名）：
- `gen_instance_id`：`GeneratedItemData` 类上唯一非静态 `value_type=="System.String"` 字段。
- `cube_from`/`cube_to`/`cube_chance`/`cube_count`/`cube_gold_cost`/`cube_min_item_level`：按未混淆字段名 `from`/`to`/`chance`/`count`/`goldCost`/`minItemLevel` 在 `CubeRecipe` 上唯一匹配（`value_type` 分别核对为 `String`/`Single`/`Int32`）。
- `cres_*`：`CubeResult` 上按未混淆字段名 `upgraded`/`goldCost`/`OutputItemUid`/`outputItem` 唯一匹配。
- `tal_*`：`TalentData` 上按字段名 `MaxPoints`/`LevelRequirement`/`Prerequisite`/`IsLockedInDemo` 匹配；`tal_remaining` 为 `PlayerTalentBook` 非静态 `value_type=="System.Int32"` 字段中偏移最小者（须 `< 256`）。
- `ls_max_level`/`ls_prereq`：`LifeSkillNodeData` 上按字段名 `MaxLevel`/`Prerequisite` 匹配。
- `gs_gamble_stock`：`SaveSystem` 上非静态 `value_type=="GambleSlotStock[]"` 唯一字段。`gst_*` 按字段名 `slot`/`level`/`items` 在 `GambleSlotStock` 匹配；`gsi_*` 按字段名 `baseItemId`/`slot`/`rarity`/`price` 在 `GambleStockItem` 匹配（`GambleStockItem.slot` 是 `System.String`，注意按名称+类型双匹配）。
- `aui_enabled`/`aui_listings`：`AuctionListResponse` 上按 `enabled`/`listings` 匹配；`al_instance_id`/`al_base_item`/`al_rarity`：在 `LedgerEntry` 类上按字段名匹配（注意 `field.class` 填声明类 `LedgerEntry` 的 `ClassRef`，组件在 `AuctionListing` 子类对象上用 `read_ref`/`read_i32` 读取父类字段完全合法——IL2CPP `field_get_value` 按字段句柄偏移读取）；`al_cancel_in`/`al_pending`/`al_received` 在 `AuctionListing` 类上匹配；`aer_*` 在 `AuctionErrorResponse`、`acr_mail_unclaimed` 在 `AuctionActionResponse` 上按名称匹配。
- 所有 `field_offset` 均取 `FieldDesc.offset`（运行时 `arm.rs` 还会用 `find_field_at_offset` + `field_type_name` 复核句柄与类型一致）。对继承字段（`LedgerEntry` 声明、对象类型 `AuctionListing`），`arm.rs` 按 `f.class` 解析声明类再 `find_field_at_offset` 正确找到句柄；组件 `read_ref(obj, fh)` 不做严格类相等限制（`sys.rs` 的 `read_ref` 只查 `object_alive` 与字段非静态，兼容子类实例）。

`ArmM14` 与 `ArmManaged` 关系：组件状态里 `m14: Option<M14ArmedSet>` 与 `managed` 独立；`Unload` 或 panic 同时清空两者并释放 M14 桥资源（关闭桥开关、free 全部 gchandle）。`ArmM14` 失败保持旧 `m14` 槽不变（原子替换），`Probe` 若 `m14` 存在则一并重核对（失败清 `m14` 并返回 `Refused(ArmCheckFailed)`）。

## 2. 组件原语行为与安全门

所有 M14 写命令公共前置（在 `handler.rs` 分发到 `m14` 模块前或模块内完成）：
1. `threads_ok`（回调线程 = 窗口线程 = IL2CPP VM 线程）；
2. `state.m14` 存在且 `set.adapter_digest == request.adapter_digest`；
3. `rt.save_system_busy(&set.save_busy) == Some(false)`；
4. 存档/写入型命令（22–26，查询类只读命令豁免第 5 条但同受线程约束）检查游戏状态：`GameManager` 单例存活，`gm_game_state` == `constants.game_state_playing`；区域：`area_manager` 若包含则核 `area_game_area == game_area_town`——为确保「仅主城整理执行」，M14 单例表额外把 `area_manager` 作为第 8 个固定单例（复用 M13 `area_manager` 单例，`GameAreaManager`），强制校验 `area_game_area == game_area_town`，读不到区域一律 `Refused(WrongGameStateOrArea)`。同时 `save_character_mode` 读不到或 `GmSceneBusy == true`（`gm_scene_busy` 必须可读且为 false）拒绝；传送读条/云请求未决：`cloud_requests_pending` 返回 true 时拒绝写命令（`SceneBusy`）。
5. 查询类只读命令（`M14Query` kind 1–4、6）在任意游戏状态下允许执行（只读），但同样要求线程、适配包摘要与 save_busy 读数正常（查询 kind 6 `AsyncPoll` 只读内存槽，不依赖游戏对象，可在任意状态返回槽状态以便宿主收敛收尾）。

### 2.1 `CubeTransmute { slots, uids }`（仅主城）

- 公共前置 + 城镇检查。
- 通过 `Inventory` 单例读 `inventory_slots` 数组（`array_len` 在 1..=4096 且 `max(slots) < len`）。对每个 `i in 0..9`：
  - `slot = array_ref_at(arr, slots[i])` 非空且 `object_alive`；
  - `InvSlotUid` 字段读出的字符串（`rt.read_string`）与 `uids[i]` 完全相等，否则 `Refused(ItemNotFound)`（不发起合成）；
  - `InvSlotLocked` 为 true 时拒绝 `Refused(LockedOrProtected)`（保护用户锁定格；与 `ewp` 原生锁定拒绝一致）；
  - `InvSlotItem` 非空。
  - 装备/已穿戴保护：背包格来自 `Inventory`（穿戴品不在背包槽数组内），且 `ewp` 原生另有 `cube_input_equipped` 拒绝；宿主侧规划器额外用外部只读快照核对装备穿戴映射与强制保留名单。
- 调用 `ewo`：
  - 构造 `String[]`：`rt.string_array_new`（按 `ewo` 第 0 参 `Il2CppType` 经 `il2cpp_class_from_type` 得数组类，`il2cpp_array_new` 创建并写入 `rt.string_new_utf8` 创建的字符串元素）。
  - 创建通道 1 的 `Action<Boolean,CubeResult,String>` 委托（trampoline 保存 `ok`、从 `CubeResult*` 按槽配置偏移读 `upgraded`/`goldCost`/`OutputItemUid`/`outputItem`，从第 3 参 `String*` 读 `error` 文本——纯内存有界拷贝）。
  - 记录 `in_flight` 元数据（通道 1、起始单调毫秒、期望 9 个 uid 摘要哈希/数量）在 `ExecutorState.m14_rt`；调用 `ewo`（`ReturnKind::Void`）**仅一次**。
  - 若 `invoke` 返回托管异常：立即清理通道并返回 `Failed(ManagedException)`。若正常返回：返回 `Outcome::Ok`，`returned_a` 按通道是否已终态写 1 或 0。
- 结果核验责任在宿主（见第 3 节）：组件回调里的 `OutputItemUid` 与 `ok` 只是回执线索，宿主必须以只读背包快照比对 9 个材料 uid 消失与产物的真实存在作为最终依据。

### 2.2 `TalentAddPoint { key, max_points_cap }`（只加不减）

- 公共前置 + 城镇检查。
- `talent_book` 单例非空；`talent_by_key`（`SaveSystem::esp`）传 `key`（`string_new_utf8` 构造，字符数 ≤ 128）调用，返回 `TalentData` 非空，否则 `Refused(ItemNotFound)`。
- 检查 `tal_demo`（若读取成功且 true 拒绝 `LockedOrProtected`）；读 `tal_invested` 前次点数 `before`（调用 `talent_invested` 方法）；检查已投入点数上限（宿主预算与组件 cap）：用 `gij`（`talent_can_add`）纯检查必须为 true，否则返回 `Refused(CooldownOrNotReady)`（如点数不足等升级，不消耗任何东西、可稍后由规划器再次决定，但本命令本身绝不自动重试）。
- 额外硬上限：若 `max_points_cap` 为 1..=70，组件检查「当前角色已投入点数」? `tal_remaining` 是剩余点数，`before + (原始点数)`——由于方案总预算由宿主控制，组件以 `gij` 返回 true 为前提（原生 `gij` 已保证有剩余天赋点）且本次只加 1 点；同时检查 `tal_remaining` 可读且 `> 0`。
- 调用 `talent_add`（`gis`）一次（`Void`）；回读 `talent_invested` 得 `after` 与 `tal_remaining`：若 `after == before + 1` 返回 `Outcome::Ok`、`returned_a = after`、`returned_b = remaining`；否则返回 `Outcome::Unknown`（宿主读回核对、绝不自动重发）。

### 2.3 `LifeSkillLearn { key, max_cost }`

- 公共前置 + 城镇检查。
- `life_skill_by_key`（`esn`）解析节点非空；`life_skill_level`（`ggj`）读 `level_before`，`ls_max_level` 字段读 `max_level`，要求 `level_before < max_level`；`life_skill_next_cost`（`ggo`）读 `cost`，要求 `cost > 0 && cost <= max_cost`（组件费用保护上限）；`life_skill_can_learn`（`ggp`）必须为 true，否则 `Refused(CooldownOrNotReady)`。
- 调用 `life_skill_learn`（`ggq`）一次（`Bool`），随后读 `ggj` 得 `level_after`：
  - 若 `ok == true && level_after == level_before + 1`：`Outcome::Ok`，`returned_a = level_after`，`returned_b = cost`。
  - 若 `ok == false && level_after == level_before`：`Outcome::Refused(CooldownOrNotReady)`（未生效且等级未变——但为防扣费副作用，仍归 `Outcome::Unknown` 更安全：定案返回 `Outcome::Unknown`、`returned_a = level_after`、`returned_b = cost`，宿主只读核对金币与等级，绝不自动重发）。

## 3. 宿主合成执行闭环（D-016 + 只核验不重发）

### 3.1 三类独立开关与确认

配置 `settings.m14`（新增嵌套 serde default，`deny_unknown_fields`）：
- `gem_cube_enabled`、`rune_cube_enabled`、`equip_cube_enabled`（均默认 `false`，分别对应宝石、符文、装备合成计划执行）；
- `talent_preset_enabled`（默认 `false`）、`talent_max_points`（默认 70，范围 1..=70）、`talent_plan`（四职业各自保存的节点 key 列表，缺省为空即不做）；
- `life_skill_enabled`（默认 `false`）、`life_skill_reserve_gold`（默认 0）、`life_skill_plan`（目标 key 优先级列表或节点 key 顺序，空列表时按内置优先路径由只读快照推导）；
- `merchant_strategy`（`merchant_enabled` 默认 `false`；`return_town_ratio_pct` 默认 85、`reserve_ratio_pct` 默认 0、10 部位件数默认全 0；受第 5 节边界约束只做只读规划与展示）。

开启任一 M14 写开关或手动执行一次合成/加点/学习都要求显式 `confirm_risk: true`，确认文案必须包含：**「合成概率失败会消耗材料，且产出不保留强化、词条与孔位；每次真实写入前会自动完整备份存档目录」**。配置中记录 `risk_confirmed_at` 或要求每次开关从 false→true 都带 `confirm_risk`（与 `managed_set_settings` 一致的语义）。另外复用既有总安全门：`auto_execute` 或独立 M14 执行开关、鼠标左键未按下、会话「未在拖拽」确认（手动单次 API 执行用 `confirm_risk` 替代拖拽确认或同样要求鼠标未按下，定案：手动单次 API 要求 `confirm_risk: true` + 鼠标左键未按下 + 主城 + 托管未在运行物品操作）。

### 3.2 材料候选选择（`deskrawl-core` 纯函数，全离线单测）

输入：只读快照（`ContainerSnapshot` 背包槽：槽位下标、`ItemSnapshot` uid、细分类 `ItemCategory`、品质 `Rarity`、基础名/资产键、等级、强化/孔数、锁定状态、`IsAncient`/`IsBlackMist` 标记）、已穿戴物品 uid 集合（角色装备槽与仆从装备槽）、用户强制保留 uid 集合、硬保护谓词结果、配方 JSON（`from`/`to`/`count`/`chance`/`goldCost`/`minItemLevel`）、类别（Gem/Rune/Equipment）与目标配方标识。

规则：
1. 跳过：槽位空或数量 0、`Locked` 为 true 的物品（默认保护锁定格）、已穿戴 uid、强制保留 uid、命中硬保护（含 D-030/D-031 神圣/特定护规则，装备合成默认额外排除已投资装备：`UpgradeLevel > 0 || UpgradeAttempts > 0 || SocketCount > 0`——提示中明确告知「不保留强化/词条」，已投资装备默认不放入材料，除非用户在高级选项显式允许）。
2. 宝石合成：只选细分类为宝石（Gem）且品质/等级符合配方 `from` 与 `minItemLevel` 的同配方材料堆，凑足 `count`（配方要求 9 槽时 `count` 必须等于 9 或按实际 `ewf` 与原生校验：定案 `slots` 协议固定 9 格，`count` 若 <9 用同批合格材料补足到 9 会多耗材料——**绝不补足**！只选 `count == 9` 的放置型配方走 `ewo`；`count != 9` 的配方本轮规划跳过并记录原因 `unsupported_slot_count`）。
   - 核对：`ewp` 原生「放置槽」与 `count` 关系在实机只读预研后确认；为安全起见，`CubeTransmute` 协议层要求 9 个互不相同的槽位，宿主规划器仅对 `recipe.count == 9` 的配方生成批次（3 合 1 装备配方如存在则不由本命令执行，如实说明），保证输入个数与原生期望严格一致。
3. 符文合成：只选细分类为符文（Rune）且未在强制保留名单、未锁定、符合配方 `from` 的材料。
4. 装备合成：只选装备类（排除神圣作为普通材料，除非配方明确为 `神圣 -> 远古神圣` 的指定神圣合成类型且开关为 `equip_cube_enabled`——神圣合成要求材料同名：`from` 与基础物品资源名一致），跳过穿戴/保留/强化/有孔装备。
5. 同一批 9 件品质/`from` 匹配、等级满足 `minItemLevel`、金币余额 ≥ `goldCost`（由宿主快照金币字段核对）；不足 9 件返回空批次（不部分提交）。

### 3.3 单批执行状态机（宿主，串行）

每次合成前：
1. 只读门：开关已开、风险已确认、游戏 `Playing` 且区域为 Town、无传送读条、`!scene_switch_busy`、存档不忙、深度托管未处于物品操作（执行前若深度托管在运行，先暂停并等待其回到城镇空闲状态，否则拒绝）、鼠标左键未按下。
2. **写前备份**：`self.store.backup_game_saves(&dirs, &context)` 完整备份存档目录，备份失败立即中止（不装钩子、不发请求）。回执记录备份 id/path/files/bytes。
3. 会话就绪：复用 `native_session` 长驻会话；确保已 `ArmManaged`（若需）且已 `ArmM14`（首次或失效时）。注意协议 v4 后新旧 DLL 消息名不同，需重新编译部署组件 DLL 到应用可加载目录并通过 `verify_dll_sha256` 校验（开发验收直接指向新构建产物路径或按现有部署流程）。
4. 发送前把 `{ intent_id, kind: "cube", uids: 9个uid, slot_indices, recipe, gold_before, inventory_sig_before, started_at_ms }` 原子写入 `<数据目录>/runtime/m14-cube-pending.json`（已存在未闭环记录时**先核验旧记录、拒绝叠加新写**）。
5. 投递 `Command::CubeTransmute`（超时短：`claim_timeout` 5s、`done_timeout` 10s）：
   - 若 `NotClaimed` 或组件明确 `Refused`（前置拒绝未调用游戏）：删除 pending 文件（组件返回明确拒绝说明未发起；仅 `NotClaimed` 由 `host_cancel` CAS 保证组件未执行，也可安全清除并记录回执）。
   - 若 `TimedOut`、`Unknown`、投递 IO 错误或 `returned_a == 0`：进入**在途核验**分支——绝不重发 `CubeTransmute`；循环（最多例如 60 秒，每秒 1 次）发送只读 `M14Query { kind: AsyncPoll, channel: 1 }` 与只读背包快照：
     - 若 Poll 返回终态（`returned_a` 1/2/4）记录回调结果并发送 `AsyncClear`；若返回 3（槽空闲）以背包快照为准；
     - 核验完成判据：9 个材料 `uid` 在背包中**全部不再出现**（或部分消失且出现对应产物 uid——出现任一预期材料消失/产物新增证据即进入收敛，不因 `returned_a` 单项判定）；若材料全部仍在且回调返回 `ok=false` 且槽已清空 → 判定未发生消耗，闭环 pending 并返回 `NoOp`/游戏拒绝码；
     - 核验窗口结束仍无法确认结果 → 保留 `m14-cube-pending.json`，向用户报告 `Unknown`（下次启动/下次操作先只读核验，绝不重发同一批材料；只有人工在界面点「核对并清除在途标记」且当前快照确认材料仍在且无产物时才允许清除）。
6. 正常完成后：再次外部只读快照比对（材料 uid 集合变化、产物 uid 列表、金币变化）写入执行回执（`source = "m14"`），清理 pending 文件并发送 `AsyncClear` 释放组件资源。

## 4. 成长预设执行（宿主状态机）

### 4.1 天赋预设（四职业独立、最多 70 点、只加不减）

- 四职业配置独立存储（键按职业枚举名/标识，切换职业不串计划）；组件每次从当前 `PlayerTalentBook` 读实时状态，天然对应当前角色。
- `deskrawl-core::growth::plan_talent_alloc` 纯函数：
  - 输入：节点列表（`key`、`prereq: Option<key>`、`invested`、`max_points`、`level_req`、`can_add`（组件 `gij` 实时结果）、`demo`）、当前可用剩余点数 `remaining`、用户期望目标分配 `desired: Map<key, target_points>`、`max_total`（默认 ≤70）。
  - 顺序：先按目标深度优先补齐 `Prerequisite` 前置链（拓扑顺序，前置未满足先点前置，排除 `demo` 节点）；每步检查目标未超 `MaxPoints` 与 `desired`；受 `min(remaining, max_total - total_invested)` 点数预算约束；点数不足时停止并返回 `partial` 状态（说明需升级获得更多点数，剩余目标保留给下次执行）。
  - **绝不产生任何减点/洗点动作**（协议里根本没有减点命令）；若用户把目标点数调低，已投入点数保持不变并在界面提示「工具只加不减，已投入点不会被洗掉」。
- 宿主每次执行循环最多提交有限步数（例如单次运行最多 70 次加点调用，且每次调用前重新拉 `M14Query::TalentState` 只读快照确认 `can_add` 与 `invested`）；每次写前完整备份存档（同一批次策略：遵循 D-016「每次真实写入前完整备份」，执行器内可每次调用前备份，磁盘开销可接受——按 D-016 严格执行每次 `TalentAddPoint` / `LifeSkillLearn` 调用前都备份）；任一步返回非 `Ok` 或结果非预期立即停止，不盲目重试；对已返回 `Ok` 但回读不符的标记 `Unknown` 并停止。

### 4.2 生活技能预设（85 节点、优先路径、前置补齐、金币保留预算）

- `deskrawl-core::growth::plan_life_skill_learn` 纯函数：
  - 输入：节点列表（`key`、`prereq`、`level`、`max_level`、`next_cost`、`can_learn`（组件 `ggp`）、`locked_demo`）、当前金币 `gold`、用户保留预算 `reserve_gold`、优先目标 key 列表 `priority_targets`。
  - 预算门：仅当 `gold >= next_cost + reserve_gold` 才允许学习；金币不足时跳过该节点继续看其它不依赖它的可行节点，但保留预算绝不被击穿。
  - 优先路径：按 `priority_targets` 顺序深度优先展开 `Prerequisite` 链，先补前置直到前置满级（或达到目标等级要求），再升当前节点；优先目标都满级后，如配置了「点满剩余」标志再按原生列表顺序补齐其余非 demo 节点；否则只完成优先路径。
  - 输出有序的单步计划队列（每步 `{ key, expected_level_after, max_cost }`），宿主逐步执行，每步前备份并重新读取只读节点状态（执行前若 `ggp` 为 false 或价格超出 `gold - reserve_gold` 则跳过该步并记录原因）。

## 5. 神秘商人策略（M14a 交付边界；其“仅 plan_only 不购买”限制已于 M16b 由 D-052 撤销，本地离线角色原生购买见 `m16-spec.md` 第 8 节）

- `M14Query` kind 4 `MerchantState` 只读返回 `SaveSystem.oyh`（`GambleSlotStock[]`，最多 64 槽、每槽最多 64 件商品有界序列化）的槽位/等级/难度与商品（`baseItemId`、`slot`、`rarity`、`price`、`itemLevel`），宿主结合外部快照的灵魂碎片数量、`PlayerLifeSkillBook` 圣匣等级（由生活技能只读列表匹配「灵魂圣匣」节点 key 名称或固定 LifeSkillFeature 等级增量——容量计算函数 `soul_shard_capacity(base=2000, relic_tier: u32) = min(3000, 2000 + [0,100,200,300,400][tier.clamp(0,4)])`）与区域解锁状态计算。
- `deskrawl-core::merchant_plan` 纯函数：
  - 输入：解锁标志 `unlocked`（未解锁直接拒绝并说明原生条件 20 级/2000 金/3 恶魔头骨由游戏原生解锁，工具不代解锁）、当前灵魂碎片 `shards`、圣匣容量等级 `relic_tier`、`return_town_ratio_pct`（默认 85，0..=100）、`reserve_ratio_pct`（默认 0，0..=100）、10 部位配置件数（默认全 0）、实时报价槽列表（含部位字符串、单价、可用实例数）、背包剩余空位、库存缓存年龄/在线状态。
  - 规则：
    - 灵魂碎片数超过触发线 `capacity * return_town_ratio_pct / 100`（或已在商人窗口且用户手动触发）才启动采购批次；采购目标只花「超出保留线 `capacity * reserve_ratio_pct / 100` 的部分」。
    - 轮换队列：按 10 部位菜单固定顺序轮询已配置件数 > 0 的部位，逐部位购买，直到该部位本轮配额用完或背包空位不足（满包信号返回 `NeedTidy` 让宿主先走整理流程）或预算到保留线；同部位同价每批连续购买最多 **10** 次，达到 10 次后推进到下一部位再轮换（不会在同一槽位死循环）。
    - 单笔价格必须 `> 0`，预算扣减精确；`online == true` 时要求 `quote_age_ms <= MAX_ONLINE_QUOTE_AGE_MS`（例如 30 秒），过期报价拒绝规划。
  - 全部规则离线单元测试覆盖：未解锁拒绝、保留线不击穿、满包信号、单批 ≤10、轮换顺序、非正价格拒绝、报价过期拒绝。
- 原生购买边界：如 `docs/m14a-spike.md` 第 5 节所述，本里程碑**不开放原生无窗口自动购买命令**；API `/m14/merchant/plan` 返回只读规划（买什么部位、多少次、单价与预计剩余碎片），并在响应中明确 `execution_mode: "plan_only"` 与原因。默认开关 `merchant_enabled` 保持关闭；未来完成窗口/无窗口购买唯一性预研后再开执行开关（在文档与 UI 明示当前为只读规划）。

## 6. API 路由（M14a）

全部挂 `/api/v1/` 下：
- `GET /m14/overview`：返回 M14 开关设置、当前是否可执行（主城/忙/托管状态/备份目录）、只读配方列表缓存（首次请求或 `?refresh=1` 时经 `M14Query::CubeRecipes` 拉取并本地内存缓存，不落派生数据到仓库）、天赋/生活技能/商人只读状态与规划结果、在途 pending 记录状态。
- `PUT /m14/settings`（或 `POST /m14/settings`）：更新 M14 配置，`deny_unknown_fields` 校验，任何写开关 false→true 必须 `confirm_risk: true`。
- `POST /m14/cube/run`：手动触发一次或按上限 N（默认 1，最大 10）批次的三类合成（指定 `kind`: `"gem"|"rune"|"equip"`，`confirm_risk: true`）。返回每批回执（备份信息、发起响应、轮询核验结果、前后快照摘要、材料/产物 uid 变化、状态）。
- `POST /m14/growth/run`：`{ "scope": "talent"|"life_skill", "confirm_risk": true }` 执行一次成长规划（受最大步数限制，逐步备份与回执）。
- `POST /m14/pending/clear`：`{ "kind": "cube", "confirm_risk": true }` 仅在只读快照确认旧 pending 材料未消耗时允许清除陈旧 pending 标记；材料已消失则拒绝手工清除并提示自动核验闭环。

## 7. 离线测试要求

- `deskrawl-exec-proto`：v4 布局首尾断言、64 KiB 编解码往返、结果区正常/超长/尾部非零/flag 不一致测试、M14 各命令参数边界与规范字篡改拒绝测试、`M14Actions` 与 `ArmM14` 载荷 JSON 尺寸测试（≤ `PAYLOAD_MAX_JSON`）。
- `deskrawl-game`：`m14_entries` 规则虚拟 `ManagedView` 测试（候选 0 / 2 报 `NotFound`/`NotUnique`；确认 `gix` 不在白名单）+ 真实游戏目录门控测试（`DESKRAWL_GAME_DIR` 设置时验证 19 方法、8 单例、51 字段全部唯一识别并通过 `validate()`，序列化进 `ArmM14` 载荷 ≤ `PAYLOAD_MAX_JSON`），以及源码扫描测试（无大数字面量硬编码）。
- `deskrawl-executor`：基于 `managed_sim` 扩展的 M14 模拟测试——合成成功同步回调、合成异步延迟回调（多次 Poll 后完成）、合成概率失败/材料不足（回调 ok=false 且背包未变）、锁定格/错 uid 拒绝、非主城拒绝、连续发起防重入、天赋只加不减与点数不足拒绝、生活技能费用超过 `max_cost` 拒绝、费用扣除与等级核验、`Unload` 释放桥资源与关闭开关、共享内存真实链路 `handle_request` 往返测试。
- `deskrawl-core`：材料筛选（穿戴/锁定/保留/硬保护/已投资排除）、合成批次完整性、天赋拓扑前置与 70 点/剩余点预算、生活技能保留预算与前置链、商人规划全部边界。
- `deskrawl-app`：API 设置 `confirm_risk` 门禁、默认全关闭、用假 `ExecSession` 模拟超时/Unknown/异步回调只核验不重发、备份失败不投递、pending 文件损坏停止写入。
