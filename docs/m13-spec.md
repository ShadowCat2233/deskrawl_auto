# M13 深度托管自动化与原生动作扩展规范

本文规定 M13（蓝图 `m11-m14-plan.md` 第 51–62 行）的实现规格，依据只读预研 `m13-spike.md`，并遵守 `executor-spec.md`、`m8c` 系列约定与 D-003、D-007、D-009、D-010、D-015、D-016、D-020、D-021、D-022、D-023、D-024。代码实现以本文与 `crates/deskrawl-exec-proto` 常量为共同权威；若实现时发现本文与游戏实际 metadata 不符，必须先停下来修正本文并核对反汇编证据，不得在游戏里试错调用。

洁净室约束（D-003）：本文与所有仓库源码只使用未混淆的类型名/字段名、枚举常量名、签名与结构职责描述；不出现混淆类型/方法/字段名，不写死游戏对象内存偏移数值（本文列出的 `0`、`40`、`96` 等全部是**本项目自有共享内存块**的协议偏移，不是游戏内存偏移）。游戏侧类名/字段名/token/字段偏移只允许在本地生成器运行时解析后写入数据目录的 `actions.json`（不入库、不打包发布，D-009）。

## 0. 范围、非目标与总安全门

### 0.1 范围

- **原生动作扩展（组件在主线程调用游戏现成非泛型方法）**：地面拾取（分批上限）、马车收取（只收真实载货，跳过背包满保留项）、单步自动开箱（跳过锁定宝箱）、主动回城（含读条与异常取消读条）、进入指定普通/神话关卡、切换难度、自动换装单件执行（组件层硬排除神圣装备并复查全部原生穿戴条件）、神话结算重刷/下一层、死亡原地复活或回城恢复、显式槽位断线重连。
- **协议升级**：`deskrawl-exec-proto` 升级到协议 v3（`DKEXEC02`），强类型白名单命令，绝不暴露任意地址、任意方法句柄或任意参数缓冲区。
- **托管编排（`deskrawl-managed` + `deskrawl-app`）**：按 5 档品质分别配置出售/分解/入库及满仓溢出策略（始终服从 M10b 硬保护）；自动推图、双图轮刷、跨难度推进与失败回退；世界首领/神话裂隙优先刷取（读取配额与开放状态）；“回城整理后停止”；回城切场残留状态稳定确认恢复；可选断线自动重连（默认关闭，显式配置角色模式与槽位序号）。

### 0.2 非目标（首版明确不做）

- 不做掉落拾取的任意自定义按键模拟，不用键鼠输入模拟游戏按钮（D-022）。
- 不改商人面板品质开关、不改游戏原生 `AutoRunMode` 下拉框设置。
- 不直接调用底层 `GameManager (MapData) -> Void` 进图方法绕开回城，也不定位或点击普通结算面板 `CombatMapCompletionUI` 按钮（原因见 `m13-spike.md` 第 7.7 节：避免马车货随重开重置丢失与结算面板残留）。
- 不实现合成、神秘商人、拍卖行（属 M14）。不在首版实现自动卸下装备（换装原语已同时覆盖空槽与有旧装两种情形）。
- 组件不跨回调缓存任何托管对象指针（`ObjectHandle`），只缓存类/方法/字段元数据句柄（`ClassHandle`/`MethodHandle`/`FieldHandle`，进程存续期间有效）与静态字段名。

### 0.3 五级总安全门（宿主每次投递原生动作前必须全部通过）

1. 深度托管总开关 `settings.deep.enabled == true`（默认 `false`），或单步实机验收路由的显式人工触发（单步实机验收仍须 `auto_execute == true` 并逐个确认）。
2. 自动执行总开关 `settings.auto_execute == true`（D-022，默认 `false`）。
3. 本会话界面已确认“没有在拖拽物品” `backend.drag_confirmed() == true`（D-023），且宿主读不到鼠标左键按下（沿用 `Win32Executor` 鼠标检查）。
4. 当前角色模式为 `Online` 时，必须 `settings.deep` 所在配置对应的 `writes.allow_online == true`（D-021/D-022）；`reconnect_mode == "Online"` 的重连同样受此约束。
5. 只读 `save_state` 可读且非保存忙（存档忙在组件内还会再查一次 `save_system_busy`），`Observation` 读取完整；若有未完成的 `pending_native`（已发起未核验完的原生动作），本 tick **绝不再投递新原生动作**（每 tick 最多发起一个原生动作或一个锁定步骤）。

不满足门 2/3/4 时，托管状态机进入对应等待或暂停原因（复用/扩展 `ManualReason` 语义的中文原因文本，不静默跳过写操作）。

---

## 1. 协议 v3 与共享内存布局

### 1.1 基本常量与版本绑定

| 常量 | v3 值 | 说明 |
| --- | --- | --- |
| `SHM_SIZE` | `32768` | 32 KiB（页对齐的 8 页；`MapViewOfFile` 与 `region_len` 校验全部引用 `SHM_SIZE` 常量） |
| `MAGIC` | `*b"DKEXEC02"` | 魔数升级，杜绝旧组件把新块当 v2 读取 |
| `PROTOCOL_VERSION` | `3` | 版本号升级；窗口钩子消息名由 `PROTOCOL_VERSION` 拼出的 `.v3` 同步变化（宿主与组件引用同一常量） |
| `OFF_PAYLOAD` / `PAYLOAD_CAPACITY` / `PAYLOAD_MAX_JSON` | `1024` / `31744` / `31740` | 载荷区从 1024 起到 `SHM_SIZE` 末尾；仅 `Arm` 与 `ArmManaged` 允许非空 |
| `ACTIONS_SCHEMA` | `1`（保持不变） | `actions.json` 新增可选 `managed` 字段；`Arm` 的载荷模型 `ArmPayload` **一字不改**，旧批量 `Arm` 路径完全不受影响 |

`HOOK_MESSAGE_NAME` 若当前是编译期 `concat!` 或 `format!` 拼接，确认两端都使用 `deskrawl_exec_proto::layout::PROTOCOL_VERSION` 同一来源，禁止一端写死 `.v2` 另一端 `.v3`。`deskrawl-executor` 的 DLL 版本号升一个次版本（如 `0.3.0`），宿主安装/启动执行器会话前仍按现有 DLL SHA-256 清单核对组件版本与哈希。

### 1.2 请求区布局表（偏移 0..256）

| 偏移 | 长度 | 常量名 | 含义与约束 |
| --- | --- | --- | --- |
| 0 | 8 | `OFF_MAGIC` | `DKEXEC02` |
| 8 | 4 | `OFF_VERSION` | `3` |
| 12 | 4 | `OFF_HOST_PID` | 宿主进程编号（现有逻辑不变） |
| 16 | 8 | `OFF_REQUEST_SEQ` | 请求序号，宿主写只增不减 |
| 24 | 8 | `OFF_DONE_SEQ` | 已处理序号，组件写 |
| 32 | 4 | `OFF_STATE` | `State`（`Idle/Requested/Executing/Done/Cancelled`，编码不变） |
| 36 | 4 | `OFF_KIND` | `CommandKind`（现有 1–7 不变，新增 8–19） |
| 40 | 4 | `OFF_ARG` | 有符号/非负 32 位整数参数 `arg`（现有 `SalvageAll` 用 0–3 不变；各新命令取值见 1.4 表） |
| 44 | 4 | `OFF_RESERVED_44` | 保留，必须全 0 |
| 48 | 32 | `OFF_ADAPTER_DIGEST` | 适配包标识摘要；`Arm` 与 `ArmManaged` 均必须与载荷 `adapter_id` 的摘要一致 |
| 80 | 8 | `OFF_EXPECTED_SIGNATURE` | 背包摘要（沿用 D-024：`0` 表示组件不核对，非 0 时组件要求与当前 `inventory_digest` 相等） |
| 88 | 8 | `OFF_DEADLINE_MS` | 截止时间（单调毫秒时钟；超时组件拒绝 `Refused(Expired)`） |
| 96 | 4 | `OFF_PARAM_0`（别名 `OFF_MOVE_DIR` 保留） | 通用参数 `p0`（`MoveSlot` 时仍等于方向编码，且必须等于 `arg`） |
| 100 | 4 | `OFF_PARAM_1`（别名 `OFF_MOVE_FROM`） | 通用参数 `p1`（`MoveSlot` 源格） |
| 104 | 4 | `OFF_PARAM_2`（别名 `OFF_MOVE_TO`） | 通用参数 `p2`（`MoveSlot` 目标格） |
| 108 | 4 | `OFF_PARAM_3`（别名 `OFF_MOVE_COUNT`） | 通用参数 `p3`（`MoveSlot` 数量，必须 > 0） |
| 112 | 4 | `OFF_MAP_ID_LEN` | `map_id` 字节长度；不带地图参数的命令必须为 `0` |
| 116 | 64 | `OFF_MAP_ID` | 固定 64 字节 ASCII 缓冲；前 `map_id_len` 字节有效，其后到 180 的字节必须全为 `0` |
| 180 | 76 | `OFF_RESERVED_180` | 保留至偏移 256（`LEN_RESERVED_180 = 76`），所有状态下必须全 0 |

请求区编码/解码铁律（写入 `layout.rs` 编译期断言与 `block.rs` 单元测试）：

- `Request::encode` 先调用 `self.command.validate_params()?`（包含 `map_id` 字符白名单、长度、各参数取值范围与禁止非零字段检查）再写缓冲区；写入时把所有参数区、`map_id` 区与保留区先清零再按命令填充，保证“解码后再编码逐字节一致”。
- `Request::decode_region` 对每条命令严格核对：不允许使用的 `arg/p0/p1/p2/p3` 必须为 0；非 `EnterMap` 命令的 `map_id_len` 必须为 0 且 `OFF_MAP_ID` 64 字节全 0；`OFF_MAP_ID` 尾部填充区必须全 0；`OFF_MAP_ID` 内容满足 `1 <= len <= 64` 且每个字符匹配 `^[A-Za-z0-9_-]$`（`map_id` 首字节只能是 `[A-Za-z0-9_]` 或字母数字连字符下划线集合内任意允许字符，不放宽为中文/斜杠/点/空格/NUL）。任何违例返回 `ProtoError`（可复用 `InvalidArg` 与新增 `InvalidMapId`/`NonZeroReserved` 错误变体）。
- `Block::decode` 的保留区检查改为 `OFF_RESERVED_44`（4 字节）与 `OFF_RESERVED_180`（76 字节），并在非空闲/空闲状态检查逻辑中把 `OFF_MAP_ID_LEN..OFF_RESERVED_180` 一并纳入空闲清零核对（`OFF_ARG..OFF_PAYLOAD` 的空闲非零检查本来就覆盖 `112..180`，只需把 `180..256` 加进保留区恒零断言即可）。

### 1.3 响应区与结果码扩展

响应区偏移布局不变（`256..1024` 各字段偏移保持原样）。响应标志位新增：

- `FLAG_MANAGED_ARMED = 1 << 3`（`0x08`）：M13 托管原生动作槽已启用（`state.managed.is_some()`）。
- `FLAGS_KNOWN` 更新为包含 bit0–bit3。原 `FLAG_ARMED` 继续只表示原批量 `armed` 槽已启用（保持旧语义不变）。
- `Response` 结构体新增字段 `pub managed_armed: bool`（`encode` 写 `FLAG_MANAGED_ARMED` 位，`decode` 读取该位，未知保留位仍拒绝）。

新增拒绝原因码 `RefusedReason`（编码 10–17，追加在 1–9 之后，绝不改动已有数值）：

| 变体 | code | 语义（全部是“未调用游戏方法”或原生开箱/传送未发起返回 false 的安全无副作用拒绝） |
| --- | --- | --- |
| `DifficultyLocked` | 10 | 难度为负、超过当前可用难度上限字段或难度配置不存在（原生难度切换静态前置不满足） |
| `WrongGameStateOrArea` | 11 | 游戏状态（`MainMenu`/`Playing`）或区域（`Town`/`Combat`）不满足该原语要求 |
| `SceneBusy` | 12 | 切图/场景切换忙字节为 1、云请求未决为 true、或已有传送读条中（要求立即发起的场景） |
| `UnclaimedLoot` | 13 | `EnterMap` 前置发现地面掉落列表非空，要求先拾取 |
| `EntryRequirementsFailed` | 14 | 地图不可用、前置/材料/首领配额/层数解锁未通过（由纯只读静态资格检查 `map_entry_ok` / `mythic_tier_unlocked` 判定） |
| `LockedOrProtected` | 15 | 源格锁定、装备品质为神圣（`Divine`）、未揭示黑雾、同名传奇戒指冲突、等级/职业/部位/槽位解锁不满足 |
| `ItemNotFound` | 16 | 源格为空/数组越界、`map_id` 解析不出 `MapData`、或重连目标角色槽位记录为空 |
| `CooldownOrNotReady` | 17 | 开箱原生方法返回 `false`（冷却/空位估算等安全拒绝）、非死亡状态调用死亡恢复、非主菜单/会话未就绪/连接未就绪调用重连 |

新增失败原因码 `FailureReason`（编码 3–4，追加在 1–2 之后）：

| 变体 | code | 语义（已开始调用或执行链中途，结果不是干净的前置拒绝） |
| --- | --- | --- |
| `NativeRejected` | 3 | 原生方法已调用但同回调内核验未生效（例如 `SetDifficulty` 调用后回读难度字段未变、`EnterMap` 神话层数写入后回读层数不符、`EquipItem` 字典写入后目标槽校验异常） |
| `PartialEquip` | 4 | `EquipItem` 已改写装备字典但后续清格或旧装放回背包未完成/返回 `false`；组件立即停止后续动作，宿主必须只读核对装备与背包，绝不自动重发 |

组件通用规则：
- 所有 `Outcome::Ok` 的 `reason_code` 必须为 0，`returned_a`/`returned_b` 含义在 4 节逐命令固定；`Outcome::NoOp` 时 `returned_b` 可携带区分“本就处于目标态/无候选”的子码（表中逐一列明）。
- 任意一次 `invoke` 返回 `InvokeResult::ManagedException(text)`：立即终止当前原语剩余步骤（**严禁继续执行后续步骤**，例如换装第 3 步后异常绝不清格），`response.exception = Some(text)`，返回 `Outcome::Failed(FailureReason::ManagedException)`，并填写已完成的 `returned_b` 阶段码供宿主诊断。`invoke` 抛异常后不做 `catch_unwind` 外的补偿调用；外层现有 panic 捕获仍保留为 `FailureReason::Internal`。

### 1.4 `CommandKind` 与强类型参数表

`CommandKind` 在现有 1–7 基础上追加（编码不可复用、不可跳号）：

| `CommandKind` | code | `Command` 变体与 Rust 字段 | `arg`（偏移 40） | `p0`（96） | `p1`（100） | `p2`/`p3`（104/108） | `map_id`（116，len 112） |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `ArmManaged` | 8 | `ArmManaged(ManagedArmPayload)` | 0 | 0 | 0 | 0, 0 | 空 |
| `PickupGround` | 9 | `PickupGround { max_pickups: u32 }` | 0 | `max_pickups` ∈ `1..=64` | 0 | 0, 0 | 空 |
| `CarriageCollect` | 10 | `CarriageCollect { max_collect: u32 }` | 0 | `max_collect` ∈ `1..=64` | 0 | 0, 0 | 空 |
| `OpenNextChest` | 11 | `OpenNextChest { min_slot_plus_one: u32 }` | 0 | `min_slot_plus_one` ∈ `0..=4096`（`0` 表示从头扫） | 0 | 0, 0 | 空 |
| `ReturnTown` | 12 | `ReturnTown { mode: u32 }`（`0` 正常回城，`1` 取消残留读条） | 0 | `mode` ∈ `{0, 1}` | 0 | 0, 0 | 空 |
| `EnterMap` | 13 | `EnterMap { map_id: String, mythic_tier: u32, require_town: bool }` | `mythic_tier`（`0` 非神话层；神话层要求 `1..=100`） | `u32::from(require_town)`（仅 `0`/`1`） | 0 | 0, 0 | 必填，`1..=64` 白名单 ASCII |
| `SetDifficulty` | 14 | `SetDifficulty { difficulty: u32 }` | `difficulty`（`<= 1024` 协议粗筛，组件再按上限核） | 0 | 0 | 0, 0 | 空 |
| `EquipItem` | 15 | `EquipItem { equip_slot_id: u32, src_index: u32 }` | `equip_slot_id`（`<= 64` 粗筛） | `src_index`（`<= 65535` 粗筛） | 0 | 0, 0 | 空 |
| `MythicAdvance` | 16 | `MythicAdvance { next_tier: bool }` | 0 | `u32::from(next_tier)`（仅 `0`/`1`） | 0 | 0, 0 | 空 |
| `RecoverDeath` | 17 | `RecoverDeath { retreat: bool }`（`false` 原地复活，`true` 回城恢复） | `u32::from(retreat)`（仅 `0`/`1`） | 0 | 0 | 0, 0 | 空 |
| `ReconnectSlot` | 18 | `ReconnectSlot { mode: u32, slot_index: u32 }` | `mode`（`CharacterMode` 枚举整数值） | `slot_index`（`< 16` 协议上限） | 0 | 0, 0 | 空 |
| `SetAutoRun` | 19 | `SetAutoRun { mode: u32 }` | 0 | `mode`（`0..=2`） | 0 | 0, 0 | 空 |

补充规则：

- 上述 `Command` 各变体上**不带地址、RVA、token、方法名或任意字节**；`map_id` 是唯一字符串参数，且被严格限制在地图资产名允许的 ASCII 字符集内。
- 载荷区检查：`Arm` 只接受 `ArmPayload` JSON 且要求 `map_id` 与所有参数为 0；`ArmManaged` 只接受 `ManagedArmPayload` JSON 且要求同样标量参数全 0；其余所有命令（含原有 1–7 中除 `MoveSlot` 外的命令）载荷区（`OFF_PAYLOAD` 起）必须全 0（`block.rs` 原有 `NonZeroPayload` 检查把 `Arm` 白名单扩展为 `[Arm, ArmManaged]`）。
- `expected_signature`：所有 M13 原生命令沿用 `handler.rs` 现有 D-024 约定——`0` 表示由宿主投递前后只读核对、组件不核对；非 `0` 时组件必须读取 `inventory_digest()` 且严格等于它，否则 `Refused(SignatureMismatch)`。`OpenNextChest` 与 `EquipItem` 在自动托管链路中宿主必须传非 0 的提交前摘要（单步验收脚本可传 0 并人工核对）。
- `adapter_digest`：所有 M13 命令（除 `ArmManaged` 按载荷核对）要求与 `state.managed.adapter_digest` 一致，不一致返回 `Refused(RefusedReason::ArmCheckFailed)`（或沿用 `Arm` 现有摘要核对方式，实现时统一为：未启用 `managed` 槽返回 `Refused(NotArmed)`，摘要不同返回 `Refused(ArmCheckFailed)`）。`response.managed_armed` 在响应时如实反映 `state.managed.is_some()`。

---

## 2. `actions.json` 扩展与 `ManagedArmPayload`

### 2.1 `actions.json` 结构

`ActionsFile` 新增可选字段（保持 `schema: 1` 与 `deny_unknown_fields`）：

```rust
#[serde(default, skip_serializing_if = "Option::is_none")]
pub managed: Option<ManagedActions>,
```

`ArmPayload` **不增加 `managed` 字段**；新增独立的 `ManagedArmPayload` 结构与 `Command::ArmManaged` 对应：

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedActions {
    pub methods: Vec<ExecutorEntry>,        // 恰好 33 个 ManagedKey 各一次，args 全空
    pub singletons: Vec<ManagedSingleton>,  // 恰好 9 个 SingletonKey 各一次
    pub fields: Vec<ManagedFieldRead>,      // 恰好 29 个 FieldKey 各一次（27 实例 + 2 静态）
    pub constants: ManagedConstants,        // 13 个枚举常量整数值（非负）
    pub reads: Reads,                       // 含必填 save_busy（与顶层 Reads 同模型）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedSingleton {
    pub key: String,                        // SingletonKey 文本（snake_case）
    pub class: ClassRef,
    pub static_field: String,               // 自类型静态单例字段名（运行时解析出，不硬编码）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedFieldRead {
    pub key: String,                        // FieldKey 文本（snake_case）
    pub class: ClassRef,
    pub field_offset: u32,                  // 实例对象内偏移，或静态字段偏移；0 < offset < 65536
    pub value_type: String,                 // 与 il2cpp_type_get_name 一致的字段类型全名（生成器由模型格式化）
    pub is_static: bool,                    // 仅难度两个字段为 true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedConstants {
    pub game_state_main_menu: i32,
    pub game_state_playing: i32,
    pub game_area_town: i32,
    pub game_area_combat: i32,
    pub item_type_consumable: i32,
    pub item_type_equipment: i32,
    pub item_effect_open_chest: i32,
    pub item_rarity_divine: i32,
    pub equip_slot_type_none: i32,
    pub character_mode_local: i32,
    pub character_mode_online: i32,
    pub player_state_dead: i32,
    pub combat_map_type_mythic: i32,
}
```

`ManagedArmPayload` 顶层固定 4 个字段（`deny_unknown_fields`）：`adapter_id: String`、`assembly_size: u64`、`assembly_mtime_unix: i64`、`managed: ManagedActions`（序列化键名分别为 `adapter_id`、`assembly_size`、`assembly_mtime_unix`、`managed`）。`ManagedArmPayload::from_actions(adapter_id, assembly_size, assembly_mtime_unix, actions)` 从已校验的 `ActionsFile.managed` 克隆构造；`actions.managed` 为 `None` 时返回 `ProtoError`（不能构造托管启用载荷）。

容量预算：估算 31 个方法条目（19 非静态 + 12 静态）约 11 KiB，`singletons` 约 1 KiB，`fields` 约 4.5 KiB，`constants` 约 0.4 KiB，紧凑 JSON 总计约 **17 KiB**，低于 `PAYLOAD_MAX_JSON = 31740`（约 31 KiB），留有约 45% 余量。单元测试必须用真实模型生成的 `ManagedArmPayload`（字段名/类型名取最坏长度样本）断言 `encode()` 成功且字节数 `< PAYLOAD_MAX_JSON - 4096`（至少 4 KiB 余量）。

### 2.2 离线 `validate_managed` 校验规则（`deskrawl-exec-proto/src/actions.rs` 新增子模块/函数）

1. `methods`：长度必须等于 `ManagedKey::ALL.len()`（31）；每个 `key` 必须属于 `ManagedKey::parse` 且互不相同；每个 key 精确满足下表 `签名规则` 与 `接收模式`；所有条目 `args` 必须为空数组；`rva != 0`、`code_sha256_16` 为 32 位小写十六进制、`method.token != 0`、`class` 与 `method` 字符串长度 ≤ 256 且无 NUL（复用现有 `check_class`/`check_str` 辅助函数）。`reads` 调用 `reads.validate()` 完整校验 `save_busy`。
2. 参数类型字符串约定：`m.params` 使用与现有 `ExecutorEntry` 相同的 IL2CPP 类型全名格式（未混淆全局类型如 `MapData`、`ItemData`、`System.String`、`WorldDifficulty` 等直接比较精确字符串；标记 `<enum CharacterMode>` 的列表示“该位置字符串由生成器填入枚举类型全名，离线校验它等于 `"CharacterMode"`”——下表凡是明确写了类型字符串的全部离线精确比对，只有 `open_chest` 的第 3 个参数允许任意非空引用类型全名，由组件运行时核对引用类型属性）。
3. `singletons`：恰好 8 项，`key` 覆盖全部 `SingletonKey`，无重复；`class` 三项字符串合法（`namespace` 可空，其余非空）；`static_field` 非空且 ≤ 256 字节无 NUL。
4. `fields`：恰好 29 项，`key` 覆盖全部 `FieldKey`，无重复；实例字段要求 `field_offset != 0`（偏移 0 为对象头），静态字段允许 `field_offset == 0`（静态块首字段相对偏移为 0，`selected_difficulty` 实测即位于静态块相对偏移 0 处），所有字段要求 `field_offset < MAX_FIELD_OFFSET`（复用 `65_536`）；组件核对字段句柄时不依赖偏移非 0，而是按 `il2cpp_field_get_offset` 值在类字段表内唯一匹配字段句柄，读取静态字段一律走 `il2cpp_field_static_get_value`；`value_type` 非空 ≤ 256 字节无 NUL；`is_static == true` **只允许**出现在 `selected_difficulty`、`max_difficulty` 两个键上（恰好这 2 项为 true），其余 27 个实例字段 `is_static` 必须为 `false`。
5. `constants`：13 个整数全部 `>= 0` 且 `< 1_000_000`；交叉不等断言：`game_state_main_menu != game_state_playing`、`game_area_town != game_area_combat`、`item_type_consumable != item_type_equipment`、`character_mode_local != character_mode_online`、`item_effect_open_chest > 0`。

### 2.3 `ManagedKey`（33 个方法条目，全量精确表）

下表中“单例”列指 `Singleton` 接收模式（`is_static=false`，`receiver = Some(ReceiverRef)`，且 `receiver.class` 必须与 `entry.class` 相同或按继承兼容——**统一要求 `receiver.class` 与 `entry.class` 完全相等**，因为 `ReceiverRef` 的单例静态字段声明在类本身上）；“静态”指 `Static`（`is_static=true`，`receiver=None`）；“动态”指 `Dynamic`（`is_static=false`，`receiver=None`，调用时由组件在同一回调内给出接收者对象句柄）。

| # | key（snake_case） | 声明类（`class.name`） | 接收模式 | `method.params` 精确值 | `method.returns` |
| --- | --- | --- | --- | --- | --- |
| 1 | `pickup_drop` | `LootDrop` | 动态 | `[]` | `"System.Void"` |
| 2 | `carriage_prune` | `HorseCarriage` | 动态 | `[]` | `"System.Void"` |
| 3 | `open_chest` | `ConsumableItemSystem` | 单例 | `["System.Int32", "System.Boolean", <引用类型全名>]`（len=3，前两项精确相等，第 3 项长度 1..=256 非空） | `"System.Boolean"` |
| 4 | `return_town` | `TownPortalSystem` | 单例 | `[]` | `"System.Boolean"` |
| 5 | `cancel_portal` | `TownPortalSystem` | 单例 | `[]` | `"System.Void"` |
| 6 | `travel_to_map` | `TownPortalSystem` | 单例 | `["MapData"]` | `"System.Boolean"` |
| 7 | `map_entry_ok` | `TownPortalSystem` | 静态 | `["MapData"]` | `"System.Boolean"` |
| 8 | `enter_mythic_map` | `GameManager` | 单例 | `["MapData", "System.Int32"]` | `"System.Void"` |
| 9 | `mythic_tier_unlocked` | `SaveSystem` | 静态 | `["MapData", "System.Int32"]` | `"System.Boolean"` |
| 10 | `set_difficulty` | 难度持有静态类（生成器解析出的类名） | 静态 | `["WorldDifficulty"]` | `"System.Void"` |
| 11 | `load_map_data` | `SaveSystem` | 单例 | `["System.String"]` | `"MapData"` |
| 12 | `item_by_uid` | 实例注册表静态类（生成器解析出的类名） | 静态 | `["System.String"]` | `"GeneratedItemData"` |
| 13 | `equip_write` | `EquipmentManager` | 单例 | `["ItemData", "EquipSlotId", "System.String"]` | `"ItemData"` |
| 14 | `equip_slot_uid` | `EquipmentManager` | 单例 | `["EquipSlotId"]` | `"System.String"` |
| 15 | `equip_slot_item` | `EquipmentManager` | 单例 | `["EquipSlotId"]` | `"ItemData"` |
| 16 | `equip_slot_to_type` | `EquipmentManager` | 静态 | `["EquipSlotId"]` | `"EquipSlotType"` |
| 17 | `equip_fit` | `EquipmentManager` | 静态 | `["ItemData", "EquipSlotId"]` | `"System.Boolean"` |
| 18 | `equip_slot_unlocked` | `EquipmentManager` | 静态 | `["EquipSlotId"]` | `"System.Boolean"` |
| 19 | `equip_level_ok` | `EquipmentManager` | 静态 | `["ItemData", "System.String"]` | `"System.Boolean"` |
| 20 | `equip_class_ok` | `EquipmentManager` | 静态 | `["ItemData"]` | `"System.Boolean"` |
| 21 | `equip_black_mist_hidden` | `EquipmentManager` | 静态 | `["System.String"]` | `"System.Boolean"` |
| 22 | `equip_ring_conflict` | `EquipmentManager` | 单例 | `["ItemData", "System.String", "EquipSlotId"]` | `"System.Boolean"` |
| 23 | `inventory_clear` | `Inventory` | 单例 | `["System.Int32"]` | `"System.Void"` |
| 24 | `inventory_add` | `Inventory` | 单例 | `["ItemData", "System.Int32", "System.String"]` | `"System.Boolean"` |
| 25 | `revive_restart` | `GameManager` | 单例 | `[]` | `"System.Void"` |
| 26 | `death_return_town` | `GameManager` | 单例 | `[]` | `"System.Void"` |
| 27 | `mythic_result_action` | `MythicCompletionUI` | 单例 | `["System.Boolean"]` | `"System.Void"` |
| 28 | `save_slot_record` | `SaveSystem` | 单例 | `["CharacterMode", "System.Int32"]` | `"SaveSlotRecord"` |
| 29 | `reconnect_load_slot` | `GameManager` | 单例 | `["System.Boolean", "CharacterMode", "System.Int32"]` | `"System.Void"` |
| 30 | `cloud_requests_pending` | `GameManager` | 静态 | `[]` | `"System.Boolean"` |
| 31 | `cloud_session_ready` | `MainMenuUI` | 静态 | `[]` | `"System.Boolean"` |
| 32 | `get_auto_run` | `SettingsManager` | 单例 | `[]` | `"AutoRunMode"` |
| 33 | `set_auto_run` | `SettingsManager` | 单例 | `["AutoRunMode"]` | `"System.Void"` |

注意第 25/26 项（同签名不同 token 与代码摘要）与第 17 项同参数列表的区分完全靠 `token` + `rva` + `code_sha256_16` + 生成器结构唯一识别，组件 `ArmManaged` 时按各自 `method.token` 精确查找并核对签名/代码摘要/RVA，不做名称匹配。

### 2.4 `SingletonKey`（9 个单例）

| key | `class.name` | 定位规则 |
| --- | --- | --- |
| `game_manager` | `GameManager` | 类上唯一的自类型静态字段（`is_static && type == class`） |
| `town_portal` | `TownPortalSystem` | 同上 |
| `save_system` | `SaveSystem` | 同上 |
| `consumable_system` | `ConsumableItemSystem` | 同上 |
| `inventory` | `Inventory` | 同上 |
| `equipment_manager` | `EquipmentManager` | 同上 |
| `mythic_completion_ui` | `MythicCompletionUI` | 同上 |
| `area_manager` | `GameAreaManager` | 同上 |
| `settings_manager` | `SettingsManager` | 同上 |

### 2.5 `FieldKey`（29 个字段偏移与类型校验，共 27 实例 + 2 静态）

`value_type` 列写精确字符串的必须离线+运行时双重相等；写 `<模型类型名>` 的由生成器按统一格式化函数填实际类型全名，组件 `ArmManaged` 通过 `field_type_name(field)` 逐字比对相等，确保偏移没有指到别的字段上：

| key | `class.name` | `is_static` | `value_type` 规则 | 结构定位来源（详见第 5 节） |
| --- | --- | --- | --- | --- |
| `gm_game_state` | `GameManager` | false | `"GameState"` | 唯一的 `GameState` 实例字段 |
| `gm_active_map` | `GameManager` | false | `"MapData"` | 未混淆 `ActiveMap` 字段 |
| `gm_ground_drops` | `GameManager` | false | 模型格式化的 `List<LootDrop>` 全名（`System.Collections.Generic.List<LootDrop>`） | `GameManager` 上唯一的 `List<LootDrop>` 实例字段 |
| `gm_horse_carriage` | `GameManager` | false | `"HorseCarriage"` | 未混淆 `HorseCarriage` 字段 |
| `gm_wave_manager` | `GameManager` | false | `"WaveManager"` | `GameManager` 上唯一的 `WaveManager` 类型实例字段（公开未混淆 getter/字段交叉核对） |
| `gm_player_controller` | `GameManager` | false | `"PlayerCombatController"` | 未混淆 `PlayerCombatController` 字段（与 `game_state.rs` 玩家引用一致） |
| `gm_scene_busy` | `GameManager` | false | `"System.Boolean"` | 从“切图忙静态 `() -> Boolean` 方法”字节比较指令提取的偏移对应的字段 |
| `gm_enter_game_busy` | `GameManager` | false | `"System.Boolean"` | 从“进游戏三参方法”开头的忙布尔检查指令提取的偏移对应的字段 |
| `area_game_area` | `GameAreaManager` | false | `"GameArea"` | `GameAreaManager` 上唯一的 `GameArea` 实例字段（backing 字段） |
| `pc_state` | `PlayerCombatController` | false | `<枚举模型全名>` | 常量含 `Running`/`Attacking`/`Dead` 的枚举实例字段 |
| `carriage_capacity` | `HorseCarriage` | false | `"System.Int32"` | 未混淆 `Capacity` 字段 |
| `carriage_cargo_list` | `HorseCarriage` | false | `List<LootDrop>` 全名 | 被 `HorseCarriage` 无参 `() -> IReadOnlyList<LootDrop>` 方法直接返回的 `List<LootDrop>` 字段（**不是**临时候选缓冲） |
| `loot_drop_picked` | `LootDrop` | false | `"System.Boolean"` | 单件拾取方法开头检查、并在物品完全拾取分支写入 1 的 `LootDrop` 布尔字段 |
| `inventory_slots` | `Inventory` | false | 模型格式化的 `InventorySlot[]` 全名（`InventorySlot[]`） | `Inventory` 上唯一的 `InventorySlot[]` 实例字段 |
| `inv_slot_item` | `InventorySlot` | false | `"ItemData"` | 未混淆 `Item` 字段 |
| `inv_slot_count` | `InventorySlot` | false | `"System.Int32"` | 未混淆 `Count` 字段 |
| `inv_slot_uid` | `InventorySlot` | false | `"System.String"` | 未混淆 `ItemUid` 字段 |
| `inv_slot_locked` | `InventorySlot` | false | `"System.Boolean"` | 未混淆 `Locked` 字段 |
| `item_type` | `ItemData` | false | `"ItemType"` | 未混淆 `Type` 字段 |
| `item_rarity` | `ItemData` | false | `"ItemRarity"` | 未混淆 `Rarity` 字段 |
| `item_effect` | `ItemData` | false | `"ItemEffect"` | 未混淆 `Effect` 字段 |
| `map_type` | `MapData` | false | `"CombatMapType"`（字段名为 `MapType`，字段声明类型运行时为 `CombatMapType`，与 `il2cpp_field_get_type`/`il2cpp_type_get_name` 结果一致） | 未混淆 `MapType` 字段 |
| `gen_locked` | `GeneratedItemData` | false | `"System.Boolean"` | 未混淆 `Locked` 字段 |
| `portal_casting` | `TownPortalSystem` | false | `"System.Boolean"` | `TownPortalSystem` 无参 `() -> Boolean` 读条 getter 直接返回的布尔字段 |
| `wm_mythic_target_tier` | `WaveManager` | false | `"System.Int32"` | `enter_mythic_map`（`GameManager` `(MapData, Int32) -> Void`）方法体向 `WaveManager` 写入 `Int32` 的字段偏移 |
| `save_character_mode` | `SaveSystem` | false | `"CharacterMode"` | `SaveSystem` 上唯一的 `CharacterMode` 类型实例字段 |
| `selected_difficulty` | 难度持有静态类 | true | `"WorldDifficulty"` | 第 0 个静态字段（`WorldDifficulty` 类型，当前选中难度；静态字段在 `static_fields` 布局中的相对偏移用运行时 `il2cpp_field_get_offset` 返回值校验一致） |
| `max_difficulty` | 难度持有静态类 | true | `"WorldDifficulty"` | 第 1 个静态字段（上限 `WorldDifficulty`；运行时按字段句柄核对为静态、类型为 `WorldDifficulty` 且与 `selected_difficulty` 不是同一个字段） |
| `mythic_panel_guard` | `MythicCompletionUI` | false | `"System.Boolean"` | `mythic_result_action` 方法开头守卫 `cmp byte ptr [reg + disp], 0` 提取的布尔字段 |

注：静态字段的 `il2cpp_field_get_offset` 返回值是相对静态存储区的偏移，`il2cpp_class_get_fields` 迭代时同样返回该值；组件核对静态字段时确认该字段句柄在类自身字段表迭代中出现且 `is_static` 与 `field_type_name` 一致，读取一律用 `il2cpp_field_static_get_value` 经 `FieldHandle` 完成，不手工相加 `static_fields` 地址（避免运行时静态区重定位差异）。上面表共 29 行：实例字段 27 项，静态字段恰好 2 项（`selected_difficulty`、`max_difficulty`）。`cloud_pending` 在组件内通过调用纯只读静态方法 `cloud_requests_pending` 判定（不进 `fields`）；连接/会话就绪通过 `cloud_session_ready` 方法条目判定（不进 `fields`），不读任何静态缓存状态字段。

### 2.6 `ManagedConstants`（13 个字段）

`ManagedConstants` 精确包含上述 13 个 `i32` 字段：`game_state_main_menu`、`game_state_playing`、`game_area_town`、`game_area_combat`、`item_type_consumable`、`item_type_equipment`、`item_effect_open_chest`、`item_rarity_divine`、`equip_slot_type_none`、`character_mode_local`、`character_mode_online`、`player_state_dead`、`combat_map_type_mythic`（对应 `CombatMapType.Mythic` 枚举常量值）。

所有常量值在生成器里通过 metadata `enum_constants`（或字段常量表）按**枚举类型全名 + 常量名**解析得出，绝不写死整数字面量。`player_state_dead` 来自 `pc_state` 字段声明枚举类型的 `Dead` 常量；`equip_slot_type_none` 来自 `EquipSlotType.None`。

---

## 3. 组件运行时与状态扩展（`deskrawl-executor`）

### 3.1 `Il2cppRuntime` 扩展（`runtime.rs`）

新增参数与返回值形状（保持已有变体不变）：

```rust
pub enum Arg {
    Int32(i32),
    Bool(bool),             // 1 字节值槽
    Ref(ObjectHandle),      // 引用类型参数：值槽内存放对象指针（null 用 ObjectHandle(0)）
}

pub enum ReturnKind {
    Void,
    Int32,
    Int32Pair,
    Bool,
    Object,                 // 引用类型返回：不 unbox，直接返回对象指针句柄（null → ObjectHandle(0)）
}

pub enum Value {
    Void,
    Int32(i32),
    Int32Pair(i32, i32),
    Bool(bool),
    Object(ObjectHandle),
}
```

新增 trait 方法（纯元数据与读取封装，生产实现在 `sys.rs`，测试假实现完整模拟；除 `param_is_reference` 提供保守默认 `false` 外其余为新必需方法——同步更新测试 `FakeRuntime` 与所有 mock 实现）：

```rust
/// 在类（仅自身声明字段表）中查找运行时偏移等于 offset 的字段句柄。
fn find_field_at_offset(&mut self, class: ClassHandle, offset: u32) -> Option<FieldHandle>;
/// 字段类型全名（il2cpp_type_get_name）。
fn field_type_name(&mut self, field: FieldHandle) -> Option<String>;
/// 方法第 index 个参数是否为引用类型（非值类型）。
fn param_is_reference(&mut self, method: MethodHandle, index: u32) -> bool;
/// 对象是否有效存活：非空句柄；若为 UnityEngine.Object 子类还要求 m_CachedPtr != 0。
fn object_alive(&mut self, object: ObjectHandle) -> bool;
/// 读取实例布尔字段（object 必须非空存活，field 非静态）。
fn read_bool(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<bool>;
/// 读取实例 Int32/枚举字段（4 字节）。
fn read_i32(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<i32>;
/// 读取实例引用字段；返回 Ok/Value 句柄 0 表示 null 引用，None 表示读取失败。
fn read_ref(&mut self, object: ObjectHandle, field: FieldHandle) -> Option<ObjectHandle>;
/// 读取静态字段（field 必须静态）：布尔、Int32、引用。
fn read_static_bool(&mut self, field: FieldHandle) -> Option<bool>;
fn read_static_i32(&mut self, field: FieldHandle) -> Option<i32>;
/// 引用类型数组长度（il2cpp_array_length）；非数组或读取失败返回 None。
fn array_len(&mut self, array: ObjectHandle) -> Option<u32>;
/// 读取引用类型数组第 index 个元素（index 必须 < array_len；返回句柄 0 表示该元素为 null）。
fn array_ref_at(&mut self, array: ObjectHandle, index: u32) -> Option<ObjectHandle>;
/// 读取 List<T> 的底层数组与元素数（_size）；严格核对 0 <= size <= array_len 且 array_len <= 65536。
fn list_snapshot(&mut self, list: ObjectHandle) -> Option<(ObjectHandle, u32)>;
/// 构造托管 System.String（仅允许 ASCII 可打印字符 0x21..=0x7E 且长度 1..=64）。
fn string_new_ascii(&mut self, text: &str) -> Option<ObjectHandle>;
```

`sys.rs` 实现要点：

- 导出表 `Exports` 增加 `il2cpp_string_new: fn(*const c_char) -> Ptr` 与 `il2cpp_array_length: fn(Ptr) -> u32`（两者均已核实存在于本机 `GameAssembly.dll` 导出表），同时补充 `il2cpp_field_get_flags` 已有可用来核对静态位 `0x10`。`il2cpp_class_from_type` 与 `il2cpp_class_is_valuetype` 已在 `Exports` 中，直接复用。
- 字段句柄读取：`read_bool` 使用 `u8` 零初始化缓冲 + `il2cpp_field_get_value(obj, field, &mut buf)`；`read_i32` 使用 4 字节缓冲；`read_ref` 使用 `usize` 缓冲（`usize::from_ne_bytes` 转句柄，指针宽度为 8）。静态对应使用 `il2cpp_field_static_get_value(field, buf)`。调用前核对 `field` 非空、实例字段要求 `object` 非空且 `object_alive`。
- 字段查找 `find_field_at_offset`：用已有 `il2cpp_class_get_fields` 迭代（安全上限 `512` 个字段，防损坏类死循环），逐个比对 `il2cpp_field_get_offset(f) == offset as usize`；同名/同偏移冲突时还要求字段静态属性与预期一致（在 `field_type_name` 校验中一并核对）。所有包装函数加越界保护。
- 数组元素读取：`array_ref_at` 先用 `il2cpp_array_length` 检查 `index < len`；元素基址计算使用 `il2cpp_offset_of_array_length_in_array_object_header` 或固定 `array header` 之后偏移——**定案用安全精确方式**：`il2cpp_array_length` 返回的是运行时真实长度，元素区起始地址 = `array_obj_ptr + array_data_offset`，其中 `array_data_offset` 通过读取 `il2cpp_offset_of_array_length_in_array_object_header`（导出表中已确认存在，函数返回 `usize` 或 `u32`——实现时用 PE 反汇编核对返回值宽度，通常 `u32`）得到长度字段偏移后，元素区紧跟长度字段（8 字节对齐后，即 `len_offset + 8`，并用 `il2cpp_array_element_size` 核对返回元素步长为 `size_of::<usize>()`，不为 8 字节则返回 `None` 拒绝读取）。在 `sys.rs` 内集中封装这段 `unsafe` 指针读取并写清 SAFETY 注释与假运行时对照测试。禁止在 `managed.rs` 里手写裸指针偏移。
- `list_snapshot`：取 `object_get_class(list)`，用 `il2cpp_class_get_fields` 收集实例字段中类型名以 `[]` 结尾的数组字段（`List<T>` 底层数组字段）与 `System.Int32` 类型字段；用 `il2cpp_field_get_value` 读出数组引用，再用 `list_snapshot` 内候选 `Int32` 字段读取候选 `size`，选满足 `0 <= size <= array_len <= 65536` 的那一组（`_size` 小于 `_version` 偏移且更新后仍满足不等式；若多个候选同时满足，选偏移最小的字段，并在同回调内把 `array_ref_at` 抽样首尾元素核对索引不越界）。`List<LootDrop>` 元素非空的引用直接返回。
- `string_new_ascii`：先校验输入字节全部为 ASCII 图形字符或下划线连字符（`matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-')`）且长度 `1..=64`，写入 65 字节栈缓冲并以 `0` 结尾，调用 `il2cpp_string_new(buf.as_ptr())`，非空返回值包装为 `ObjectHandle`。
- `invoke` 修改：参数槽用枚举 `enum ParamSlot { I32(i32), Bool(u8), Ref(usize) }` 先完整收集到定容 `Vec<ParamSlot>`（`with_capacity(args.len())` 并一次性填满，不再 push  realloc），再遍历 `slots.iter_mut()` 生成 `params: Vec<*mut c_void>`：`I32(v) => &mut *v as *mut i32 as *mut c_void`、`Bool(v) => &mut *v as *mut u8 as *mut c_void`、`Ref(v) => &mut *v as *mut usize as *mut c_void`（**引用类型参数槽同样指向存放对象指针的变量**，这样 `params[i]` 解一次引用就是托管对象指针，完全符合 IL2CPP `void**` 约定）。在 `invoke` 入口增加 `if args.len() != method.param_count as usize { return ManagedException("参数个数不匹配") }`。`ReturnKind::Object` 分支不调用 `unbox`，直接把 `result as usize` 包装为 `Value::Object(ObjectHandle(...))`（`result` 为 null 时给 `ObjectHandle(0)`，不再统一落入 `Value::Void`——注意调整现有 `if result.is_null() => Value::Void` 分支使其只对非 `Object` 的 `ReturnKind` 生效，避免 `ObjectHandle` 返回值调用方误把 `Value::Void` 当 null）。

### 3.2 `ExecutorState` 与 `ArmManaged` 状态隔离

- `ExecutorState` 新增 `pub(crate) managed: Option<ManagedArmedSet>`，`clear()`（`Unload`）同时清空 `armed` 与 `managed`。
- `ManagedArmedSet` 内容：
  - `adapter_digest: [u8; 32]`、`assembly: (u64, i64)`（与 `Arm` 一样的程序集大小/mtime 核对）；
  - 原始 `ManagedActions`（供 `Probe` 重新核对）；
  - `resolved_methods: Vec<ResolvedManagedMethod>`（按 `ManagedKey` 索引的数组/查找表，含 `MethodInfo` 与可选 `ResolvedReceiver`）；
  - `singletons: Vec<ResolvedManagedSingleton>`（8 个：类 `ClassHandle`、静态字段名 `String`、字段句柄缓存或静态读取规则——组件每次用 `static_field_object` 读单例并核对 `self_typed && object.alive`）；
  - `fields: Vec<ResolvedManagedField>`（按 `FieldKey` 索引的 29 个字段：`ClassHandle` + `FieldHandle` + `is_static`；`ArmManaged` 时已逐个用 `find_field_at_offset` 找到并核对 `field_type_name == value_type`）；
  - `constants: ManagedConstants`。
- `ArmManaged` 处理流程（`arm.rs` 新增 `arm_managed(rt, state, payload) -> Result<Outcome, ...>` 或返回 `Outcome` 供 `handler` 写异常文本）：
  1. 校验 `state.managed` 替换语义：允许重复 `ArmManaged`（例如断线恢复或重新启用后刷新托管槽）；重新完整核对成功后再原子替换 `state.managed`，核对失败时**保持原有 `state.managed` 不变**并返回 `Refused(ArmCheckFailed)` + `exception` 说明哪一项核对失败（写不含地址/偏移的中文原因 + key 名）。
  2. 逐项核对程序集大小/mtime、`methods`（复用 `arm.rs` 现有按 token 查找、静态性、参数类型数组、返回类型、代码地址 `base + rva`、`code_sha256_16` 读取比对、接收对象自类型静态字段存在的逻辑；对 `open_chest` 额外用 `param_is_reference(method, 2)` 核对第 3 参为引用类型；对 `Singleton` 模式额外核对 `param_is_i32_or_enum` 或引用参数属性与表一致，确保不会把值类型参数误传引用指针）。
  3. 核对 `singletons`：类存在，`static_field` 存在且 `self_typed`（`static_field_object` 返回 `self_typed == true`——即使当前游戏未进入主菜单导致单例对象为 null，只要静态字段本身是自类型单例字段，类/字段核对仍通过，实际调用时 `static_field_object` 返回 `object == None` 再按 `ReceiverMissing` 拒绝，保证主菜单下也能 `ArmManaged`）。
     - 注意：`static_field_object` 若当前实现对单例为 null 返回 `None`，`ArmManaged` 时不能用 `static_field_object` 判空拒绝（主菜单时 `HorseCarriage` 相关单例可能未初始化）——改为在 `sys.rs` 提供或扩展 `field_static_info(class, static_field) -> Option<(bool /*self_typed*/, bool /*is_static*/)` 纯元数据核对，运行调用时再取对象值。
  4. 核对 `fields`：每个字段 `find_field_at_offset` 非空、`field_type_name` 逐字等于 `value_type`，且实例/静态属性与 `is_static` 一致。
  5. 核对 `constants`：用 `enum_constants` 逻辑在组件内不必重查（生成器已给值），但组件在 `ArmManaged` 可用类枚举字段的 metadata 常量值抽查——简化定案：组件不重复查 metadata 常量表（因为字段值全部来自生成器对同一 `GameAssembly.dll`/metadata 的解析，且 `code_sha256_16` 与程序集指纹已绑定同一构建），只执行 2.2 的范围与交叉不等校验。
- `Probe`：现有 `Probe` 检查原 `armed` 集合并返回结果；扩展为：若 `state.managed.is_some()`，同时对 `managed` 的方法 token/签名/代码摘要与字段类型做一次快速复核（全部通过则 `managed_armed` 标志为 true；失败则返回 `ArmCheckFailed` 并清空/保留失败集合并报中文说明）。保留原 `Probe` 在仅 `Arm` 场景的行为不变。
- 通用请求前置（`handler.rs`）：在 `handle_request` 的主分发中为所有新命令（kind 8 之外，kind 9–18）统一执行：
  - `threads.ok`（线程核对），失败 `Refused(ThreadMismatch)`；
  - 重入保护 `state.in_progress`（现有机制已覆盖所有命令）；
  - `state.managed` 存在（不存在 `Refused(NotArmed)`），`adapter_digest` 与 `managed.adapter_digest` 一致（不一致 `Refused(ArmCheckFailed)`）；
  - `save_system_busy(&save_busy)`（沿用 `ArmedSet.save_busy` 的读取规则——要求 `ArmManaged` 也核对/使用同一 `save_busy` 规则，或要求 `ArmManaged` 前已 `Arm`？**定案：`ArmManaged` 自己携带并核对一份 `reads: Reads`（含 `save_busy`）存在 `ManagedActions` 或 `ManagedArmPayload` 里**，这样只 `ArmManaged` 也能独立完成 `save_busy` 门禁，不要求先 `Arm`！在 `ManagedActions` 中增加字段 `pub reads: Reads`（与 `actions.json` 顶层 `reads` 相同结构，`save_busy` 必填），`ManagedArmedSet` 保存 `save_busy: SaveBusyRule`）。
  - 所有 kind 9–19 要求 `save_system_busy(&save_busy) == Some(false)`，否则 `Refused(SaveBusy)`（含 `ReconnectSlot`——主菜单若正在读写档也不允许发起进游戏）。
  - `expected_signature` 非 0 时按 1.3 规则核对 `inventory_digest()`，并写 `response.before_signature` 与调用后 `response.after_signature`（所有原生命令响应都如实填写前后摘要，读不到写 0）。

---

## 4. 组件 11 个原生原语逐步实现规范

本节伪代码中约定辅助函数（全部在组件 `managed.rs` 内部实现，绝不向共享内存暴露任意函数调用）：

- `singleton(kind) -> Option<ObjectHandle>`：从 `managed.singletons` 取 `class` 与 `static_field`，调 `rt.static_field_object` 要求 `self_typed` 且 `object` 非空、`rt.object_alive(object)`，返回 `Some(object.handle)`；否则 `None`（组件统一返回 `Refused(ReceiverMissing)`）。
- `method(key) -> (&MethodInfo, Option<ObjectHandle> 静态接收者位置)`：`Singleton` 模式在每次调用时重新 `singleton(key)` 得到接收者（**每次 invoke 前重新取单例，不跨方法调用保存对象句柄——更严谨地：单例句柄允许在一次原语回调内复用，但一旦跨步骤切场景或耗时调用，不跨回调保留；单回调内复用单例句柄安全**）；`Dynamic` 模式接收者由具体步骤传入。
- `invoke_bool(key, args) -> Result<bool, Outcome>`：调 `rt.invoke(method, receiver, args, ReturnKind::Bool)`，匹配 `InvokeResult::Ok(Value::Bool(b))` 返回 `b`；`ManagedException(e)` 写 `response.exception` 并返回 `Outcome::Failed(FailureReason::ManagedException)`；返回值形状不符返回 `Failed(FailureReason::Internal)`。
- `common_busy_refused() -> Option<Outcome>`（按需要组合）：
  - `!rt.object_alive(gm)` 或 `rt.read_i32(gm, gm_game_state)` 不等于 `constants.game_state_playing` → `Refused(WrongGameStateOrArea)`（重连除外，重连要求 `main_menu`）；
  - `rt.read_bool(gm, gm_scene_busy)` 为 true → `Refused(SceneBusy)`；
  - `cloud_requests_pending` 静态方法 `invoke_bool` 返回 true → `Refused(SceneBusy)`（只读纯函数无弹窗）；
  - `portal_casting` 布尔字段为 true（对要求非读条的原语）→ `Refused(SceneBusy)`。
- `map_area(game_area_field)`：从 `area_manager` 单例读 `area_game_area`（`i32`）；`Town`/`Combat` 与 `constants.game_area_town`/`game_area_combat` 比较。

### 4.1 `PickupGround { max_pickups }`（kind 9）

- 前置：`max_pickups` 已在协议层限定 `1..=64`；组件要求 `game_state == game_state_playing`（允许在 `Combat` 或 `Town` 区域调用——回城后拾取落在城镇地上的货物与场中拾取都用它）、`!gm_scene_busy`、`save_busy == Some(false)`。云请求未决不阻止拾取（单件拾取本身会查存档/加载忙布尔）。
- 执行：读取 `gm` 单例 → 读 `gm_ground_drops` 列表引用（null 或空则返回 `Outcome::NoOp`）→ `rt.list_snapshot(list)` 得 `(items_arr, size)`（失败返回 `Refused(ReceiverMissing)` 或 `Internal`）。
  - 遍历下标 `0..min(size, 256)`（`size` 超过 256 拒绝本次，防异常列表），从 `items_arr` 用 `array_ref_at` 读 `LootDrop*`：
    - 元素句柄非 0 且 `rt.object_alive(drop)`；
    - `rt.read_bool(drop, loot_drop_picked)` 为 `Some(false)`（未拾取）；
    - 先读取 `before_drops = size`（快照时的总数）与 `processed: i32 = 0`；
    - 对该 `drop` 调 `pickup_drop`（`Dynamic` 接收者 = `drop`，无参，`ReturnKind::Void`）；`invoke` 成功无异常后 `processed += 1`，累计达到 `max_pickups` 即停止本回调扫描。
- 返回：`processed > 0` → `Outcome::Ok`，`returned_a = processed`（本回调发起拾取的候选件数，**不代表全部已入包**），`returned_b = 0`；无可用候选（列表为空或全已拾取）→ `Outcome::NoOp`，`returned_a = 0, returned_b = 0`。
- 注意：背包满时原生 `pickup_drop` 自己保留掉落不销毁，组件不做重试循环。

### 4.2 `CarriageCollect { max_collect }`（kind 10）

- 前置：`game_state == game_state_playing`、`!gm_scene_busy`、存档不忙；`carriage` = `gm` 的 `gm_horse_carriage` 引用（非 0 且 `object_alive`）。
- 执行：
  1. 读 `carriage_cargo_list` 字段引用（真实载货列表，**禁止读另一个 `List<LootDrop>` 候选缓冲**）与 `carriage_capacity`（`i32`）。`list_snapshot` 得 `(items_arr, size)`；若 `size > max(256, capacity.max(0) as u32).min(4096)`（即超过 `256` 的合理安全上限且异常大，直接设硬上限 `size <= 512`）或列表为 null → 无货返回 `NoOp`（`returned_a=0, returned_b=0`）；列表非空但 `list_snapshot` 不一致（`size > array_len`）→ `Refused(ReceiverMissing)`。
  2. 用栈上固定数组 `[usize; 128]`（保存对象句柄数值）快照最多 128 个满足“句柄非 0、`object_alive`、`read_bool(loot_drop_picked) == Some(false)`”的掉落引用，收集数记为 `cand_count`。
  3. 取前 `min(cand_count, max_collect)` 个元素，逐个 `invoke` `pickup_drop`（动态 receiver = 该 `LootDrop` 句柄，参数空，`ReturnKind::Void`），每步检查 `InvokeResult`；任意异常立即停止并返回 `Failed(ManagedException)`（不执行后面的清理方法也无碍——已拾取成功条目已被销毁，下轮清理仍会剪掉它们）。成功发起数记 `started`。
  4. 若 `started > 0`：调 `carriage_prune`（`HorseCarriage` 的 `RemoveAll` 空引用清理方法，动态 receiver = `carriage`，无参 `Void`）。该方法只移除引用已销毁的条目，不会清掉背包满保留在车上的活物。
- 返回：`started > 0` → `Outcome::Ok`，`returned_a = started`（本次调了单件拾取的数量），`returned_b = 0`；`started == 0`（载货列表无有效未拾取项）→ `Outcome::NoOp`。
- 严禁在组件代码里调任何清空载货列表或抛货协程方法（这两类清空/抛撒协程方法绝不进入 `ManagedKey` 表，从结构上杜绝误调）。

### 4.3 `OpenNextChest { min_slot_plus_one }`（kind 11）

- 前置：`game_state == game_state_playing`、`!gm_scene_busy`、`save_busy == Some(false)`；`expected_signature` 非 0 时摘要必须相等（通用层已做）。
- 执行：
  1. `inv` = `inventory` 单例；`slots_arr` = `read_ref(inv, inventory_slots)`（非 0，`object_alive` 或数组句柄非 0；数组 `array_len` 记为 `len`，`len == 0` 或 `> 4096` 返回 `Refused(ReceiverMissing)`）。
  2. 起始下标 `start = min_slot_plus_one`（协议保证 `0..=4096`）；遍历 `i` 从 `start` 到 `len - 1`：
     - `slot = array_ref_at(slots_arr, i)`，非 0 且 `read_bool(slot, inv_slot_locked)` == `Some(false)`；
     - `item = read_ref(slot, inv_slot_item)` 非 0；`read_i32(item, item_type)` == `Some(constants.item_type_consumable)`；`read_i32(item, item_effect)` == `Some(constants.item_effect_open_chest)`；
     - `uid = read_ref(slot, inv_slot_uid)`（非 0；为空则跳过该格保守不碰）；
     - 调 `item_by_uid`（`Static`，参数 `[Arg::Ref(uid)]`，`ReturnKind::Object`）得 `gen` 句柄：`gen.0 != 0` 且 `rt.read_bool(gen, gen_locked)` == `Some(false)` 才算候选（`gen` 为 0 或锁定状态读不出来**一律跳过**，绝不冒险开锁定箱）；
     - 找到**第一个**满足条件的格子即停止扫描，执行第 3 步；遍历完无候选返回 `Outcome::NoOp`（`returned_a = i32` 范围内忽略，`returned_a = 0, returned_b = 0`）。
  3. 对该候选调用 `open_chest`（`Singleton` receiver = `consumable_system` 单例）：
     - 参数：`[Arg::Int32(i as i32), Arg::Bool(false), Arg::Ref(ObjectHandle(0))]`（第 3 参数为类引用槽，`Arg::Ref` 直接放 `0` 空对象指针进 `parameters[2]`，原生方法拿到的是空引用而非空指针变量地址）；
     - `ReturnKind::Bool`：
       - `Ok(Value::Bool(true))` → `Outcome::Ok`，`returned_a = i as i32`（开启的槽位下标），`returned_b = 1`（已发起 1 件）；
       - `Ok(Value::Bool(false))` → `Outcome::Refused(RefusedReason::CooldownOrNotReady)`，`returned_a = i as i32`，`returned_b = 0`（安全无副作用未开启，宿主冷却后再试）；
       - `ManagedException` → `Failed(ManagedException)`。
- 严禁在一次回调里循环调用多次 `open_chest`（原生冷却会让后续调用全失败并可能弹提示）。

### 4.4 `ReturnTown { mode }`（kind 12）

- `mode == 1`（异常恢复取消读条）：要求 `game_state == game_state_playing`、存档不忙；若 `portal_casting` 为 true 则调用 `cancel_portal`（`Singleton` `TownPortalSystem`，无参 `Void`），返回 `Outcome::Ok`（`returned_a = 1, returned_b = 0`）；若 `portal_casting` 已为 false 则返回 `Outcome::NoOp`（`returned_a = 0, returned_b = 0`）。`mode == 1` 不检查 `gm_scene_busy`（切场卡住时正需要它能清理读条残留）。
  - `mode == 0`（正常回城发起）：
  1. 要求 `game_state == game_state_playing`、存档不忙、云请求未决为 false（`cloud_requests_pending` false，未决时返回 `Refused(SceneBusy)` 且未发起任何调用）。
  2. 若 `area_game_area == constants.game_area_town` 且 `portal_casting == false` → `Outcome::NoOp`（`returned_a = 0, returned_b = 0`：已在城镇且无读条）。
  3. 若 `portal_casting == true` → **先执行自动推进压制 `ensure_auto_run_off`**（确保原生 `AutoRunMode` 为 `Off` 并回读确认，见下），再返回 `Outcome::NoOp`（`returned_a = 0, returned_b = 2`：已在回城读条中，交宿主等待）。
  4. 若 `gm_scene_busy` 为 true → `Refused(SceneBusy)`。
  5. 发起传送调用前再次执行 `ensure_auto_run_off`（保证发起回城前 `AutoRunMode` 已压为 `Off`），然后调 `return_town`（`Singleton` `TownPortalSystem` 实例 `() -> Boolean`）：返回 true → `Outcome::Ok`（`returned_a = 1, returned_b = 1`）；返回 false → `Outcome::Refused(RefusedReason::CooldownOrNotReady)`（原生未发起，如玩家正处采集/特殊状态；宿主退避后再试）。**严禁调用 UI 切换取消方法**（回城切换取消入口不在 `ManagedKey` 中，物理隔绝）。
  - `ensure_auto_run_off`（自动推进回城保护，D-036）：调 `get_auto_run`（`ReturnKind::Int32` 拆箱枚举值）读当前 `AutoRunMode`；若已为 `Off(0)` 直接返回；若非 `0`，调 `set_auto_run`（参数 `[Arg::Int32(0)]`，枚举值类型槽），再调 `get_auto_run` 回读，仍为 `0` 才继续，否则返回 `Failed(NativeRejected)` 不发起传送。`set_auto_run` 原生写入 `AutoRunMode` 后会触发游戏自身的全局模式变更事件，回调到结算面板重算倒计时并把其“倒计时进行中”标志立即清为 `false`、隐藏倒计时文本，因此**正在走的结算自动推进倒计时会被立即取消**，未来也不会再启动新倒计时。

### 4.5 `EnterMap { map_id, mythic_tier, require_town }`（kind 13）

- 前置：协议已保证 `map_id` 匹配 `^[A-Za-z0-9_-]{1,64}$`、`mythic_tier` 合理粗筛；`require_town` 为 bool。
  - 组件通用要求：`game_state == game_state_playing`、`!gm_scene_busy`、云请求未决 false、存档不忙；`portal_casting` 必须为 false（正在传送读条则 `Refused(SceneBusy)`）。
  - 地面掉落检查：读 `gm_ground_drops` 列表 `_size`（用 `list_snapshot`）——若非空（`> 0`）返回 `Refused(UnclaimedLoot)`（纯字段读取，**不调用会弹“未收拾战利品”提示的静态方法**）。
  - 区域要求：`area_game_area` 读取值：若 `require_town` 为 true 则要求 `== constants.game_area_town`；若为 false 则允许在 `Combat` 发起（原生会走传送门读条，但托管主流程默认只传 `require_town = true`）。区域不符返回 `Refused(WrongGameStateOrArea)`。
- 解析地图：用 `rt.string_new_ascii(&map_id)` 得托管字符串 `s` → 调 `load_map_data`（`Singleton` `SaveSystem` 单例，参数 `[Arg::Ref(s)]`，`ReturnKind::Object`）得 `map` 句柄；`map.0 == 0` 或 `!object_alive(map)` → `Refused(ItemNotFound)`。全程在同一个主线程回调内，不保存 `map` 指针到下次回调。
- 分支判定：读 `rt.read_i32(map, map_type_field)`（`map_type` 字段句柄来自 `fields` 中 `FieldKey::MapType`）得 `map_type_val`；按 `map_type_val == constants.combat_map_type_mythic` 区分神话图与普通图（枚举常量值由 `ManagedConstants` 提供，不写死整数）。读取 `map_type` 失败时返回 `Refused(EntryRequirementsFailed)`，不盲目入图。
- 普通图分支（`map_type != constants.combat_map_type_mythic`）：
  1. 要求 `mythic_tier == 0`，否则 `Refused(EntryRequirementsFailed)`（对非神话图传层数视为参数错误）。
  2. 先调静态纯检查 `map_entry_ok(map)`（`arg` 为 `[Arg::Ref(map)]`）：返回 false → `Refused(EntryRequirementsFailed)`（不发 `travel_to_map` 以免弹材料不足提示）。
  3. 调 `travel_to_map`（`Singleton` `TownPortalSystem`，`[Arg::Ref(map)]`，`ReturnKind::Bool`）：
     - true → `Outcome::Ok`，`returned_a = 1, returned_b = 1`；
     - false → `Outcome::Refused(RefusedReason::EntryRequirementsFailed)`（`returned_a = 0, returned_b = 0`）。
- 神话图分支（`map_type == constants.combat_map_type_mythic`）：
  1. 要求 `mythic_tier` 在 `1..=100`，否则 `Refused(EntryRequirementsFailed)`。
  2. 依次调静态纯检查 `map_entry_ok(map)`（false → `Refused(EntryRequirementsFailed)`）和 `mythic_tier_unlocked(map, mythic_tier)`（`Static` `SaveSystem`，`[Arg::Ref(map), Arg::Int32(mythic_tier as i32)]`，false → `Refused(EntryRequirementsFailed)`）。
  3. 调 `enter_mythic_map`（`Singleton` `GameManager` 实例 `(MapData, Int32) -> Void`，参数 `[Arg::Ref(map), Arg::Int32(tier)]`，`ReturnKind::Void`）。
  4. 同回调内立即回读目标层数确认写入：`wm = read_ref(gm, gm_wave_manager)`（非 0）→ `rt.read_i32(wm, wm_mythic_target_tier)` == `Some(tier)`：相等返回 `Outcome::Ok`（`returned_a = tier, returned_b = 1`）；不相等或读不到返回 `Failed(FailureReason::NativeRejected)`。

### 4.6 `SetDifficulty { difficulty }`（kind 14）

- 前置：协议已粗筛 `difficulty <= 1024`；组件读 `max_difficulty` 静态字段（`read_static_i32(max_difficulty_field)`）与 `selected_difficulty` 静态字段（`read_static_i32(selected_difficulty_field)`）：
  - 任一读取失败 → `Refused(ReceiverMissing)`（难度静态区未初始化）。
  - `difficulty as i32 < 0 || difficulty as i32 > max_d` → `Refused(DifficultyLocked)`。
  - `difficulty as i32 == cur_d` → `Outcome::NoOp`（`returned_a = cur_d, returned_b = 0`：已是目标难度，未调用）。
  - 若 `gm_scene_busy` 为 true 或云请求未决 → `Refused(SceneBusy)`（难度切换避免在切图过程中做；不强制要求城镇，但托管主流程在城镇调用）。存档不忙检查由通用层完成。
- 调用 `set_difficulty`（`Static`，参数 `[Arg::Int32(difficulty as i32)]`，`ReturnKind::Void`）。注：原生方法内部还会查 `GameConfig` 与难度配置存在性并广播难度静态事件；若委托订阅者为 null 原生可能抛空引用，由 `invoke` 的 `exc` 捕获并返回 `ManagedException`，不会带崩游戏主线程外的组件状态（`il2cpp_runtime_invoke` 捕获托管异常）。
- 同回调回读：`read_static_i32(selected_difficulty_field)` == `Some(difficulty as i32)` → `Outcome::Ok`（`returned_a = difficulty as i32, returned_b = 1`）；否则 `Failed(FailureReason::NativeRejected)`。

### 4.7 `EquipItem { equip_slot_id, src_index }`（kind 15）——严格 5 步同步链

- 前置：通用层已完成存档不忙与 `expected_signature`（非 0 时）核对；组件显式要求 `game_state == game_state_playing` 且 `area_game_area == constants.game_area_town`（**首版只允许城镇换装**），`!gm_scene_busy`、非读条、云请求未决 false。
- 第 1 步：源格与候选全量校验（全部通过才允许任何写入）：
  - `inv` = `inventory` 单例；`slots_arr` = `read_ref(inv, inventory_slots)`，`len = array_len(slots_arr)`；`src_index < len` 且 `src_index <= 4096`，否则 `Refused(ItemNotFound)`。
  - `slot` 非 0、`read_bool(slot, inv_slot_locked)` == `Some(false)`（锁定源格跳过/拒绝，返回 `Refused(LockedOrProtected)`）。
  - `read_i32(slot, inv_slot_count)` == `Some(1)`（不是 1 一律拒绝——`inventory_clear` 整格清空，绝不清多堆叠格）。
  - `item = read_ref(slot, inv_slot_item)`（非 0 且 `object_alive`）；`uid = read_ref(slot, inv_slot_uid)`（非 0）。
  - `read_i32(item, item_type)` == `Some(constants.item_type_equipment)`（`ItemType.Equipment`）；**`read_i32(item, item_rarity)` 非 `Some(constants.item_rarity_divine)`（神圣硬排除，若等于 Divine 直接 `Refused(LockedOrProtected)`）**。
  - `slot_id = equip_slot_id as i32`；先调 `equip_slot_to_type`（`Static`，`[Arg::Int32(slot_id)]`，`ReturnKind::Int32`）：若返回 `None` 形状错误 → `Failed(Internal)`；若返回值（`i32`）== `constants.equip_slot_type_none` → 非法槽位，返回 `Refused(LockedOrProtected)`。
  - 依次调原生校验（`ReturnKind::Bool`），任何一个结果为 false/反向异常立即返回 `Refused(LockedOrProtected)`（所有调用都在写操作之前）：
    1. `equip_fit(item, slot_id)`（`Static` `[Arg::Ref(item), Arg::Int32(slot_id)]`）必须为 true；
    2. `equip_slot_unlocked(slot_id)`（`Static` `[Arg::Int32(slot_id)]`）必须为 true；
    3. `equip_level_ok(item, uid)`（`Static` `[Arg::Ref(item), Arg::Ref(uid)]`）必须为 true；
    4. `equip_class_ok(item)`（`Static` `[Arg::Ref(item)]`）必须为 true；
    5. `equip_black_mist_hidden(uid)`（`Static` `[Arg::Ref(uid)]`）必须为 **false**（反向布尔：true 表示未揭示不可穿）；
    6. `equip_ring_conflict(item, uid, slot_id)`（`Singleton` `EquipmentManager` `[Arg::Ref(item), Arg::Ref(uid), Arg::Int32(slot_id)]`）必须为 **false**（反向布尔：true 表示双戴冲突）；
  - 调 `item_by_uid(uid)` 读实例 `gen_locked` 若为 true 也返回 `Refused(LockedOrProtected)`（双保险，不查不到时拒绝——换装必须有实例数据）。
- 第 2 步：读换装前旧装备与 uid：
  - `old_item_before = equip_slot_item(slot_id)`（`Singleton`，`[Arg::Int32(slot_id)]`，`ReturnKind::Object`）；
  - `old_uid = equip_slot_uid(slot_id)`（`Singleton`，`[Arg::Int32(slot_id)]`，`ReturnKind::Object`）。
- 第 3 步：写入装备字典：
  - 调 `equip_write(item, slot_id, uid)`（`Singleton` `EquipmentManager` `[Arg::Ref(item), Arg::Int32(slot_id), Arg::Ref(uid)]`，`ReturnKind::Object`）得 `old_item_returned`（返回旧装 `ItemData` 指针，空槽返回 0）。
  - 立即只读核对：`equip_slot_uid(slot_id)` 返回的字符串句柄 `new_uid` 非 0 且 `rt` 字符串内容比较——为避免新增字符串比较 API，改用核对 `equip_slot_item(slot_id)` 返回的 `ItemData` 句柄数值 **等于** `item.0`（同一 `ItemData` 资产对象在两个字典写入的是同一引用，指针相等即铁证！）且 `new_uid` 句柄非 0（或 `old_uid == 0` 时 `new_uid != 0`）。若核对失败：不执行清格与放回，返回 `Failed(NativeRejected)`，`returned_b = 1`（表示卡在第 3 步后核对），交宿主只读核查装备字典。
- 第 4 步：清源背包格：
  - 再次快速确认源格仍非空且 `slot.Item == item`（`read_ref(slot, inv_slot_item)` 的句柄等于 `item.0`，防并发换格）；
  - 调 `inventory_clear(src_index as i32)`（`Singleton` `Inventory` `[Arg::Int32(src_index as i32)]`，`Void`）；异常则返回 `Failed(ManagedException)` 且 `returned_b = 3`（字典已换、源格清理异常，绝不重试清格）。
- 第 5 步：旧装放回背包：
  - 若 `old_item_returned.0 != 0`（有旧装）：调 `inventory_add(old_item_returned, 1, old_uid)`（`Singleton` `Inventory` `[Arg::Ref(old_item_returned), Arg::Int32(1), Arg::Ref(old_uid)]`，`ReturnKind::Bool`）。
    - 若返回 `false`（未放回）：**立即停止**，返回 `Outcome::Failed(FailureReason::PartialEquip)`，`returned_a = equip_slot_id as i32`、`returned_b = 4`（阶段码：旧装未放回背包），`before_signature`/`after_signature` 已填。宿主收到 `PartialEquip` 后只读回读装备槽与背包，把该槽标记需人工检查并暂停托管，绝不重发换装命令。
    - 若返回 `true` → `Outcome::Ok`，`returned_a = equip_slot_id as i32`，`returned_b = 1`（完整完成：字典已换、源格已清、旧装已放回）。
  - 若 `old_item_returned.0 == 0`（原槽为空装备）：
    - 若第 2 步 `old_item_before.0 != 0`（原槽非空却返回 null，异常）→ 返回 `Failed(PartialEquip)`，`returned_b = 5`；
    - 否则返回 `Outcome::Ok`，`returned_a = equip_slot_id as i32`，`returned_b = 2`（完整完成，原槽为空）。
- `returned_b` 编码汇总（写入文档注释供宿主诊断）：`1` 完成含旧装换回、`2` 完成原槽为空、`0` 尚未写入字典（前置拒绝）、`3` 字典已换但清格异常/失败、`4` 字典已换且清格已执行但旧装放回失败、`5` 字典返回旧装异常不一致。宿主对 `Outcome::Ok`（`returned_b` 为 1 或 2）仍须做第 6 节权威只读回读；非 `Ok` 一律不重发。

### 4.8 `MythicAdvance { next_tier }`（kind 16）

- 前置：`game_state == game_state_playing`、存档不忙、`!gm_scene_busy`、云请求未决为 false（组件先查 `cloud_requests_pending`，true 则直接 `Refused(SceneBusy)` 返回，不调用会弹忙提示的原生忙检查分支方法）。
- 面板与守卫检查：
  - `mythic_ui = singleton(mythic_completion_ui)`（非空存活）；
  - `read_bool(mythic_ui, mythic_panel_guard)` 必须为 `Some(false)`（防重入守卫未置位），为 true 或读不到返回 `Refused(CooldownOrNotReady)`。
  - 宿主在投递前已只读确认 `completion_shown == Some(true)`（神话结算面板已展示），组件内不再强求静态显示标志（如静态区字段不在 `fields` 中），只靠面板守卫 + `game_state` + 云未决三重保护。
- 执行：调 `mythic_result_action`（`Singleton` `MythicCompletionUI`，`[Arg::Bool(next_tier)]`，`ReturnKind::Void`）。若托管异常 → `Failed(ManagedException)`。正常返回后读 `read_bool(mythic_ui, mythic_panel_guard)`：原生神话结算推进成功路径会把防重入标志置 1，据此：
  - 守卫变为 true → `Outcome::Ok`，`returned_a = i32::from(next_tier)`（回传本次请求模式），`returned_b = 1`；
  - 守卫仍为 false（原生内部 `WaveManager` 核心方法未成功、面板未推进）→ `Outcome::Refused(RefusedReason::CooldownOrNotReady)`，`returned_a = i32::from(next_tier)`，`returned_b = 0`（未发生推进，宿主退避有限重试，不盲目连发）。

### 4.9 `RecoverDeath { retreat }`（kind 17）

- 前置：`game_state == game_state_playing`、存档不忙、`!gm_scene_busy`；读玩家死亡状态确认确实死亡：
  - `pc = read_ref(gm, gm_player_controller)`（非 0 且 `object_alive`）；
  - `state_val = read_i32(pc, pc_state)` == `Some(constants.player_state_dead)`；
  - 不满足（玩家并未处于 `Dead`）→ `Refused(CooldownOrNotReady)`（`returned_a=0, returned_b=0`），杜绝在非死亡状态误触复活/回城。
- 执行：
  - `retreat == false`：调 `revive_restart`（`Singleton` `GameManager` 实例无参 `() -> Void` 原地重开复活入口）→ `Outcome::Ok`（`returned_a = 0, returned_b = 1`）；注：在线神话材料不足时原生会自动改走回城，宿主按只读回读裁决，不视为错误。
  - `retreat == true`：调 `death_return_town`（`Singleton` `GameManager` 实例无参 `() -> Void` 回城死亡恢复入口）→ `Outcome::Ok`（`returned_a = 1, returned_b = 1`）。

### 4.10 `ReconnectSlot { mode, slot_index }`（kind 18）

- 前置：
  - `mode`（`i32`）必须等于 `constants.character_mode_local` 或 `constants.character_mode_online`，否则 `Refused(UnknownCommand)`。
  - 当前 `game_state` 字段 == `constants.game_state_main_menu`（非主菜单拒绝，`Refused(WrongGameStateOrArea)`）。
  - `read_bool(gm, gm_enter_game_busy)` == `Some(false)`（进游戏协程忙字段必须能读到且为 false，否则 `Refused(SceneBusy)`）。
  - `cloud_requests_pending` 为 false（在线主菜单若云请求未决不发起）。
  - 若 `mode == character_mode_online`：额外要求调 `cloud_session_ready`（`ManagedKey` 第 31 项，`MainMenuUI` 上的静态无参 `() -> System.Boolean` 纯只读判定方法，`ReturnKind::Bool`）返回 true，且 `cloud_requests_pending` 返回 false。会话未就绪或云请求未决时返回 `Refused(CooldownOrNotReady)`，由宿主指数退避后再试，不在组件内重试。
  - `mode == character_mode_local` 时不检查云端连接状态与会话状态（允许无网进本地角色）。
- 槽位存在性校验：调 `save_slot_record`（`Singleton` `SaveSystem`，参数 `[Arg::Int32(mode), Arg::Int32(slot_index as i32)]`，`ReturnKind::Object`）得记录对象句柄；句柄为 0 → `Refused(ItemNotFound)`（目标槽位不存在，绝不误建角色）。
- 执行：调 `reconnect_load_slot`（`Singleton` `GameManager` 实例 `(Boolean, CharacterMode, Int32) -> Void`），参数：
  `[Arg::Bool(false), Arg::Int32(mode), Arg::Int32(slot_index as i32)]`（**第一参硬编码传 `Bool(false)`，任何协议参数都不能让它变成创建新角色**；枚举参数用 `Int32` 槽传值即可，ABI 上枚举底层就是 4 字节整数；`Bool` 槽传 `u8` 指针），`ReturnKind::Void`。
- 返回：调用无异常返回 `Outcome::Ok`（`returned_a = mode`、`returned_b = slot_index`）。宿主以只读回读 `GameState == Playing` 为生效依据。严禁在组件或宿主任何地方调用主菜单 UI 上删除角色槽位的方法。

---

## 5. 本地生成器结构识别规则（`deskrawl-game`）

### 5.1 模块与入口

新增 `crates/deskrawl-game/src/managed_entries.rs`（或在 `executor_entries` 下加子模块，对外导出 `discover_managed_actions(model: &GameModel) -> Result<ManagedActions, ManagedEntriesError>`），与现有 `discover_executor_entries` 在 `GameModel`（只读磁盘 `GameAssembly.dll` + metadata）上工作，不打开游戏进程。在 `ExecutorEntries::to_actions_file` 或独立装配处把结果挂到 `ActionsFile.managed`，同时填入 `managed.reads`（复用现有 `discover_save_busy_read` 的 `Reads`）。

铁律：
- 所有类/字段/方法候选都按结构特征搜索，要求**候选恰好 1 个**（除难度静态类字段顺序外），0 个返回 `NotFound(rule)`、多个返回 `NotUnique(rule, count)`，错误文本只含规则中文名不含地址/token/混淆名（与 `EntriesError` 风格一致）。
- 生成器源码中**绝不出现混淆类名/字段名/方法名字符串字面量**（包括把混淆字符串拆段拼接也在禁止之列）；运行时识别到目标后从 `TypeInfo.name`、`FieldInfo.name`、`MethodInfo.name` 读取真实字符串填入 `ClassRef`/`ExecutorEntry`/`ManagedSingleton`。
- `MethodSig.params` 与 `returns`、`ManagedFieldRead.value_type` 使用与 `executor_entries.rs` 生成 `MethodSig` 完全相同的类型名称格式化函数生成，保证运行时 `il2cpp_type_get_name` 逐字相等（现有 M8 `Arm` 已用同一格式化且实机通过）。
- `rva` 与 `code_sha256_16` 复用 `method_addresses` 与 `code_digest_hex`（磁盘 PE 读取入口固定字节摘要，与进程内 `read_code_bytes` 摘要算法一致——`Arm` 现有实现怎么处理进程内与磁盘首字节差异就复用同一函数，确保 `ArmManaged` 运行时核对算法与 `Arm` 完全相同）。
- `code_sha256_16` 的运行时复核兼容：若现有 `arm.rs` 因 ICF 或内存补丁有额外规则（如允许折叠到同一地址），直接复用其单条目核对辅助函数 `check_single_entry(...)`，不另写一套可能不一致的核对逻辑。

### 5.2 各类结构与字段偏移提取规则（全部与预研指令核对一致）

1. **`LootDrop` 单件拾取方法**（`pickup_drop`）：
   - 在 `LootDrop` 方法表筛 `params.is_empty() && returns == "System.Void" && !is_static`；反汇编方法体窗口，找同时调用了 `Inventory` 的 `(ItemData, Int32, String) -> Boolean` 入包方法与 `UnityEngine.Object.Destroy` 的候选（应恰好 1 个）。
   - `loot_drop_picked` 偏移：该方法开头前若干条指令中第一个对 `this` 的 `cmp byte ptr [reg + disp], 0`（`reg` 源自 `rcx` 保存的 this 寄存器）字节读取偏移，并核对该偏移在 `layout.json` 的字段类型为 `System.Boolean`、值不在 `+0x48` 之前（跳过类头/Unity 基类字段，限制 `disp` 落在 `LootDrop` 自身声明字段区间）；再验证方法内在成功物品入包分支有对该偏移写 `1` 的 `mov byte ptr [reg + disp], 1` 指令（提取写入常量为 1 的字节写指令交叉验证）。
2. **`carriage_prune`（`HorseCarriage` 清理方法）**：
   - 在 `HorseCarriage` 筛无参 `() -> Void` 实例方法，要求方法体内调用 `List<LootDrop>::RemoveAll`（或通用 `List<T>::RemoveAll` 方法 token 且目标泛型实参为 `LootDrop`），且方法体**不含** `Array.Clear` 调用、**不含** `Transform.SetParent`/`set_parent` 调用（排除清空丢货与抛撒协程启动方法）。
3. **`carriage_cargo_list`（真实载货列表）**：
   - 在 `HorseCarriage` 找参数为空、返回类型全名等于 `System.Collections.Generic.IReadOnlyList<LootDrop>` 的实例方法（唯一）；反汇编其方法体找 `mov rax, [rcx + disp]`（含 `this` 经寄存器转手的 `mov reg, [reg + disp]`）并取偏移 `disp`；核对 `layout.json` 中该 `disp` 处字段为 `List<LootDrop>` 实例字段。
   - 交叉验证：该字段偏移同时被无参 `() -> Int32` 计数 getter 与 `carriage_capacity`（`Capacity`）的满载比较方法引用。
4. **`open_chest`**：
   - 在 `ConsumableItemSystem` 找实例、参数个数 3 且返回 `"System.Boolean"`、第 1 参 `System.Int32`、第 2 参 `System.Boolean`、第 3 参为引用类型的方法（唯一）。签名 `params[2]` 直接写 `MethodInfo` 的第 3 参数类型格式化全名。组件 `ArmManaged` 用 `param_is_reference` 复核。
5. **`TownPortalSystem` 各方法与 `portal_casting`**：
   - `map_entry_ok`：静态、1 参 `MapData`、返回 `Boolean`、方法体调用 `MapData` 的无参 `() -> Boolean` 可用性方法与 `Inventory` 的 `(ItemData) -> Int32` 持有量方法且不引用本地化字符串加载函数的候选（应唯一；与实例 `(MapData) -> Boolean` 包装方法用 `is_static` 区分）。
   - `travel_to_map`：实例、1 参 `MapData`、返回 `Boolean`、方法体调用统一传送发起 `(TownData, MapData, FishingMapData) -> Boolean` 的候选（唯一）。
   - `return_town`：实例、无参、返回 `Boolean`、方法体调用“城镇传送入口 `(TownData) -> Boolean` 方法”的那个候选。识别顺序：先识别唯一的三参传送发起方法 `(TownData, MapData, FishingMapData) -> Boolean`，再识别调用它的单参包装方法 `(TownData) -> Boolean`（特征：只把第 1 参 `TownData` 传入三参方法、其余两参传空，返回 `Boolean`）；然后在 `TownPortalSystem` 的无参 `() -> Boolean` 方法中，只选调用该单参 `(TownData) -> Boolean` 方法的候选。另一个无参 `() -> Boolean` 候选（立即回城跳读条）直接写目标字段并调内部落地方法、不调用单参 `(TownData) -> Boolean` 方法，明确排除。
   - `cancel_portal`：被统一传送发起 `(TownData, MapData, FishingMapData) -> Boolean` 或落地路径调用的实例无参 `() -> Void` 清理方法——为免多候选，用签名加行为特征：实例无参 `() -> Void`、写 `portal_casting` 布尔字段为 `0`、且把 `TownPortalSystem` 上三个目标引用字段（`TownData`、`MapData`、`FishingMapData` 各一个实例字段）同时写为 `0`（清空引用）的候选（预研确认“取消传送/清理”方法会同时清空这三个目标引用并把读条布尔写为 0，其他写 0 的方法不会同时清齐三个目标引用，应唯一）。
   - `portal_casting` 字段：在 `TownPortalSystem` 找参数为空的实例 `() -> Boolean` getter 方法，其方法体仅简单返回某个 `Boolean` 实例字段（含无内联或极短 getter），且该偏移也被统一传送发起方法写入 `1` 的候选偏移（应恰好 1 个）。
6. **`GameManager` 入图、难度与门禁相关**：
   - `enter_mythic_map`：`GameManager` 实例 `(MapData, Int32) -> Void` 方法，要求方法体调用 `SaveSystem` 的静态 `(MapData, Int32) -> Boolean` 层数解锁方法（先识别该方法）再调底层 `(MapData) -> Void` 进图方法（唯一）。
   - `wm_mythic_target_tier`：从 `enter_mythic_map` 方法体中提取对 `WaveManager` 实例的 `Int32` 字段写入偏移（在获取 `gm_wave_manager` 引用之后、调用底层 `(MapData) -> Void` 进图方法 之前的 `mov [reg + disp], reg` 32 位写入），核对该偏移在 `WaveManager` 上为 `System.Int32` 实例字段且满足值被 `1..=100` 钳制后写入的特征。
   - `gm_scene_busy`：静态 `() -> Boolean` 方法中调用“弹区域切换忙提示的静态方法”且其前面有一条 `cmp byte ptr [reg + disp], 0` 的方法（唯一——若有两处弹忙提示需结合读取 `GameManager` 单例后取单例上布尔字节比较的特征筛选唯一），取 `disp` 对应 `GameManager` 布尔字段偏移。
   - `cloud_requests_pending`：静态 `() -> Boolean` 方法，方法体调用 `SaveSystem` 单例 getter、读取 `CharacterMode` 字段并与 `Online` 常量比较、不调用上述弹区域切换忙提示的方法（唯一——纯只读无弹窗）。生成器额外静态断言该方法指令流里不含对弹提示方法的 `call/jmp`。
   - `gm_enter_game_busy`：从 `reconnect_load_slot` 方法体开头（`GameState` 比较之前）读取的第一个 `this` 上的 `System.Boolean` 实例字段比较偏移（核对 `layout.json` 类型 `Boolean`）。
7. **静态难度持有类与 `set_difficulty`**：
   - 在 `Assembly-CSharp.dll` 静态类中筛：非嵌套（或普通顶层类）、拥有恰好 3 个 `is_static && !is_const` 字段，其声明类型按顺序依次为 `WorldDifficulty`、`WorldDifficulty`、`System.Nullable<WorldDifficulty>`（顺序由 `FieldInfo` 声明序确定；若 metadata 顺序不同，允许“集合恰为两个 `WorldDifficulty` 加一个 `Nullable<WorldDifficulty>`”并要求能按 getter 读取字段区分——预研已确认顺序就是 `WorldDifficulty, WorldDifficulty, Nullable<WorldDifficulty>`，按声明序精确匹配唯一即可）。
   - `selected_difficulty` 偏移取该类第一个静态字段的运行时偏移（`GameModel` 字段偏移表或 `FieldInfo` 静态偏移），`max_difficulty` 取第二个静态字段偏移；两者在 `actions.json` 中 `is_static = true`。
   - `set_difficulty`：该类上的静态方法，参数恰好 1 个且类型为 `WorldDifficulty`、返回 `Void`、且方法体内同时读取“上限字段”与“当前难度字段”并含比较跳转后调用写静态字段（或写静态字段内部主体）与读取静态 `Action<WorldDifficulty>` 委托字段候选（唯一：排除只写当前难度不读上限字段的纯 setter、以及参数为 `String` 的解析方法）。再用 `vadis`/指令解析验证其调用的内部写入目标就是 `selected_difficulty` 偏移所在静态槽（或方法内联写同一静态槽），确保不会选到只发事件不写值的包装。
8. **`SaveSystem` 相关方法与 `mythic_tier_unlocked` 等**：
   - `mythic_tier_unlocked`：`SaveSystem` 静态方法，参数恰为 `["MapData", "System.Int32"]`、返回 `"System.Boolean"`（`SaveSystem` 上该参数签名唯一）。
   - `load_map_data`：`SaveSystem` 实例方法，参数 `["System.String"]`、返回 `"MapData"`（唯一）。
   - `save_slot_record`：`SaveSystem` 实例方法，参数 `["CharacterMode", "System.Int32"]`、返回 `"SaveSlotRecord"`（唯一）。
9. **`item_by_uid`**：`Assembly-CSharp.dll` 中返回类型全名为 `"GeneratedItemData"`、参数恰 1 个且类型全名为 `"System.String"`、`is_static == true` 的方法所在静态类（预研确认全局唯一 1 个）。
10. **`EquipmentManager` 各方法与 `Inventory` 方法**：全部按 `class.name == EquipmentManager`（或 `Inventory`）+ 精确参数类型列表 + 返回类型 + `is_static` 过滤，每个 key 的签名在预研核对下类内唯一（生成器仍强制断言 `candidates.len() == 1`）。
    - `equip_black_mist_hidden` 是 1 参 `String` 返回 `Boolean` 的静态方法：为防与别的字符串静态判定冲突，额外要求方法体读取 `IsBlackMist` 字段偏移或引用黑雾揭示字段（可简单限定 `EquipmentManager` 类内即可——该类上 `(System.String) -> Boolean` 静态方法只有这一个，离线断言唯一即可）。
11. **装备与背包未混淆字段**：直接按未混淆字段名 + 类型 + 非静态非 const 在对应类查找唯一字段，从 `layout.json`/模型运行时偏移表取 `field_offset`（生成器查 `layout` 映射按字段名取，禁止用列表下标对齐）。
12. **`pc_state` 与 `gm_player_controller`**：沿用 `game_state.rs` 的 `manager_parts` 玩家链逻辑：在 `GameManager` 上找类型为 `"PlayerCombatController"` 的唯一实例字段；在 `PlayerCombatController` 类上找枚举类型字段且其枚举常量包含 `Running`、`Attacking`、`Dead` 的实例字段。`constants.player_state_dead` 从该枚举 `Dead` 常量值读取。
13. **`mythic_panel_guard`**：解析 `mythic_result_action`（`MythicCompletionUI` 实例 `(Boolean) -> Void` 且内部调 `WaveManager` `(Boolean) -> Boolean` 与自身 `Hide()` 的方法）机器码，开头第一条对 `this` 的 `cmp byte ptr [reg + disp], 0` 的 `disp` 即防重入守卫字段偏移，核对 `layout.json` 为 `Boolean`。
14. **`cloud_session_ready`**：在 `MainMenuUI` 找静态无参 `() -> Boolean` 方法，方法体读取 `CloudClient` 类引用并对三个 `Boolean` 实例字段读取做逻辑或组合（不调用弹窗提示方法）的候选（唯一）。该方法的声明类为 `MainMenuUI`（未混淆名），组件运行时只调它判断会话就绪。
15. **宿主会话就绪三布尔偏移（供 `game_state.rs` 只读采集用，不进 `actions.json` 的 `FieldKey`）**：宿主在解析 `cloud_session_ready`（`MainMenuUI` 静态 `() -> Boolean`）机器码时，收集该方法对 `CloudClient` 单例实例的 `cmp byte ptr [reg + disp], 0` 与 `movzx reg, byte ptr [reg + disp]` 读取的互不相同的 `disp` 集合；断言恰好 3 个且在 `CloudClient` 的字段布局表中全部对应非静态 `System.Boolean` 字段（三个自动属性 backing 字段）。宿主只读用这 3 个字段偏移算逻辑或得到 `cloud_session_ready`。
16. **其余共享状态字段**（`gm_game_state`、`gm_active_map`、`gm_ground_drops`、`gm_horse_carriage`、`gm_wave_manager`、`area_game_area`、`carriage_capacity`、`inventory_slots`、`inv_slot_*`、`item_*`、`gen_locked`、`save_character_mode`）：全部用未混淆字段名或 `game_state.rs`/`snapshot.rs` 已验证的类型唯一规则定位，偏移查按字段名索引的偏移映射表。`gm_wave_manager` 若 `GameManager` 上 `WaveManager` 类型字段唯一（前面 `inspect_t` 已见 `WaveManager: WaveManager` 未混淆字段）直接用未混淆名 `"WaveManager"` 查。


17. **批 3 生成器在真实 metadata v39 与反汇编复核后的规则细化（全部已实现并通过 31/8/29/13 唯一性实测）**：
    预研中部分“类内签名唯一”假设在真实模型上并不成立，实现时按反汇编证据将规则细化为以下形式（全部按结构识别，不写死混淆名、token 或偏移数值）：
    - **反汇编窗口与 `this` 判定**：方法体窗口按“下一个已知方法入口 VA 距离（若小于固定窗口上限）或固定窗口上限、遇连续 4 条 `int3` 终止”截取，**不按 `.pdata` 结束地址截断**（真实方法 `.pdata` 常只覆盖第一个展开块，按它截断会漏掉后半段调用）。`this` 基址集合由入口 `rcx` 与 `mov reg, rcx` 链得到；所有字段内存匹配排除 RIP 相对寻址与栈寻址（`rsp`/`rbp`）及带变址缩放寻址，从而自动跳过类型初始化全局布尔守卫检查与 GC 写屏障临时地址。
    - **`equip_slot_item`（`(EquipSlotId) -> ItemData` 实例在 `EquipmentManager` 上有 2 个候选）**：其中一个候选会写两个字典并间接 `call` 委托（有副作用，不可用于换装前后读槽核对）；另一个是纯字典查询。规则：先按 `EquipmentManager` 上唯一的 `Dictionary<EquipSlotId, ItemData>` 实例字段取得字典偏移 `dict_off`，再选无间接 `call`/`jmp`（`indirect_call == false` 且 `indirect_jmp == false`）且从 `this` 寄存器加载 `[this + dict_off]` 的候选（唯一）。
    - **`equip_slot_unlocked`（静态 `(EquipSlotId) -> Boolean` 有 2 个候选）**：两者对非 Minion 槽都直接返回 true；其中一个在 Minion 分支尾跳 `SlaveManager` 的带 `SlaveEquipSlot` 参数方法，另一个只读字节/长度字段不调带参 `SlaveManager` 方法。规则：排除 `targets` 中包含声明类为 `SlaveManager` 且参数列表非空的方法的候选，剩余候选唯一。
    - **`equip_black_mist_hidden`（静态 `(String) -> Boolean`）**：额外要求直接调用 `item_by_uid` 方法代码地址（`targets` 含 `item_by_uid.va`），比纯签名更严格（实测唯一）。
    - **`mythic_result_action`**：`MythicCompletionUI` 实例 `(Boolean) -> Void` 有 2 个候选（另一个是面板显隐 tween 控制方法），选 `targets` 中包含 `WaveManager` 实例 `(Boolean) -> Boolean` 方法（`fjk` 等——用结构签名 `type_name == "WaveManager"`、`params == ["System.Boolean"]`、`returns == "System.Boolean"`、`!is_static` 匹配调用目标）的候选（实测唯一）；`mythic_panel_guard` 取该方法开头第一条 `this` 上的 `Boolean` 实例字段字节比较偏移。
    - **`gm_scene_busy` 与 `cloud_requests_pending`**：“弹区域切换忙提示的静态方法”按结构识别为 `GameManager` 上静态无参 `() -> Void` 且引用字符串字面量（`literals` 非空）的方法（实测此类方法在 `GameManager` 上恰好 1 个）。`gm_scene_busy` 取调用该提示方法且其字节 `cmp byte [reg+disp],0` 落在 `GameManager` 的 `Boolean` 实例字段集合内的偏移集合大小恰为 1 的静态 `() -> Boolean` 方法（实测唯一，偏移即该唯一 `disp`）。`cloud_requests_pending` 取 `types` 含 `CloudClient`、含 `Setg` 指令且不调用上述弹提示方法的静态 `() -> Boolean` 方法（实测唯一）。
    - **`cloud_pending` 宿主计数偏移**：在上述 `cloud_requests_pending` 方法体内找 `cmp dword [reg+disp], 0`（`dword_cmp0`）且其后最多 5 条指令内出现 `Mnemonic::Setg` 的 `disp`，要求 `disp` 对应 `CloudClient` 的 `System.Int32` 实例字段，断言唯一（实测恰好 1 个偏移）。
    - **`cancel_portal`**：除“写 `portal_casting` 为 0（`xor r,r` 清零寄存器写入与立即数 0 写入都要识别）并把 `TownData`/`MapData`/`FishingMapData` 三个实例字段同时写为 0（按 4/8 字节宽写入常量 0 统计）”外，候选还须是**纯取消清理**：`targets` 中不含任何 `GameManager` 的 `Void` 方法（排除多分支落地方法里同时调用底层入图 `(MapData) -> Void` 或弹提示 `Void` 方法的分支）且不含名为 `StartCoroutine` 的方法调用。加这两条后实测恰好 1 个候选（另一个清同样字段的大方法是多分支落地/协程路径体，被 `calls_gm_void` 排除）。
    - **`wm_mythic_target_tier`**：从 `enter_mythic_map`（先识别 `mythic_tier_unlocked` 静态 `(MapData, Int32) -> Boolean` 方法，再取 `GameManager` 实例 `(MapData, Int32) -> Void` 且调用该方法者）机器码中，找到加载 `gm_wave_manager` 引用字段（`mov reg, [this + wave_off]`）的位置，扫描其后直到第一次调用 `GameManager` 实例 `(MapData) -> Void` 底层方法（`Call NearBranch` 目标属于该类 `(MapData) -> Void` 集合）为止的所有 32 位内存写寄存器存储（`mem_bytes == 4`），其 `disp` 落在 `WaveManager` 的 `System.Int32` 实例字段偏移集合内，去重后断言恰好 1 个偏移（实测唯一，且夹在 `1` 与 `100` 的钳制比较之间）。
    - **`set_difficulty`**：难度静态持有类要求非嵌套、非泛型、非枚举/接口/值类型且属于游戏脚本程序集，非 const 静态字段恰好 3 个且声明序类型依次为 `WorldDifficulty`、`WorldDifficulty`、`System.Nullable<WorldDifficulty>`、偏移严格递增（实测唯一，`selected_difficulty` 为偏移 0、`max_difficulty` 为偏移 4）。`set_difficulty` 取该类上静态 `(WorldDifficulty) -> Void` 方法中：含 `Cmp` 比较 `[reg + max_off]`（32 位内存作 op1）与 `[reg + sel_off]`、含间接尾跳 `jmp reg`（广播 `Action<WorldDifficulty>` 委托），且其某个直接 `call` 目标（无独立元数据 MethodInfo 入口的内部写入体也可直接解码机器码）在首个 `ret` 之前含 `selected_off` 处的 32 位写入且引用难度持有类类型信息者（实测唯一；纯 setter 因无比较与委托尾跳被排除，且内部写入体是调用目标而非本方法内联）。
    - **`revive_restart` 与 `death_return_town`**：两者在 `GameManager` 上同为实例 `() -> Void`，不直接靠签名猜。改用 `DeathUI` 未混淆按钮字段锚定：先按字段名 `ReviveButton` 与 `BackToTownButton` 各自唯一取得两个字段偏移（断言两偏移不同）；在 `DeathUI` 方法中找 `method_refs`（经 `MethodDef` 方法引用槽解析出的代码 VA）指向 `DeathUI` 自身 `() -> Void` 实例方法的数量 ≥ 2 的绑定方法（断言唯一）；对每个按钮字段，在其第一条从 `this` 加载 `[this + btn_off]` 的指令之后、到下一次调用名为 `AddListener` 的已知方法之前取最后一个指向 `DeathUI` 实例 `() -> Void` 方法的 `mref` 目标作为按钮回调（回调方法候选须唯一）；再取该回调方法直接 `jmp` 尾跳目标中属于 `GameManager` 实例 `() -> Void` 的方法（断言唯一）。`ReviveButton` 对应 `revive_restart`，`BackToTownButton` 对应 `death_return_town`；断言两结果代码 VA 不同（实测 `revive_restart` 内部检查神话图与 `map_entry_ok` 不满足则尾跳回 `death_return_town` 并启动重开协程，`death_return_town` 启动回城恢复协程，与第 5.4 节行为说明完全一致）。
    - **`map_type` 字段类型**：`MapData` 上未混淆字段名 `MapType` 的字段声明类型在模型与运行时是 `CombatMapType` 枚举，因此 `value_type` 写 `CombatMapType`（统一取 `model.runtime_type_name_by_index(field.type_index)`），组件 `field_type_name` 比对才能逐字相等。
    - **`pc_state` 常量来源**：`pc_state` 取 `PlayerCombatController` 上枚举常量同时含 `Running`、`Attacking`、`Dead` 的唯一枚举实例字段（模型格式化类型名为 `PlayerState`），`constants.player_state_dead` 取该枚举类型 `Dead` 常量值。

---

18. **原生自动推进模式条目识别（D-036，第 32/33 方法与第 9 单例）**：
    - 枚举类：在 `Assembly-CSharp.dll` 非嵌套枚举中按未混淆名 `AutoRunMode` 定位唯一候选，并核对 `view.enum_constants` 同时含 `Off=0`、`Rerun=1`、`NextStage=2` 三个成员及精确数值，否则报 `Constant`。
    - 单例类：`SettingsManager`（`find_class` 唯一非嵌套类，`build_singletons` 复用自类型静态字段规则定位其静态单例字段，生成 `settings_manager`）。
    - `get_auto_run`：在 `SettingsManager` 类内实例方法 `() -> AutoRunMode`（参数列表为空、返回运行时类型名 `"AutoRunMode"`、非静态），类内候选唯一。
    - `set_auto_run`：在同一 `SettingsManager` 类内实例方法 `(AutoRunMode) -> System.Void`（首参 `"AutoRunMode"` 非引用类型槽，返回 `"System.Void"`、非静态），类内候选唯一。
    - 两个方法的 `ManagedMethodMode` 均为 `Singleton`，`singleton_key()` 自动映射到 `SingletonKey::SettingsManager`，`receiver.class` 与声明类一致、`static_field` 取该单例的自类型静态字段；`ArmManaged` 按既有 33 方法/9 单例全量解析与摘要/签名/引用属性校验。真实 metadata v39 实测 33/9/29/13 全部唯一识别且载荷编码满足 4 KiB 以上余量。

## 6. `deskrawl-game` 宿主只读采集扩展（不调用任何游戏函数）

所有新增字段都由宿主进程外部只读内存完成（`PROCESS_VM_READ`），绝不通过宿主调 IL2CPP 方法；字段定位沿用与生成器一致的结构规则，失败写入 `GameStatus.issues` 而不影响既有字段读取。

### 6.1 `GameStatus` 新增字段与 `carriage_items` 修正

在 `crates/deskrawl-game/src/game_state.rs` 的 `GameStatus` 增加（均带 `Option` 以兼容解析失败）：

| 字段名（Rust / JSON） | 类型 | 读取规则 |
| --- | --- | --- |
| `active_map_key` | `Option<String>` | 读 `GameManager.ActiveMap` 引用，非空时按已验证的 `m_CachedPtr` SSO 布局读地图资产名（M12a/M12b 同款方法），非空且匹配资产名集合校验后填入 |
| `portal_casting` | `Option<bool>` | `TownPortalSystem` 单例 → `portal_casting` 布尔字段（`() -> Boolean` getter 返回字段定位） |
| `scene_switch_busy` | `Option<bool>` | `GameManager` 单例 → `gm_scene_busy` 布尔字段（第 5 节偏移规则），只读字节，不调用弹提示的静态方法 |
| `cloud_pending` | `Option<bool>` | `SaveSystem.CharacterMode` == `Online` 且 `CloudClient` 单例待处理计数 `Int32` 字段 `> 0`（本地模式恒为 `Some(false)`；结构定位用“云请求未决静态方法”里读取的计数偏移，与预研一致） |
| `selected_difficulty` | `Option<String>` | 读难度静态持有类第 0 个静态 `WorldDifficulty` 字段整数值，按 `enum_constants` 反查常量名 |
| `max_difficulty` | `Option<String>` | 读第 1 个静态 `WorldDifficulty` 字段并反查常量名（供跨难度推进与 UI 显示上限） |
| `mythic_target_tier` | `Option<i32>` | `GameManager.WaveManager` 字段 → `WaveManager` 的 `wm_mythic_target_tier` 偏移读 `i32` |
| `cloud_session_ready` | `Option<bool>` | `CloudClient` 单例非空且三个会话就绪布尔字段（按第 5 节第 15 条提取的 3 个布尔偏移）任一非零时为 `true`，三者全零为 `false`；单例或字段偏移不可读为 `None` |
| `map_completion_shown` | `Option<bool>` | 读 `CombatMapCompletionUI` 上唯一的静态非 const `Boolean` 字段（静态 getter `() -> Boolean` 所返回的那个 backing 字段，与现有 `read_completion` 逻辑同构），非 `0` 即 true |

**`carriage_items` 修正**：`game_state.rs` 的 `Carriage` 不再收集全部 `List<LootDrop>` 字段求和，改为只定位并读取 `carriage_cargo_list` 对应的单一真实载货列表 `_size`（用第 5.2 节第 3 条规则在离线模型定位偏移并放入 `Layouts`/辅助布局描述），`capacity` 仍读未混淆 `Capacity`。同步更新 `game_state.rs` 单元测试与 `GameStatus` 序列化快照测试（新增字段为可选值，不破坏旧 JSON 消费方）。

另外为组件的 `ManagedFieldRead` 与宿主复用，把 `portal_casting`、`gm_scene_busy`、`cloud_pending` 计数等字段偏移识别函数放在 `deskrawl-game` 内非公开共享模块（如 `game_state.rs` 或 `auxiliary.rs` 新辅助函数），供 `managed_entries.rs` 与 `game_state.rs` 共同调用，避免两套规则各写一份漂移。

### 6.2 世界首领配额与地图候选只读结构

新增公开结构体（放在 `farm.rs` 或新 `map_target.rs` 模块，`#[derive(Debug, Clone, PartialEq, Serialize)]`）：

```rust
pub struct MapCandidate {
    pub map_id: String,                       // Unity 资产名（非 None 的有效地图名）
    pub map_type: String,                     // CombatMapType 常量名（解析失败回退数字字符串）
    pub prereq_exact: bool,                   // 当前难度前置完成
    pub is_unavailable: bool,
    pub is_locked_in_demo: bool,
    pub material_ok: bool,                    // 当前难度入场材料满足
    pub mythic_min_diff_ok: bool,
    pub mythic_max_unlocked_tier: Option<i32>,
    pub enemy_min_level: i32,
    pub enemy_max_level: i32,
    pub world_boss_used: Option<i32>,         // WorldBoss 地图填充（其余 None）
    pub world_boss_daily_limit: Option<i32>,  // 常量 DailyLimit（如 100）
    pub world_boss_day: Option<i64>,          // WorldBossEntryState.day
}
```

- `GameConnection` 新增 `pub fn map_candidates(&mut self) -> Result<Vec<MapCandidate>, GameError>`：复用 `farm_sample` 内部已定位好的 `MapData` 列表（`FarmMapSample` 列表转换 + 读取 `SaveContainer.WorldBossEntries` 的 `day`/`used` 与常量 `DailyLimit`；若 `farm_sample` 已经遍历全部地图，可内部复用其地图样本生成函数避免重复加载模型）。`world_boss` 剩余次数不在宿主调函数计算，宿主只给 `used/day/day_limit`，组件入场前由原生 `map_entry_ok`（内部调世界首领剩余次数判定方法确认剩余次数大于 0）做精确门禁。
- 宿主难度与连接状态已由 `GameStatus` 提供；宿主当前已穿戴装备由已有 `GameConnection::character_equipment()` 提供（`CharacterEquipment` 含 `hero_class` 与 `slots: Vec<EquippedSlot>`）。

---

## 7. `deskrawl-managed` 纯逻辑与托管编排

### 7.1 `ManagedSettings` 扩展（`config/managed.json` 仍为 schema 1，嵌套字段全部 `#[serde(default)]`）

在 `ManagedSettings` 增加一个嵌套字段（不改动已有 6 个字段）：

```rust
#[serde(default)]
pub deep: DeepSettings,
```

`DeepSettings` 结构（`#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]`、`#[serde(default, deny_unknown_fields)]`，全部字段 `Default` 安全）：

| 字段（snake_case JSON） | Rust 类型 | 默认值 | 范围/约束（`validate` 校验） |
| --- | --- | --- | --- |
| `enabled` | `bool` | `false` | 为 false 时 `Machine` 行为与 M10b/M11b 完全一致（走原有状态机路径） |
| `strategy` | `FarmStrategy`（`single_map/dual_map/push_map/cross_difficulty`） | `SingleMap` | 枚举；`single_map`/`dual_map`/`cross_difficulty` 要求 `primary_map_id` 非空；`dual_map` 额外要求 `secondary_map_id` 非空且 != `primary_map_id`；地图 ID 非空时必须匹配 `^[A-Za-z0-9_-]{1,64}$` |
| `primary_map_id` | `String` | `""` | `""` 或匹配 `^[A-Za-z0-9_-]{1,64}$`（`push_map` 可为空表示从当前图开始推） |
| `secondary_map_id` | `String` | `""` | 同上 |
| `target_difficulty` | `Option<String>` | `None` | 非空时必须是 1..=64 字符串；仅 `cross_difficulty` 使用（其余策略配置了也无害但不切难度） |
| `runs_per_difficulty` | `u32` | `1` | `1..=1000`：跨难度推进在当前难度完成指定图多少局后尝试切下一难度 |
| `priority` | `FarmPriority`（`none/world_boss_first/mythic_first`） | `None` | 世界首领或神话裂隙优先模式（优先条件不满足时回退到基础策略，冷却后重试） |
| `world_boss_map_id` | `String` | `""` | `""`（自动选 `MapType == "WorldBoss"` 的候选图）或合法地图 ID |
| `mythic_map_id` | `String` | `""` | `""`（自动选 `MapType == "Mythic"` 的候选图）或合法地图 ID |
| `mythic_start_tier` | `u32` | `1` | `1..=100`：神话优先或 `primary_map_id` 指向神话图时的入图起始层数 |
| `mythic_max_tier` | `u32` | `1` | `1..=100` 且 `>= mythic_start_tier`：自动跨层上限；超过已解锁最高层时停在已解锁最高层刷取 |
| `mythic_town_every_runs` | `u32` | `5` | `0..=1000`（`0` = 神话连续重刷不主动回城整理；默认 `5` 表示连续神话结算推进满 5 次后回城整理一次再进神话层，防满仓） |
| `death_policy` | `DeathPolicy`（`revive_in_place/retreat_town/revive_then_town`） | `ReviveThenTown` | `revive_then_town` 表示首次死亡原地复活，单图死亡次数达 `max_deaths_per_map` 后回城恢复并整理/暂停；`retreat_town` 表示死亡一律回城恢复 |
| `max_deaths_per_map` | `u32` | `3` | `1..=20` |
| `map_timeout_minutes` | `u32` | `15` | `0..=720`（`0` 关闭单图超时回退） |
| `wave_stall_seconds` | `u32` | `180` | `0`（关闭停滞检测）或 `30..=3600` |
| `return_town_timeout_seconds` | `u32` | `30` | `5..=300` |
| `stabilize_samples` | `u32` | `2` | `2..=5`（相邻稳定采样间隔至少 `500`ms） |
| `pickup_ground` | `bool` | `true` | 回城整理阶段是否执行地面拾取 |
| `pickup_in_field` | `bool` | `false` | 刷图场中是否在地面掉落数超阈值时先原地拾取一次 |
| `field_pickup_threshold` | `u32` | `10` | `1..=500` |
| `field_pickup_max_rounds` | `u32` | `4` | `1..=16`：一次场中拾取最多连续调用 `PickupGround` 的次数上限（防止场中陷在拾取循环不推进） |
| `carriage_collect` | `bool` | `true` | 回城整理阶段是否执行马车收取 |
| `auto_open_chests` | `bool` | `false` | 回城整理阶段是否执行单步开箱循环（默认关） |
| `max_chests_per_trip` | `u32` | `20` | `1..=200` |
| `chest_interval_ms` | `u64` | `800` | `200..=5000` |
| `max_chest_failures` | `u32` | `5` | `1..=50`：开箱连续 `CooldownOrNotReady` 超阈值暂停开箱阶段并继续后续整理或记录原因 |
| `equip_upgrade` | `EquipUpgradeSettings` | 默认关闭 | 嵌套结构见下 |
| `disposition` | `DispositionSettings` | 默认未启用 | 嵌套结构见下 |
| `stop_after_return_town` | `bool` | `false` | 开启或用户点了“回城整理后停止”时，达到本轮/本次回城整理后进入 `Stopped`（不自动再进图） |
| `auto_reconnect` | `bool` | `false` | 默认关闭；开启时必须显式配置 `reconnect_mode` 与 `reconnect_slot_index` |
| `reconnect_mode` | `Option<String>` | `None` | 开启时只能是 `Some("Local")` 或 `Some("Online")`（精确大小写常量名） |
| `reconnect_slot_index` | `Option<u32>` | `None` | 开启时必须 `Some(v)` 且 `v < 16`（组件另校验槽位记录存在） |
| `max_reconnect_attempts` | `u32` | `5` | `1..=20` |
| `reconnect_base_delay_seconds` | `u32` | `5` | `5..=120` |

`EquipUpgradeSettings`（`#[serde(default, deny_unknown_fields)]`，全部 `Default`）：

| 字段 | 类型 | 默认值 | 约束 |
| --- | --- | --- | --- |
| `enabled` | `bool` | `false` | 默认不自动换装 |
| `min_power_gain` | `f64` | `1.0` | 有限浮点且 `0.0..=100_000.0`（严格 `delta >= min_power_gain` 才换；空槽当前战力按 0 计） |
| `skip_slots` | `Vec<String>` | `[]` | 元素长度 1..=64 无 NUL、去重后长度不变；元素为 `EquipSlotId` 常量名（`validate_with_catalog` 用 `EnumKind` 对应 `EquipSlotId` 枚举常量表核对——若 `EnumCatalog` 没有 `EquipSlotId` 枚举变体，用 `deskrawl-game` 提供的常量名集合传入校验，见 7.2 说明） |
| `legendary_classes` | `Vec<String>` | `[]` | 暗金职业过滤：`HeroClass` 常量名列表（如 `["Barbarian","Mage"]`），非空时暗金（`ItemRarity == Legendary`）候选要求 `item.class_mask` 与该列表解析出的掩码之积按位与非零；空列表表示不做额外暗金职业白名单过滤（仍由原生职业适用方法把关） |
| `require_counted_affixes` | `bool` | `true` | true 时候选或当前装备词条 `uncounted > 0` 就跳过该候选（防止参考分漏算稀有词条误降级） |

`DispositionSettings`（`#[serde(default, deny_unknown_fields)]`）：

| 字段 | 类型 | 默认值 | 约束 |
| --- | --- | --- | --- |
| `enabled` | `bool` | `false` | false 时背包批量整理沿用现有 `settings.action` + `make_plan` 逻辑（100% 兼容 M10b 测试） |
| `common` / `uncommon` / `rare` / `legendary` / `divine` | `DispositionAction`（`keep/sell/salvage/deposit`） | `Keep` | `divine` 只允许 `Keep` 或 `Deposit`（`validate` 直接拒绝 `divine: sell` 和 `divine: salvage`，即使绕过也有 `hard_protection_reason` 二次拦截） |
| `overflow_policy` | `OverflowPolicy`（`pause/deposit_only`） | `Pause` | 满仓时的策略：`pause`（暂停托管并提示用户清理背包/仓库）；`deposit_only`（背包/仓库满时仅执行 `deposit` 去向与无损入库尝试，暂停所有 `sell`/`salvage` 去向并暂停托管或等待——定案：`deposit_only` 在当前批次遇到满仓信号时只允许完成 `deposit` 桶，然后**暂停托管**提示用户入库后手动继续，绝不继续卖/分解） |

`validate_with_catalog(&self, catalog: &EnumCatalog, equip_slot_names: &[String], hero_class_names: &[(String, i64)]) -> Result<(), Vec<String>>`：
- 纯字符串与枚举类型校验：`target_difficulty`（非 None 时）必须在 `WorldDifficulty` 常量表中存在（通过 `catalog.value_of(EnumKind 对应难度枚举, name)` ——若 `EnumKind` 无 `WorldDifficulty`，使用调用方从 `deskrawl-game` 读出的 `WorldDifficulty` `(名称, 值)` 列表传入）；`equip_slot_id` 相关校验同理。为保持简单且不强改 `deskrawl-core::EnumKind` 枚举，定义参数为 `enums: &GameEnumTables`（`deskrawl-managed` 内新结构 `{ world_difficulty: Vec<(String,i64)>, equip_slot_id: Vec<(String,i64)>, hero_class: Vec<(String,i64)> }`，由 `deskrawl-game` 的 `EnumCatalog`/`enum_constants` 数据在 `Observation` 里一并提供 `enum_tables` 字段；`SimBackend` 直接构造同名测试表）。
- `auto_reconnect == true` 时强制检查 `reconnect_mode` 与 `reconnect_slot_index` 非空合法，以及 `reconnect_mode == Some("Online")` 时要求宿主 `writes.allow_online`（运行期门禁检查，设置保存时也检查并给出中文错误）。

### 7.2 `Observation`、`ManagedBackend` 与纯规划输入扩展

- `Observation` 新增带默认值的字段（为不破坏现有测试里 `Observation { ... }` 结构字面量——Rust 结构体加字段会要求所有构造点更新：**实现时同步更新 `sim.rs` 与测试构造点，用 `Default` 或辅助构造器减少重复代码**，所有字段类型清晰）：
  - `equipment: Option<deskrawl_game::CharacterEquipment>`（当前已穿戴装备与 `hero_class`，离线模拟直接给固定构造的 `CharacterEquipment`；为避免测试构造 `CharacterEquipment` 繁琐，在 `Observation` 里改用自定义轻量纯数据 `EquippedSummary { pub slots: Vec<EquippedSummarySlot>, pub hero_class: Option<i32> }`，其中 `EquippedSummarySlot { pub slot_value: i32, pub slot_name: String, pub uid: Option<String>, pub affixes: Vec<Affix> }` ——**推荐此轻量结构**：`deskrawl-managed` 不依赖 `deskrawl-game::CharacterEquipment` 的嵌套类型构造细节，`deskrawl-app` 从 `character_equipment()` 转换填充，测试直接几行构造）。
  - `maps: Vec<MapCandidateLite>`（`MapCandidate` 的镜像纯数据，字段与 6.2 相同，避免后端 `observe` 错误类型复杂化；默认空数组）。
  - `world_difficulties: Vec<(String, i64)>`（`WorldDifficulty` 常量名 → 数值，按值升序排序；宿主从 `enum_constants` 填，模拟器填 `Normal/Nightmare/Inferno1`）。
  - `equip_slot_ids: Vec<(String, i64)>`（`EquipSlotId` 常量名 → 数值，宿主从 `enum_constants` 填）。
  - `hero_classes: Vec<(String, i64)>`（`HeroClass` 常量名 → 掩码值，宿主从 `enum_constants` 填，排除 `None` 或包含均可由解析逻辑过滤）。
  - `character_mode` 信息从 `obs.save`（`SaveState`）读取（已有）。
- `ManagedBackend` 新增（**全部带默认实现，现有外部/测试实现无需改动即可编译**）：

```rust
/// 投递一次 M13 原生单步动作并等待组件响应（仅宿主进程内调用游戏函数，D-022/D-020）。
fn perform_native(&mut self, request: &NativeRequest) -> Result<NativeResult, ManagedError> {
    let _ = request;
    Err(ManagedError::ExecutorUnavailable)
}

/// 宿主只读读取已穿戴装备摘要（默认 None，不支持自动换装的模拟后端可不实现）。
fn equipment_summary(&mut self) -> Result<Option<EquippedSummary>, ManagedError> {
    Ok(None)
}
```

`NativeAction`（`deskrawl-managed` 领域枚举，`Serialize/Deserialize` snake_case）与协议映射（映射代码在 `deskrawl-app`）：

| `NativeAction` 变体与字段 | 对应 `exec_proto::Command` | 说明 |
| --- | --- | --- |
| `PickupGround { max_pickups: u32 }` | `Command::PickupGround` | 分批地面拾取 |
| `CarriageCollect { max_collect: u32 }` | `Command::CarriageCollect` | 马车收取 |
| `OpenNextChest { min_slot_plus_one: u32 }` | `Command::OpenNextChest` | 单步开 1 箱 |
| `ReturnTown { cancel: bool }` | `Command::ReturnTown { mode: u32::from(cancel) }` | 正常回城或取消读条 |
| `EnterMap { map_id: String, mythic_tier: u32, require_town: bool }` | `Command::EnterMap` | 普通或神话入图 |
| `SetDifficulty { difficulty: u32 }` | `Command::SetDifficulty` | 切难度 |
| `EquipItem { equip_slot_id: u32, src_index: u32 }` | `Command::EquipItem` | 单件换装 |
| `MythicAdvance { next_tier: bool }` | `Command::MythicAdvance` | 神话重刷或下一层 |
| `RecoverDeath { retreat: bool }` | `Command::RecoverDeath` | 原地复活或死亡回城 |
| `ReconnectSlot { mode: i32, slot_index: u32 }` | `Command::ReconnectSlot { mode: mode as u32, slot_index }` | 指定模式与槽位加载进游戏 |
| `SetAutoRunMode { mode: u32 }` | `Command::SetAutoRun { mode }`（`CommandKind::SetAutoRun = 19`，`mode <= 2`，编码在 `p0`） | 设置游戏原生自动推进模式（0=Off、1=Rerun、2=NextStage） |

`SetAutoRun { mode }` 组件原语（kind 19）：要求 `mode <= 2`（否则 `Refused(UnknownCommand)`）且 `game_state == Playing`、存档不忙；读 `get_auto_run` 若已等于目标值返回 `NoOp`（`returned=(mode,0)`）；否则调 `set_auto_run`（`[Arg::Int32(mode)]`，`ReturnKind::Void`）并回读 `get_auto_run`，一致返回 `Ok`（`returned=(mode,1)`），不一致返回 `Failed(NativeRejected)`。`arm.rs` 的 `is_value_param_type` 同步加入 `"AutoRunMode"`（枚举按 4 字节值类型参数处理）。

深度托管状态机集成（`DeepMachine`）：`DeepRuntime` 新增 `auto_run_suppressed: bool`（默认 `false`，`Paused` 恢复运行时重置为 `false` 强制重新核对）。在 `EnteringMap` 首次准备投递 `EnterMap` 前、以及 `InCombat` 处于 `Playing`+`Combat` 且未在读条时，若 `!auto_run_suppressed` 则经统一安全门 `dispatch_once` 投递一次 `SetAutoRunMode { mode: 0 }`（组件内已完成写后回读，故不占用跨帧 `pending_native` 槽）；`Ok`/`NoOp` 置 `auto_run_suppressed = true` 并写说明日志，本地安全门拒绝或原生写入失败则立即 `pause`（中文原因说明关闭自动推进失败），**绝不带着开启中的原生自动推进进入刷图**。回城本身另由组件 `ReturnTown` 内置压制双保险兜底。

`NativeRequest` 字段：`action: NativeAction`、`request_id: String`（执行回执/幂等标识）、`expected_signature: Option<u64>`（`None` 或 `Some(0)` 传协议 `expected_signature = 0`，否则传值）、`kind_label: String`（回执与日志可读名，如 `"回城"`、`"拾取地面"`）。

`NativeResult` 字段（镜像 `BulkResult` 以便复用展示与回执逻辑）：
- `outcome: BulkOutcome`（直接复用现有 `BulkOutcome` 六值：`Ok/NoOp/NotStarted/Failed/Unknown/Refused`——语义完全吻合，省得再造同义枚举）；
- `returned: Option<(i32, i32)>`（组件 `returned_a`/`returned_b`）；
- `before_signature: Option<String>`、`after_signature: Option<String>`（十六进制或十进制字符串，与 `BulkResult` 字符串格式一致）；
- `exception: Option<String>`、`detail: Option<String>`（中文说明/拒绝原因）、`receipt: String`（回执编号）；
- `partial_equip: bool`（默认 `false`：当 `EquipItem` 返回 `FailureReason::PartialEquip` 或非 `Ok` 且 `returned_b` 属于 `3..=5` 时置 `true`；状态机见到 `true` 立即暂停人工检查，绝不重试）。

### 7.3 原生回执（应用层 `NativeReceipt`）

新增 `NativeReceipt`（`crates/deskrawl-app/src/executor.rs`），持久化用 `store.write_receipt(&id, &receipt.to_value())`（与 `ExecReceipt` 同一存储目录，前端“回执”页可按 `kind` 区分展示）：

- 字段：`schema: 1`、`id`（复用 `new_round_id` 同格式唯一 ID）、`kind: "executor_native"`（区别于 `"executor"` 批量回执，绝不计入 M7 `applied_before` 统计）、`source: "executor"`、`action: String`（`NativeAction` snake_case 标签，如 `"enter_map"`）、`summary: String`（中文摘要，如“进入关卡（普通）”——不含内存地址/偏移）、`round_id: Option<String>`、`mode: BulkMode`（`Apply`/`DryRun`/`Test`）、`backup: Option<ExecBackupInfo>`（每次需要备份的动作前 `store.backup_game_saves` 的结果；备份失败则动作不发起，回执记 `outcome = Refused/NotStarted` 与备份失败原因）、`before_signature`/`after_signature: Option<String>`、`returned: Option<(i32, i32)>`、`outcome: BulkOutcome`、`exception: Option<String>`、`detail: Option<String>`、`check_game: bool`（`outcome == Unknown` 或 `PartialEquip` 时为 true）、`started_at`/`finished_at`（UTC RFC 3339）、`allow_online: bool`。
- 备份频率（D-016）：
  - **单次回执对应单次原生写入**（`PickupGround`、`CarriageCollect`、`OpenNextChest`、`EnterMap`、`SetDifficulty`、`EquipItem`、`MythicAdvance`、`RecoverDeath`、`ReconnectSlot` 每次非预演投递都写一条 `NativeReceipt`）。
  - 存档目录完整备份 `store.backup_game_saves(&dirs, &context)`：对每一次 `perform_native(Apply)` 真实写入调用前**都先完整备份存档目录**（存档目录通常不大，且 1 步 1 备份最严格符合 D-016“每次真实写入前先完整备份”）。若后续实测备份 I/O 耗时影响场中拾取节奏，允许在配置或实机验收规范里把连续场中拾取合并为同一组备份，但首版规范**从严定死：每次 `Apply` 投递前都完整备份存档目录**，备份上下文 JSON 写 `{ "kind": "m13_native", "action": ..., "request_id": ... }`；备份失败立即返回未执行并暂停托管，绝不跳过备份强写。
  - 纯只读门禁拒绝（未通过第 0.3 节总安全门）不写 `Apply` 回执（只写状态日志或 `DryRun` 预演记录），避免刷爆回执目录。

### 7.4 纯规划函数（全部无副作用、可独立穷举测试，放在 `deskrawl-managed/src/deep/` 或 `deep.rs`）

#### A. 自动换装规划 `plan_equip_upgrades(...) -> Vec<EquipCandidate>`

输入：`inventory: &Container`（背包快照）、`equipped: &EquippedSummary`（当前穿戴）、`settings: &EquipUpgradeSettings`、`catalog: &EnumCatalog`、`equip_slot_ids: &[(String, i64)]`、`hero_classes: &[(String, i64)]`（用于 `legendary_classes` 名称转掩码）。

输出：`Vec<EquipCandidate>`，每个候选含 `{ src_index: u32, equip_slot_id: u32, equip_slot_name: String, delta: f64, uid_digest: Option<String> }`，按 `(delta 降序, src_index 升序)` 排序。

过滤与映射规则（**逐条严格实现**）：

1. 槽位映射：`slot.equip_slot`（`ItemDef.equip_slot`，类型 `EquipSlotType` 数值）转候选 `EquipSlotId`：
   - 优先用背包格 `Slot` 或 `ItemDef` 上的部位类型映射：`EquipSlotType` → `EquipSlotId` 映射表——`Weapon→Weapon`、`Helm→Helm`、`Chest→Chest`、`Pants→Pants`、`Boots→Boots`、`Belt→Belt`、`Ring→[Ring1, Ring2]`（双候选槽位，两个槽分别评分取 `delta` 最大的合法槽；若平局优先 `Ring1`）、`Necklace→Necklace`、`Shoulder→Shoulder`、`Gloves→Gloves`、`Back→Back`、`Minion→Minion`、`None`/未知 → 跳过该物品。注意 `EquipSlotId` 与 `EquipSlotType` 数值顺序不同，映射表用**常量名字符串或显式枚举常量值映射**，绝不数值强转。
2. 跳过条件（任一命中即跳过该物品）：
   - `slot.is_locked()`（背包格锁定）或 `slot.issues` 非空或 `slot.item.is_none()`；
   - `InstanceState` 非 `Present`（无实例或 `Missing`，装备必须有实例才能算词条战力）；
   - 物品类型不是 `Equipment`（用 `catalog` 查 `ItemType` 常量名 `"Equipment"`，未鉴定 `RandomEquipment` 一律跳过）；
   - 实例品质 `rarity` 经 `catalog` 常量名等于 `"Divine"`（或 `item.base_rarity` 为 Divine 的保守双查——任一显示 Divine 都跳过；**严格排除神圣装备**）；
   - 槽位名在 `settings.skip_slots` 中（双戒指候选时，被跳过的 `Ring1` 直接排除，`Ring2` 未跳过仍可评估）；
   - 若实例品质常量为 `"Legendary"`（暗金）且 `legendary_classes` 非空：`item.class_mask` 与 `legendary_classes` 解析出的 `HeroClass` 掩码按位或值 `(item.class_mask & class_mask_union) == 0` 则跳过；
   - 当前英雄职业过滤（预检）：若 `equipped.hero_class` 为 `Some(hc)` 且 `item.class_mask & hc == 0` 则跳过（原生职业适配检查也会核对，宿主先筛一遍减少投递失败）；
   - 词条完整度：`settings.require_counted_affixes` 为 true 时，若 `score_affixes(&candidate_affixes, catalog).uncounted > 0` 或当前穿戴存在且其词条 `uncounted > 0` 则跳过；
   - 最小提升门槛：当前槽穿戴词条（从 `equipped.slots` 找 `slot_value == equip_slot_id` 的槽，取其 `uid` 在背包/实例或 `EquippedSummarySlot.affixes` 中记录的词条；空槽 `affixes` 为空 → `PowerScore::default()` 总分 0）与候选词条调用 `deskrawl_core::compare_affixes(current, candidate, catalog)`，只有 `cmp.delta.is_finite() && cmp.delta >= settings.min_power_gain`（且 `min_power_gain >= 0` 时要求 `cmp.delta > 0.0 || settings.min_power_gain > 0.0`——**明确写死规则：`delta >= min_power_gain` 且 `delta > 0.0`**，防止 `min_power_gain = 0` 时拿完全同分装备反复互换死循环！）才入选。
3. 去重与防震荡：
   - 同一 `src_index` 只保留其所有可穿目标槽中 `delta` 最大的一个候选；
   - 同一目标 `equip_slot_id` 只保留 `delta` 最大的一件候选（换装列表一次规划不重复抢同一槽位）；
   - 状态机在 `TownNativePrep` 换装阶段按队列逐个投递，每次投递前重读背包格 `slot` 的 `uid_digest` 与当前槽位穿戴是否仍与计划时一致（不一致则丢弃该候选重新规划）；每次换装成功后立即检查剩余队列中依赖已换走物品（旧装回到背包后的新下标变化）——**换装会导致旧装落回背包（占用刚清出的源格，所以源格索引仍指向刚换下的旧装）**，队列里后续其他候选的 `src_index` 若等于本次源格，它现在装的是旧装备（uid 不匹配）→ `uid_digest` 校验会安全跳过它；一次换装阶段内候选 `src_index` 互不相同（来自规划时的不同源格），执行完一件后把下一件候选的 `src_index` 用 `uid_digest` 在最新背包中**重新定位**（不按旧下标死搬，先按 `uid_digest` 找当前所在背包格下标，找不到则跳过该候选——这个按 `uid_digest` 重定位规则彻底消除清格回填导致的下标漂移！写死进规范）。

#### B. 未命中按品质分桶规划 `make_disposition_plan(...) -> Result<Plan, String>`

复用 `plan.rs` 的 `Plan`/`LockStep`/`ItemRef`/`StepOutcome` 结构（`Plan` 的 `action` 填本桶 `BulkAction`，`rarity` 在 `Salvage` 桶填品质常量名、`Sell`/`Deposit` 桶为 `None`），但在 `deep.rs` 写独立的纯函数构造（不改 `make_plan` 原有函数签名与逻辑）：

- 输入：`obs: &Observation`、`action: BulkAction`（`Sell`/`Salvage`/`Deposit`）、`bucket_rarity: &str`（`Common`/`Uncommon`/`Rare`/`Legendary`/`Divine` 常量名）、`capacity: usize`（分桶内部锁定容量上限常量 `DEEP_BUCKET_MAX_LOCKS = 500`）。
- 品质数值：用 `EnumKind::Rarity` `catalog.value_of(EnumKind::Rarity, bucket_rarity)` 解析（现有 `plan.rs` 已这样解析分解品质）。
- 对背包每个格子 `slot` 与规则判定 `preview`（同 `make_plan` 用 `obs.rules.compile` + `preview(snapshot, ...)`）：
  - 判断“是否本桶目标装备”：`is_bucket = def 的 ItemCategory 属于 Equipment（用 ItemCategory::from_item_type_name 或物品目录 category，与 protection.rs 同款判定），且实例品质值 == bucket_rarity_val，且 preview.outcome == Outcome::NoMatch`（只处理**未命中保留规则**的装备！`Match`/`Unknown` 一律不处置）。若 `action == Salvage` 且物品非装备或品质 != 桶品质，`is_bucket = false`。
  - 本桶 `keeper`（要保留并锁定的集合）判定（确保出售/分解/存入批量命令碰不到任何非本桶物品与受保护物品）：
    - `hard_protection_reason(slot, ...)` 为 `Some`（M10b 硬保护，Sell/Salvage 时强制锁定；Deposit 无损不阻止但仍按非桶处理）；
    - 或 `!is_bucket`（**非本桶物品一律视为保留，防止跨桶误卖/误存**）；
    - 或 `matches!(preview.outcome, Outcome::Match | Outcome::Unknown)`（命中保留规则或判定未知的物品即使落在桶品质内也保留）。
  - 只有“非 `keeper` 且当前未锁定”的物品进入 `affected`（本次将被处置的候选清单，上限 `capacity` 截断——**截断只对 `affected` 截断，绝不对 `keeper` 截断**：所有 `keeper` 必须全部进入 `wanted` 锁定列表，`wanted.len()` 若超过 `capacity` 直接返回中文错误“需要临时锁定的非本桶保留物品超过 {capacity} 件，请先在游戏中手动锁定或清理背包后再开启按品质处置”，这样提交点前所有非本桶物品都已锁定，绝无一滴侧漏！）。
  - `wanted` 排序：硬保护物品优先（与 `make_plan` 相同的 `!hard_protected` 排序键，再按格子下标升序）。
- 提交点前预检：复用 `unprotected_hard_items` 硬保护复核，并新增纯函数 `exposed_non_bucket(inventory, action, bucket_rarity, catalog, item_catalog, rules_preview) -> Vec<u32>` 核对当前背包中不存在“不属于 `round.plan.affected` 且未锁定”的物品（用 `round.plan.affected` 的 `ItemRef` 集合比对：凡不在 `affected` 中却处于未锁定状态的格子都视为危险暴露，**提交前必须为零**——这条比按品质重算更直接严密：`round.plan.affected` 是本次允许被处理的唯一白名单集合，凡不在 `affected` 里的格子必须全部 `is_locked()` 或已是空格子！）。写成通用纯函数：
  `unlocked_outside_affected(inventory, affected: &[ItemRef]) -> Vec<u32>` —— 遍历所有非空格（`slot.item.is_some()`）或 `instance` 存在的格子，若 `!slot.is_locked()` 且其下标不在 `affected` 下标集合（且 `same_as` uid 匹配）中，列入结果。提交前与执行器 `perform` 前各查一次，非空立即暂停并报中文原因。它适用于 `SellAll`（跳过锁定）、`SalvageAll`（跳过锁定且限品质）、`DepositAll`（跳过锁定）全部三个批量动作，是比“开关一致性”更强的硬保证（D-023 原有 `expected_signature` 和 `locked_items` 检查继续保留执行，不受影响）。

#### C. 下一目标地图与优先策略 `choose_next_target(...) -> TargetDecision`

纯函数输入：`settings: &DeepSettings`、`obs: &Observation`（`maps`、`status.selected_difficulty`、`status.max_difficulty`、`world_difficulties`）、`deep: &DeepRuntime`（游标、冷却时间戳、跨难度阶段计数）、`now_ms: u64`。输出枚举 `TargetDecision`：

- `Target { map_id: String, mythic_tier: u32, is_world_boss: bool, is_mythic: bool, from_priority: Option<FarmPriority> }`
- `DifficultyStep { difficulty: u32, label: String }`（先切难度再进图，状态机先生成难度切换步骤，切完再调 `choose_next_target` 得到新难度下的入图目标）
- `NoTarget(String)`（中文原因，例如没有可用目标地图/前置未解锁，状态机据此回城或暂停，不死循环乱发）

优先级与基础策略精确规则：

1. **世界首领优先**（`priority == WorldBossFirst` 且当前不在 `priority_cooldown_until_ms` 冷却期内）：
   - 候选世界首领图：`world_boss_map_id` 非空则找该 ID，否则取 `maps` 中第一个 `map_type == "WorldBoss"` 的条目。
   - 可用条件：候选存在、`!is_unavailable && !is_locked_in_demo`、`prereq_exact`、`material_ok`；若 `world_boss_used` 与 `world_boss_daily_limit` 均已知且 `used >= daily_limit`（配额耗尽——注意跨日重置由游戏 `day` 字段比对，宿主若只比对 `used >= limit` 在跨日后会暂时少判可用：**仅在 `world_boss_used` 已知时把它当参考提示，不当一票否决**——定案：配额一票否决以原生 `map_entry_ok` 内的剩余次数判断为准；宿主若 `used >= daily_limit` 也先尝试一次（由原生组件 `map_entry_ok` 精确裁决），如果组件返回 `Refused(EntryRequirementsFailed)` 才进入冷却回退。这样跨日重置不会误跳过！）。
   - 不满足宿主条件或组件入图返回 `EntryRequirementsFailed` 时：状态机把 `priority_cooldown_until_ms` 设为 `now + 10 分钟`（写常量 `PRIORITY_RETRY_COOLDOWN_MS = 10 * 60 * 1000`），本次回退到基础策略。
2. **神话裂隙优先**（`priority == MythicFirst` 且未在冷却期）：
   - 候选神话图：`mythic_map_id` 非空则按它，否则第一个 `map_type == "Mythic"` 的条目。
   - 可用条件：存在、`mythic_min_diff_ok`、`!is_unavailable`；目标层数 = `min(mythic_start_tier, mythic_max_tier)` 再钳制到 `[1, min(100, mythic_max_unlocked_tier.unwrap_or(1))]`（若 `mythic_min_diff_ok == false` 或解锁最高层 `< 1` 视为不可入，进入 10 分钟冷却回退基础策略）。材料是否够由原生 `map_entry_ok` 精确把关（若 `material_ok` 已知为 false，也先让原生裁决或直接在宿主跳过并冷却——定案：宿主看到 `material_ok == false` 直接触发 10 分钟冷却回退基础策略，避免每次进图前白投一次组件）。
3. **基础策略**（`strategy`）：
   - `single_map`：目标 = `primary_map_id`。若该图在 `maps` 中 `is_mythic == true`，`mythic_tier` 取 `mythic_start_tier`（并夹在 `1..=100` 与已解锁层之间），否则 `mythic_tier = 0`。
   - `dual_map`：按 `deep.map_cursor`（`0` 或 `1`）在 `primary_map_id` 与 `secondary_map_id` 间交替；每完成一次普通图回城整理（从战斗完成返回城镇的完整一轮结束）游标翻转一次（`map_cursor ^= 1`）。两张图若其中一张是神话图，按该图 `mythic_start_tier` 处理（普通双图轮刷规范建议配普通图，`validate` 不强制限制神话图作轮刷图，状态机对神话目标统一走神话入图与结算逻辑）。
   - `push_map`（自动推图）：候选推进序列 = `maps` 中 `map_type == "Normal"`、`!is_unavailable && !is_locked_in_demo`、`prereq_exact` 的地图，保持 `maps` 原有列表顺序（游戏地图列表顺序即关卡顺序，或按 `enemy_min_level` 升序、再按原列表下标稳定排序——定案：按 `enemy_min_level` 升序、原列表下标升序稳定排序，避免资产列表顺序非难度序）。
     - 若 `deep.current_map_id` 已知（当前正在刷的图）：在有序候选序列中找它的位置，选其后**第一张**前置已完成的地图（`prereq_exact` 为 true 才允许进下一关）；如果后面没有前置已完成的下一关，**继续刷当前已解锁的最高可用图**（即候选序列中 `prereq_exact == true` 的最后一张图；若连当前图都不在序列里，从第一张可用图开始或回落 `primary_map_id`）。
     - 这样每完成一局回城后：当前关卡通关已把下一关前置写入完成集合（原生完成解锁由游戏自己写档），宿主重读 `prereq_exact` 发现下一关已解锁 → 自动进入下一关（自动推图闭环！）；若下一关未解锁（比如还有难度门槛或前置不是这一关）则重复刷当前最高可刷关。
   - `cross_difficulty`（跨难度推进）：
     - 由状态机维护 `deep.diff_stage_runs: u32`（在当前难度下完成 `primary_map_id` 的局数）。
     - 当 `diff_stage_runs < runs_per_difficulty`：目标 = `primary_map_id`（当前难度刷）。
     - 当 `diff_stage_runs >= runs_per_difficulty` 且 `target_difficulty` 为 `Some(target_name)`：计算下一目标难度——从 `obs.world_difficulties`（按数值升序）中取比当前 `selected_difficulty` 值严格大的最小难度值（如 `Normal` 打完推进到 `Nightmare`，`Nightmare` 打完推进到 `Inferno1`），同时不得超过 `status.max_difficulty` 解析出的数值上限（若 `max_difficulty` 可读）且 `<= target_difficulty` 指定难度对应数值（`target_difficulty` 是跨难度推进的**最高封顶难度**而非一次性直接跳过去的难度——定义清楚：`target_difficulty` 为允许推进到的最高难度名；若希望直接指定下一难度也可从当前难度逐级升，这样自然支持跨难度逐级推进）。若已到达或超过封顶难度或 `selected_difficulty` 不可读：不再升难度，`diff_stage_runs` 重置后继续刷当前难度（封顶回退）。
     - 返回 `TargetDecision::DifficultyStep { difficulty: next_val }`：状态机先执行 `SetDifficulty(next_val)`，切成功后把 `pending_diff_target` 记下并调 `EnterMap(primary_map_id, mythic_tier=0, require_town=true)`；若 `EnterMap` 因 `EntryRequirementsFailed`（例如新难度前置未完成或材料不足）失败 → **跨难度失败回退**：状态机再次调用 `SetDifficulty(旧难度值)` 切回原难度，成功后把 `diff_stage_runs` 归零、`deep.difficulty_cooldown_until_ms = now + 30 分钟`（冷却内不再尝试升难度，安心刷原难度），记录回执与中文日志。若 `SetDifficulty` 本身被拒绝（超上限），也直接回退冷却不再重试超上限难度。

### 7.5 托管状态机扩展（`Machine` 集成 `DeepSettings` 与 `DeepRuntime`）

- 当 `settings.deep.enabled == false` 时，`Machine` 所有既有 `Status`、`MachineState` 字段、`make_plan`、`perform` 流程**完全不变**（保证现有全部测试原样通过）。
- 当 `settings.deep.enabled == true` 时：
  - 新增 `Status` 枚举变体（`#[serde(rename_all = "snake_case")]` 序列化值用 snake_case 名称，前端 `managedStatusText` 与 `managedActions` 同步加映射）：
    - `Stabilizing`（“切场稳定确认中”，`is_active = true`）
    - `EnteringMap`（“进入目标关卡中”，`is_active = true`）
    - `InCombat`（“刷图进行中”，`is_active = true`）
    - `AdvancingMythic`（“神话裂隙结算推进中”，`is_active = true`）
    - `RecoveringDeath`（“死亡恢复中”，`is_active = true`）
    - `ReturningTown`（“主动回城中”，`is_active = true`）
    - `TownNativePrep`（“回城原生整理中”，`is_active = true`）
    - `UnlockingBatch`（“清理批次临时锁定中”，`is_active = true`）
    - `Reconnecting`（“断线自动重连中”，`is_active = true`）
  - `MachineState` 新增 `#[serde(default)] pub deep: DeepRuntime`（持久化字段全部 `#[serde(default)]` 保证旧文档可读）。`DeepRuntime` 字段（全部可序列化）：
    - `map_cursor: u32`（双图轮刷索引）
    - `map_started_ms: Option<u64>`（进入当前战斗图的起始时间）
    - `map_progress_fingerprint: Option<String>`（上次波次/敌人/计划进度摘要，用于停滞检测）
    - `map_progress_changed_ms: Option<u64>`（进度指纹上次变化的时间）
    - `deaths_in_map: u32`（本图累计死亡回退次数）
    - `stable_count: u32`、`last_stability_key: Option<String>`、`last_stable_sample_ms: u64`、`stabilizing_since_ms: Option<u64>`、`cancel_tried: bool`（切场稳定确认算法状态）
    - `pending_native: Option<PendingNative>`：字段 `action_label: String`、`sent_ms: u64`、`deadline_ms: u64`、`kind_tag: String`（如 `"enter_map"`/`"return_town"`/`"pickup_ground"` 等用于匹配回读核验逻辑）、`param_summary: String`（如目标 `map_id`、期望层数、装备槽 id、`src_index` 对应物品 uid_digest 等——由内部小 struct 强类型表示 `PendingNativeTarget` 枚举更好：`EnterMap { map_id: String, mythic_tier: u32 }`、`ReturnTown { after_death: bool }`、`Difficulty { expected: u32 }`、`Mythic { expect_next_tier: bool, prev_tier: i32 }`、`DeathRecover { retreat: bool }`、`Reconnect { mode: i32, slot_index: u32 }`、`Pickup`、`Carriage`、`Chest { slot_index: i32, before_uid: Option<String> }`、`Equip { equip_slot_id: u32, src_index: u32, expected_uid_digest: String, old_uid_digest: Option<String> }`——**定案用强类型 `PendingTarget` 枚举**，核验代码按变体分支写，绝不解析字符串）
    - `town_prep_step: u32`（回城整理子步骤序号：0=拾取, 1=马车, 2=开箱, 3=换装, 4=背包品质处置, 5=批次临时锁清理, 6=整理完成）
    - `chests_done: u32`、`chest_failures: u32`、`next_chest_ms: u64`
    - `equip_queue: Vec<EquipCandidate>`、`equip_index: usize`、`equip_before`（可选快照摘要）
    - `dispo_buckets: Vec<String>`（本次整理计划处置的品质桶队列，如 `["Common","Uncommon"]`）、`dispo_index: usize`
    - `priority_cooldown_until_ms: u64`、`difficulty_cooldown_until_ms: u64`、`diff_stage_runs: u32`、`difficulty_switch_back_to: Option<u32>`（跨难度失败回退用旧难度）、`pending_after_diff_map: Option<String>`
    - `mythic_runs_since_town: u32`、`mythic_last_tier: Option<i32>`、`mythic_target_tier: u32`（当前神话循环预期层数）
    - `field_pickup_count: u32`（本轮场中已拾取次数，进新图清零）
    - `stop_after_town_intent: bool`（用户点“回城整理后停止”或 `stop_after_return_town` 触发时置 true）
    - `reconnect_attempts: u32`、`next_reconnect_ms: u64`（重连退避）
    - `settle_intent_after_town: Option<TownAfterIntent>`（枚举：`EnterTarget`、`ContinueSameMap`、`StopAfterSort` —— 回城整理完成后下一步干什么）
  - `restore_state`（应用重启恢复）：当恢复 `MachineState` 时，如果 `state.status` 属于新增 M13 活动状态（或 `pending_native` 非空），与现有规则一致**一律恢复为 `Paused`**，`deep.pending_native = None`、`deep.stable_count = 0`，`reason` 写明“应用重启，已安全暂停，请确认游戏状态后点击继续”（绝不重启后自动重发未知状态的换装/重连/入图请求）。

#### 单 tick 统一主循环结构（`Machine::tick` 内分流）

当 `deep.enabled` 且状态属于 M13 编排相关状态（含复用 M8 批量状态进行品质分桶时通过 `deep.in_disposition: bool` 标志区分——给 `DeepRuntime` 加一个 `in_disposition: bool` 字段，当处于原有 `Planning/Executing/ExecutingBulk/Verifying/UnlockingBatch` 等批量状态但 `in_disposition == true` 时由深度循环包装处理）：

为降低对既有 1600 行 `machine.rs` 的侵入风险与回归风险，**采用组合式子状态机**实现（定案架构）：
- 保持原 `Machine`（旧 `Status` 集合与旧 `tick` 逻辑）完全不动地承担“城镇批量锁定-执行-核验”子流程（即旧批量整理与品质分桶直接复用现有 `Machine` 能力，通过调用 `Machine` 内部函数或把批量循环拆成可复用子例程）。
- 新建 `DeepMachine` 结构体（`crates/deskrawl-managed/src/deep/machine.rs`）负责 M13 深度编排状态机，它内部**组合拥有一个 `Machine`（`bulk: Machine`）**用于城镇批量整理：
  - `Machine`（顶层）在 `tick` 开头判断：若 `self.settings.deep.enabled`（或 `self.deep_active`）则转交 `self.deep_machine.tick(backend)`；持久化的顶层 `MachineState` 增加 `deep: DeepRuntime` 字段保存深度编排状态与运行数据，同步映射顶层 `MachineState.status`（从 `DeepStatus` 映射到新增的 `Status` 变体，使前端 `managed_json` 现有 `state.status` 展示与轮询直接工作）。
  - 这样旧 `Machine` 的原有状态/方法单测完全不用改；`DeepMachine` 调用批量整理时，通过在 `ManagedBackend` 上代理 `set_lock`/`perform` 给内部 `bulk: Machine` 实例（`bulk` 运行其原有 `Planning→Executing→(AwaitingUser/ExecutingBulk)→Verifying` 状态机，每 tick 推进一步）。品质分桶时，`DeepMachine` 不依赖旧 `make_plan`，而是为每一桶构造好 `Plan`（用 7.4.B 的 `make_disposition_plan`）后驱动一个专门的 `BucketRunner`（或直接调用 `bulk` 的内部步骤接口 `run_prebuilt_plan(plan, ...)`）：
    - **定案最简实现**：为每个品质桶直接驱动 `bulk` 的小步执行器——在 `deskrawl-managed` 中新增 `bucket.rs`（约 300 行）实现桶批次状态：`PlanningBucket → LockingBatch → CheckingExposed → Committing → Performing → Verifying → UnlockingTransient → Done/Failed`，内部复用 `set_lock`、`bulk::` 逻辑或 `backend.perform`（`BulkRequest`）与 `round::RoundReceipt`（每桶一份轮次回执，`round.id` 唯一），不依赖旧 `Machine` 私有函数。这样职责清晰、可单独穷举测试，也不碰旧 `Machine` 私有方法。
  - 顶层 `Machine` 继续是外部（`deskrawl-app`）使用的唯一入口（`Machine::new/set_settings/command/tick` 签名不变），内部持有/内联 `DeepMachine` 并同步 `MachineState`。`Command` 新增变体 `Command::ReturnTownAndStop`（用户在界面点“回城整理后停止”按钮）：在 `deep.enabled` 时置 `deep.stop_after_town_intent = true`；若当前 `Idle` 或 `Paused` 则切到 `ReturningTown`（`Idle` 需满足基本安全门）或先 `ReturningTown` 后整理再 `Stopped`。

#### 各深度状态转移与核验规则（每个 `tick` 至多调用一次 `perform_native` 或一次 `set_lock`/`perform`）

统一 `obs` 读取：`tick` 开头取 `now`、检查 `time_budget`（达到时间预算时不立刻在战斗图 `Stopped`，而是置 `stop_after_town_intent = true` 并转入 `ReturningTown` 走“回城整理后停止”，若已在城镇整理中则整理完后停；`max_cycles` 同理在循环轮数达成时转入回城整理后停，定案：默认达到预算走“回城整理后停止”，除非出现硬错误立即 `Paused`）。读取 `obs = backend.observe()`（失败处理沿用 `hold_or_pause` 超时 30s 暂停）。读取 `player_dead = obs.status.player.as_deref() == Some("Dead")`。

**全局最高优先级分支（在按 `DeepStatus` 分派前先检查）**：
1. **重连检查**：若 `game_state == Some("MainMenu")` 且 `status != Reconnecting` 且 `status` 不是非活动态：若 `auto_reconnect` 且配置合法且未超 `max_reconnect_attempts` 且满足 `writes.allow_online`（Online 模式）→ 保存 `deep.resume_after_reconnect = ...` 或直接置 `deep.status = Reconnecting`（暂停回城意图保留），进入 `Reconnecting` 分支；否则 `pause("游戏回到主菜单（掉线或角色未进入），未开启或不满足自动重连条件")`。
2. **死亡优先**：若 `game_state == Some("Playing")` 且 `player_dead` 且 `status` 不在 `{RecoveringDeath, ReturningTown, Stabilizing}` 中（在回城中若死了仍允许转死亡恢复，但 `RecoveringDeath` 内部正在处理就不重复）：清 `pending_native = None`，切到 `RecoveringDeath`（`deep.deaths_in_map += 1`，选择 `retreat` 模式：首次且策略 `ReviveInPlace`/`ReviveThenTown` 且 `deaths_in_map < max_deaths_per_map` 用 `retreat=false`；`RetreatTown` 或已达上限用 `retreat=true`）。
3. **`pending_native` 未核验处理**：若 `deep.pending_native` 为 `Some(p)` 且当前状态不是 `Paused`：
   - 先检查 `now.ms >= p.deadline_ms`（每个原语默认完成等待窗口：`EnterMap` 45s、`ReturnTown` 40s、`SetDifficulty` 5s、`Pickup`/`Carriage`/`Chest` 8s、`Equip` 8s、`MythicAdvance` 20s、`RecoverDeath` 45s、`Reconnect` 60s）：超时则清 `pending_native = None` 并把本次记为 `Unknown` 失败，按该原语的失败规则处理（`EnterMap`/`ReturnTown`/`Difficulty`/`Mythic` 未生效 → 进入 `Stabilizing` 观察或由稳定确认裁决，绝不直接重投同一不可逆动作；`Equip` 超时 → 立即只读核对穿戴与背包：若目标槽 uid 已等于预期则算成功并继续，若源格与目标槽都不符则暂停人工检查）。
   - 未超时且**尚未收到投递同步响应**：`backend.perform_native` 本身是同步等待组件响应的（`Win32Executor` session `send` 同步等 `Done`），所以 `perform_native` 返回时已经有了 `NativeResult`！因此 `pending_native` 存的是“已拿到 `NativeResult` 但还需宿主只读回读确认”的记录——**投递当次 tick 立即做第一次只读回读核验（调用 `backend.observe()` 刷新一次观察，消耗一次只读采样；若尚未稳定则保留 `pending_native` 到后续 tick 继续只读观察）**。这非常清晰：`perform_native` 同步返回 `NativeResult` → 若 `outcome` 为 `Refused`/`Failed`/`NotStarted`/`Unknown` 立即按对应结果分支处理（无需等待，除 `Unknown` 外绝不当场原样重投）；若 `outcome` 为 `Ok`/`NoOp` 则把预期写进 `PendingTarget` 存入 `pending_native`，进入对应等待状态，后续 tick 只读 `observe` 核对目标条件。

下面对每个状态的 `Ok` 核验条件与流转写死：

- **`Checking`**（复用原 `Status::Checking`，`deep` 开启时）：校验 `settings.validate`、规则可编译、装备/地图列表可读的提示记录；若 `GameState == MainMenu` 按上面重连分支处理；若 `GameState == Playing` 且 `area == Town` → 进入 `ReturningTown` 的稳定确认流程（直接置 `status = Stabilizing`，`deep.stabilizing_since_ms = now.ms`，并设 `settle_intent_after_town = EnterTarget`（若预算/停止意图已触发则为 `StopAfterSort`））；若在 `Combat` 且当前有进行中的一局 → 先回城（`status = ReturningTown`，投递一次 `ReturnTown`）以便从干净状态开始托管规划。
- **`ReturningTown`**：
  - 若 `pending_native` 为 `None` 且尚未发起本次回城（`deep.return_town_sent` 标志或靠 `pending_native` 区分——在 `deep` 加 `in_flight_local: bool` 不需要，统一用 `pending_native`：进入状态时设 `pending_native = None` 且 `deep.return_town_issued = false`；`!return_town_issued` 时投递 `ReturnTown { cancel: false }`）：
    - 返回 `Outcome::Ok` 且 `returned_b == 0`（`NoOp` 已在城镇）或 `returned_b == 1/2`：置 `return_town_issued = true`，进入 `Stabilizing`（稳定判据要求 `area == Town` 且非读条非忙；若 `returned_b == 0` 直接具备 `Town` 条件也会经两次稳定采样确认）。
    - 返回 `Outcome::NoOp` 且 `returned_b == 2`（已在读条）：`return_town_issued = true`，转 `Stabilizing` 等待。
    - `Refused(SceneBusy)` 或 `CooldownOrNotReady`：用 `hold` 等待（30s 宽限，期间每 tick 重试上限受 `hold` 节流——**规定每次重试间隔至少 `2000ms`**，在 `deep` 里记录 `last_attempt_ms`，未到间隔只读不发），宽限超时不停止而转 `Paused`（中文原因）。
  - 已在 `Stabilizing`：每 tick 读 `obs.status`，计算稳定键 `StabilityKey = (game_state, area, active_map_key, portal_casting, scene_switch_busy, cloud_pending, selected_difficulty, mythic_target_tier)` 序列化字符串：
    - 目标稳定条件（按 `settle_intent_after_town` 或通用切场稳定——通用进图后稳定目标区域是 `Combat`、回城后稳定目标区域是 `Town`；用 `deep.stabilize_target_area: String` 字段指定 `"Town"` 或 `"Combat"`）：
      - 区域必须等于目标区域；`portal_casting == Some(false)`、`scene_switch_busy == Some(false)`；回城目标下 `cloud_pending == Some(false)`（入图目标下 `cloud_pending` 非 true——在线入图开局请求未结束不能稳定确认，因此入图也要求 `cloud_pending == Some(false)`！同时 `map_completion_shown` 不应卡在异常值）；
      - 若 `stabilize_target_area == "Combat"` 且带地图核验：要求 `active_map_key.as_deref() == Some(target_map_id)` 且（神话图时 `mythic_target_tier == Some(expected_tier)` 或局内层数字段匹配目标层；本地角色不要求 `run_active`）。普通图入图后若 `active_map_key` 已是目标图且区域为 `Combat`，满足稳定即算入图成功。
    - 当前采样满足全部目标条件：若 `last_stability_key == 当前键` 且 `now.ms - last_stable_sample_ms >= 500` 则 `stable_count += 1`，否则（键变了）`stable_count = 1` 并更新 `last_stability_key`；更新 `last_stable_sample_ms = now.ms`。
    - 当前采样不满足目标条件：`stable_count = 0`、`last_stability_key = None`。
    - 当 `stable_count >= settings.deep.stabilize_samples`（默认 2）→ 稳定达成！清除 `stabilizing_since_ms`/`pending_native`/`return_town_issued`/`cancel_tried`，按来源意图转移：
      - 来自回城（目标区域 Town）：进入 `TownNativePrep`（`town_prep_step = 0`，若 `pending_after_death_retreat` 标记为 true，先确保第 0 步地面拾取强制开启一次以捡回马车抛撒货物）。
      - 来自入图（目标区域 Combat）：进入 `InCombat`（记录 `map_started_ms = now.ms`、`current_map_id`、`mythic_target_tier` 预期层数、进度指纹初始化、`field_pickup_count = 0`）。
    - 超时处理：自 `stabilizing_since_ms` 超过 `return_town_timeout_seconds`（默认 30s；入图场景用 `max(45s, 2*return_town_timeout)`）：若目标是 Town 且 `portal_casting == true` 且 `!cancel_tried` → 投递一次 `ReturnTown { cancel: true }`（取消残留读条），置 `cancel_tried = true`，重置 `stabilizing_since_ms` 再观察一轮；否则暂停托管并给出中文原因（不无限回城）。
- **`InCombat`（刷图中）**：
  - 死亡已在全局分支处理；此处检查：
    1. `map_timeout_minutes > 0` 且 `now - map_started_ms >= 阈值`：转 `RecoveringDeath` 的强制回城分支（投递 `RecoverDeath { retreat: true }` 若仍 `Dead`；若玩家没死但图超时 → 直接发起 `ReturnTown` 回城恢复，并把本次记为失败回退——在 `ReturningTown` 的 `settle_intent_after_town` 设为按策略决定重试或暂停；定案：普通图超时回城后整理并按 `target` 重试本图，连续超时 3 次暂停——用 `deaths_in_map` 同步累计超时回退计数）。
    2. `wave_stall_seconds` 停滞检测（仅在普通非 Mythic 图启用，避免神话计时结算误报）：用 `(waves, enemies, run_active)` 元组构造指纹，与 `map_progress_fingerprint` 不同则更新指纹与 `map_progress_changed_ms`；持续超过阈值且 `map_completion_shown != Some(true)` → 视同超时触发回城恢复。
    3. `completion_shown == Some(true)` 且当前图是神话图（或当前 `ActiveMap` 为神话目标）：进入 `AdvancingMythic`（置 `deep.mythic_last_tier = status.mythic_target_tier`，决定 `next_tier` 参数：若当前预期层数 `< mythic_max_tier` 且 `maps` 里该神话图的 `mythic_max_unlocked_tier` 允许下一层（即 `current_tier + 1 <= mythic_max_unlocked_tier.unwrap_or(current_tier)`）则 `next_tier = true` 并预期层数 `+1`，否则 `next_tier = false` 重刷当前层；投递 `MythicAdvance` 并记 `pending_native`）。
    4. `map_completion_shown == Some(true)`（普通图通关面板显示）：
       - 更新一轮完成计数（顶层 `cycles += 1`、`max_cycles` 预算检查、`cross_difficulty` 时若当前难度即正在刷的目标难度则 `diff_stage_runs += 1`；双图 `map_cursor` 推进放到回城整理后 `choose_next_target` 读取游标时，确保只递增一次——在回城发起前完成游标/阶段计数推进并记录 `round_progressed = true` 标记防止回城状态里重复加）。
       - 判定停止意图：若 `settings.deep.stop_after_return_town`（开启该选项表示每次完成一局回城整理后就停——语义与名称完全一致：`stop_after_return_town = true` 时每刷完一局回城整理后停止；而用户点“回城整理后停止”按钮或预算耗尽则通过 `stop_after_town_intent` 只触发一次回城整理后停止）或 `stop_after_town_intent` 为 true 或达到 `max_cycles`：把 `settle_intent_after_town` 设为 `StopAfterSort`；否则设为 `EnterTarget`。
       - 转入 `ReturningTown`（`return_town_issued = false`，走原生读条回城）。
    5. 场中可选拾取（`pickup_in_field == true`）：若 `ground_drops >= field_pickup_threshold` 且 `field_pickup_count < field_pickup_max_rounds` 且当前 `ground_drops` 较上次拾取时减少或未陷入零进展（维护 `field_pickup_last_drops: Option<i64>`，若上次拾取后 `ground_drops` 完全没下降则不再场中拾取，防背包满空转）：投递 `PickupGround { max_pickups: 32 }`，`field_pickup_count += 1`；回读核验 `ground_drops` 下降或背包签名变化，背包满无进展则把 `field_pickup_count` 置到上限停止本轮场中拾取。
- **`AdvancingMythic`（神话重刷/下一层后等待）**：
  - 依据 `pending_native`（`MythicAdvance` 结果）：若返回 `Ok`（面板守卫已置位），检查 `obs.status`：`completion_shown == Some(false)` 且随后波次进入新一局（或层数已变为预期新层数：重刷时层数保持 `prev_tier` 且 `completion_shown` 变 false 并经过 2 次稳定采样）→ `mythic_runs_since_town += 1`：
    - 若 `mythic_town_every_runs > 0` 且 `mythic_runs_since_town >= mythic_town_every_runs`（或 `stop_after_town_intent` 为 true）：置 `mythic_runs_since_town = 0` 并转 `ReturningTown`（`settle_intent_after_town` 设为一个新变体 `ReenterMythic { map_id, tier }`——加入 `TownAfterIntent` 枚举变体 `ReenterMythic`，回城整理后自动 `EnterMap` 回该神话图该层）。
    - 否则直接留在 `InCombat` 继续刷本层/新层（刷新 `map_started_ms`、清 `pending_native`、`cycles` 计一次神话完成轮）。
  - 若 `Refused(CooldownOrNotReady)`：面板守卫未推进或游戏未就绪——退避 `3s` 后允许有限重试（`deep.mythic_retries` 计数，最多 `3` 次），仍失败则回城整理后暂停（或 `Paused` 报“神话结算推进未生效，已回城或请检查材料/层数解锁”——**定案：直接 `Paused` 并给中文原因**，让玩家检查神话材料/难度，避免失败死循环）。
- **`TownNativePrep`（回城切场稳定后整理）**：必须当前只读确认 `area == Town && game_state == Playing`（若不在城镇先回 `ReturningTown`）。按 `town_prep_step` 顺序推进（每步只有满足“本步已完成/无候选/开关关闭”才进下一步；所有原生步骤都走 `pending_native` 防重发与只读核验）：
  - `0` 地面拾取：若 `pickup_ground || pending_after_death_retreat` 且 `status.ground_drops.unwrap_or(0) > 0` → 投递 `PickupGround { max_pickups: 32 }`；只读确认 `ground_drops` 下降或背包签名变化后（或本次 `NoOp` 后）进下一步；若 `ground_drops` 仍为 0 或无候选直接进下一步。城镇地面最多循环拾取 `8` 批（防背包满时空转：若一批后 `ground_drops` 与背包签名均未变化，记原因“地面仍有掉落但背包/材料已达上限，停止本轮地面拾取”，并**触发满仓溢出策略**后进入下一步——注意满仓若开了 `overflow_policy = pause` 是稍后统一在处置步前判，还是立即暂停？定案：记录 `overflow_detected = true`，继续把马车收一下无意义——直接跳到第 4 步品质处置前先判满仓：若 `overflow_policy == Pause` 且背包已满（可用格数为 0）则暂停托管并给中文原因；若背包还有空间仅材料满则继续整理装备部分）。
  - `1` 马车收取：若 `carriage_collect` 且 `status.carriage_items.unwrap_or(0) > 0` → 投递 `CarriageCollect { max_collect: 32 }`；每次回城最多循环 `8` 批；确认真实载货数 `carriage_items` 下降或背包签名变化后下一步。背包满无进展同样记录并停止重试（不丢货）。
  - `2` 自动开箱：若 `auto_open_chests` 且 `chests_done < max_chests_per_trip`：
    - 未到 `next_chest_ms` 则本 tick 只观察不投递；
    - 到点投递 `OpenNextChest { min_slot_plus_one: 0 }`（每次从 `0` 扫因为刚开完的原格已空或变化，配合 `expected_signature = 0` 让组件自己扫未锁定箱，宿主回读背包签名变化或响应 `returned_a` 槽位变化核验；传非 0 摘要仅在投递前刚快照无并发变化时可选——规范定案：开箱传 `expected_signature = None`（协议 0）由组件侧 `Locked` 双查与原生冷却兜底，宿主投递后比较 `after_signature` 或只读快照摘要确认变化）：
      - `Outcome::Ok`：`chests_done += 1`，`chest_failures = 0`，`next_chest_ms = now.ms + chest_interval_ms`；回读确认（下一 tick 检查背包签名或格子数变化，无变化且连续 3 次也判失败）；
      - `Outcome::NoOp`（无候选）或背包已满：开箱步完成，`town_prep_step = 3`；
      - `Refused(CooldownOrNotReady)`：`chest_failures += 1`，`next_chest_ms = now.ms + max(chest_interval_ms, 1000)`；若 `chest_failures >= max_chest_failures` 则记录原因并结束开箱步进入下一步（不阻塞后续背包整理）。
  - `3` 自动换装：若 `equip_upgrade.enabled`（且通过第 0.3 节安全门与 `equipment_summary` 可读）：
    - 进入本步首次（`equip_queue` 尚未初始化，用 `equip_initialized: bool` 字段）：调用 `plan_equip_upgrades` 生成候选队列存入 `deep.equip_queue`，`equip_index = 0`。
    - 循环取下一个候选：先在最新背包中按 `uid_digest` 定位当前 `src_index`（找不到跳过该候选），核对源格 `!locked` 非 Divine，投递 `EquipItem { equip_slot_id, src_index }`（`expected_signature = None` 传 0，由组件内源格/品质/原生校验兜底；计划时已严格核对）：
      - `Outcome::Ok` 且 `returned_b` 为 1 或 2：下一 tick 只读核对 `equipment_summary` 目标槽 `uid`（或角色装备 `uid`）与预期候选一致（`EquipCandidate` 中额外带上 `expected_uid: Option<String>` 或 uid_digest 与旧装备 uid_digest 用于回读比对）且源格已变化；一致则 `equip_index += 1` 继续下一候选，不一致暂停报人工核对；
      - `Refused(LockedOrProtected)`/`Refused(ItemNotFound)`：物品状态已变化（例如用户在手动操作），跳过该候选 `equip_index += 1`；
      - `Failed(PartialEquip)` 或 `Unknown` 或 `Failed(ManagedException)`：**立即暂停托管**并提示“换装部分完成或结果未知，请检查角色装备与背包（回执编号 …）”，绝不自动重试。
    - 队列走完 `town_prep_step = 4`。
  - `4` 背包未命中处置（品质分桶或旧批量）：
    - `disposition.enabled == false`：沿用现有托管批量流程（调用 `bulk` 子机跑一轮原有 `action`），完成后进第 5/6 步。注意首版若 `auto_execute == false` 且旧批量是 `AwaitingUser` 人工步骤——深度托管在 `TownNativePrep` 等待人工步骤时必须把顶层 `status` 映射为 `AwaitingUser` 让前端显示“等待用户按按钮”，用户完成后回到 `TownNativePrep` 下一步；若 `auto_execute == true` 则自动执行完进下一步。
    - `disposition.enabled == true`：首次进入时生成 `dispo_buckets`（按固定顺序 `["Common","Uncommon","Rare","Legendary","Divine"]` 过滤出 disposition != `Keep` 的桶，剔除与 `overflow_policy == DepositOnly` 冲突的 `Sell`/`Salvage` 桶）与 `dispo_index = 0`。每桶用 `BucketRunner`（7.4.B `make_disposition_plan` + 临时锁清理）执行：
      - 桶内无 `affected`（0 件目标物品）→ 直接跳下一桶（无需锁定与批量调用）。
      - 满仓/仓库满判定：若该桶 `Perform` 返回 `NoOp` 而 `affected` 非空（例如仓库满导致 `DepositAll` 存入 0 件，或面板品质开关关闭导致 `SellAll` 售出 0 件）：
        - `Verify` 后发现 `processed == 0` 且仍有 `affected` 物品存在：若是 `Deposit` 桶（`returned` 存入格数 < 计划数且仓库剩余容量不足）→ 判**满仓溢出**：按 `overflow_policy` 处理（`Pause`：清理临时锁后暂停托管并提示“仓库或背包已满，按满仓策略暂停”；`DepositOnly`：同样暂停托管并提示先入库/清理，区别是不执行任何 Sell/Salvage 桶）；若是 `Sell` 桶且 0 件售出 → 不判满仓，记中文提示（可能商人面板该品质开关关闭），清理临时锁后跳过该桶继续下一桶，并在最终回执/摘要中提示用户检查面板开关；`Salvage` 桶 0 件 → 同理跳过记录（装备品质不符或非装备分解面板限制）。
      - 每桶结束后无论成功/跳过都先执行 `UnlockingBatch`（桶临时锁清理：对 `round.locked` 记录中的物品逐个 `set_lock(value: false)` 解锁，每次 tick 解锁 1 件；只解 `round.locked` 里的记录，用户原本手动锁定的物品不在 `round.locked` 里绝不被解！若解锁某格失败重试 2 次后仍失败，记录警告并继续解锁其余格子，最后若仍有失败在暂停原因/轮次回执里注明）。正常完成全部桶后清空 `round` 临时记录并 `town_prep_step = 5`。
  - `5` 整理完成与去向裁决（原 `town_prep_step = 5` 合并清理与最终决策）：
    - 若 `stop_after_town_intent` 或 `settle_intent_after_town == StopAfterSort` 或 `settings.deep.stop_after_return_town`：状态置 `Stopped`，`stop = Some(StopOutcome::ReturnedToTown)`，`reason = Some("已回城并完成整理后停止")`，清 `pending_native`，发出轮次/运行回执与日志。
    - 否则进入目标选择循环：调 `choose_next_target`：
      - 若返回 `DifficultyStep { difficulty }`：若当前 `selected_difficulty` 已等于该值 → 直接选入图目标；否则投递 `SetDifficulty { difficulty }`，只读回读 `selected_difficulty` 确认已切换后再调 `choose_next_target` 拿 `EnterMap` 目标；保存 `difficulty_switch_back_to = 旧难度数值` 以便入图失败时回退难度。
      - 若返回 `Target { map_id, mythic_tier, .. }`：投递 `EnterMap { map_id, mythic_tier, require_town: true }`（协议层 `EnterMap` 前先重置顶层 `round = None`、保存 `last_plan` 清理、设置 `pending_native = PendingTarget::EnterMap`）并进入 `EnteringMap`（该状态直接驱动投递后 `Stabilizing`（目标区域 `Combat`）逻辑）。
      - 入图被拒绝（`Refused(EntryRequirementsFailed)` 或 `UnclaimedLoot`）：
        - `UnclaimedLoot`：投递一次 `PickupGround` 后重试本目标最多 `2` 次，仍失败暂停；
        - `EntryRequirementsFailed`：若是 `difficulty_switch_back_to` 存在（刚切了难度导致新难度入图前置失败）→ 立即投递 `SetDifficulty(旧难度)` 回退难度、重置 `diff_stage_runs = 0`、设 `difficulty_cooldown_until_ms = now + 30min` 后重新规划；若来自优先级目标 → 设 `priority_cooldown_until_ms = now + 10min` 并重新 `choose_next_target` 回退基础策略；若来自基础目标本身（普通图前置/材料不够）→ 重试冷却或切换可刷候选：在 `choose_next_target` 基础策略中若 `primary_map_id` 本身 `material_ok == false` 或 `prereq_exact == false`（`push_map` 已自动选前置完成的图），普通 `single_map` 材料/前置不满足连续 `3` 次（间隔退避 `30s`）则暂停托管给出中文原因（“目标关卡材料不足或前置未完成，已暂停”），不每 tick 狂发入图请求。
      - `NoTarget(reason)` → `pause(reason)`。

- **`Reconnecting`（断线自动重连）**：
  - 触发来源：全局检测到 `game_state == MainMenu` 且 `auto_reconnect == true`。若触发前角色模式与 `reconnect_mode` 不一致：不直接拒绝，按配置模式尝试（规范原文要求“防误登别人角色”——**定案严格防误登**：记录断线前观察到的 `SaveState.character_mode`（`Local`/`Online`）在 `deep.last_character_mode: Option<String>` 中；触发重连时若 `last_character_mode` 已知且不等于 `reconnect_mode` 配置值 → 不执行重连，直接 `Paused` 提示“当前角色模式与配置的断线重连模式不一致，已停止自动重连以防误登其他模式角色”）。
  - 连接门禁（宿主只读）：`reconnect_mode == "Online"` 时要求 `obs.status.cloud_session_ready == Some(true)`；`cloud_pending` 非 true；`save_state` 非保存忙。未满足时不投递，每 tick 观察直到 `return_town_timeout`（可复用 `reconnect_base_delay_seconds` 上限时间）未恢复则算一次失败尝试进入退避。
  - 尝试次数与退避：`reconnect_attempts >= max_reconnect_attempts` → `Stopped` 或 `Paused`（定案：`Paused` 且 `reason = "断线自动重连已达最大尝试次数（N 次），请手动确认游戏后恢复托管"`，并写一条 `StopOutcome`？`Paused` 更合适，因为用户手动进游戏后还能点“继续”；写日志与最近 `NativeReceipt`）。
  - 每次到 `next_reconnect_ms` 才投递 `ReconnectSlot { mode, slot_index }`（协议 `mode` 由配置字符串经 `enum_constants`/`CharacterMode` 表映射为整数值传给 `NativeAction::ReconnectSlot { mode: i32, slot_index }`）：
    - `Refused(ItemNotFound)`（目标槽位不存在）或 `Refused(UnknownCommand)`：**立即暂停**，不重试（槽位不存在重试无意义，提示“配置的角色槽位不存在，请核对断线重连角色序号”）。
    - 其他 `Refused`（连接/忙未就绪）：视为一次未发起尝试，计入 `reconnect_attempts`（或首次不计只退避——定案：`Refused` 不计入致命尝试但累计连续 `Refused` 超 `max_reconnect_attempts` 同样暂停，用 `reconnect_attempts` 统一计数，逻辑简单可控），安排指数退避 `next_reconnect_ms = now.ms + delay`（`delay = min(base * 2^(attempts-1), 60_000)` 毫秒，上限固定 60s）。
    - `Outcome::Ok`：投递成功只代表游戏开始加载，仍需只读等待 `GameState == Playing` 与 `CharacterMode == 配置模式`（角色身份核验：宿主检查重连前后存档槽位对应角色——若 `CharacterMode` 一致且 `GameState == Playing` 且稳定采样 2 次，则 `reconnect_attempts = 0` 清零、清 `pending_native`，状态置 `Checking`（由 `Checking` 重新走稳定确认/回城/重规划，不直接跳回战斗中投递旧动作！）并写中文日志“断线重连成功，已重新进入游戏角色”）。
    - `GameState` 一直未变 `Playing` 超过 `60s`：计一次失败并进入指数退避，直到达到最大尝试次数暂停。

---

### 7.6 批 4 实现架构落点说明（与 7.5 组合式方案等价收敛）

- `Machine` 结构体保持 `{ settings, state }` 两字段不变（避免所有既有测试/调用方字面量改动，也避免 `Machine` 内含 `DeepMachine` 再内含 `Machine` 的递归尺寸问题）；全部深度运行状态持久化在唯一的 `MachineState.deep: DeepRuntime` 字段（7.5 中个别处提到的 `deep_state` 统一归并到该 `deep` 字段，与 8.2 节“`state` 含 `deep`”一致）。
- `DeepMachine` 以无状态子例程形式实现于 `deskrawl-managed/src/deep/`（`machine.rs` 编排与全局分支、`bucket.rs` 桶执行器、`settings.rs` 设置校验、`equip.rs` 换装规划、`disposition.rs` 分桶规划与暴露检查、`target.rs` 选图纯函数、`types.rs` 领域与状态类型）。`Machine::tick`/`Machine::command` 在 `settings.deep.enabled == true` 时分流到 `deep::tick_deep`/`deep::command_deep`；`deep.enabled == false` 时旧路径逐行不变（既有 69 个测试原样全过）。
- 不依赖 `Machine` 私有旧批量函数：`bucket.rs` 自带“加临时锁 → 白名单外暴露/硬保护/签名复核 → 批量 `perform`（或 `!auto_execute` 的旧 `make_plan` 走 `AwaitingUser` 人工步骤）→ 只解 `round.locked` 解锁”状态机，每个 tick 至多一次 `set_lock` 或 `perform`；`round.locked` 只记录本次 `LockOutcome::Written` 新加上的锁（`NoOp`/已锁不记入）。`disposition.enabled == false` 的旧非分桶计划在第 4 步复用同一桶执行器（`legacy_plan = true`，跳过 `unlocked_outside_affected` 而保留 `unprotected_hard_items` 与签名复核），完成后直接进第 5 步；开启自动执行的前提是 `auto_execute == true`、无 `write_refusal` 且 `drag_confirmed() == true`。
- `DeepRuntime` 中 `pending_native`、`equip_queue`、`bucket` 等队列/瞬时状态加 `#[serde(skip)]` 不跨重启持久化；`restore_state` 遇到任一 M13 活动状态一律恢复为 `Paused`、`pending_native` 清空并写明“应用重启，已安全暂停，请确认游戏状态后点击继续”，点继续后从 `Checking` 重新评估。
- `stop_after_return_town` 语义严格为“完成一局后回城整理再停”：启动时位于城镇的首次 `Checking` 整理仍正常入图开刷（`InCombat` 完成检测时把 `settle_intent_after_town` 置为 `StopAfterSort`），避免一启动就直接停止不入图；时间预算/`max_cycles`/`ReturnTownAndStop` 触发后均转入 `ReturningTown` 并完成整理后以 `StopOutcome::ReturnedToTown` 停止。
- `MachineState` 新增 `Status` 9 个变体与 `StopOutcome::ReturnedToTown`、`Command::ReturnTownAndStop`；`NativeResult` 增加可选 `refusal_kind` 结构化拒绝短标签（如 `entry_requirements_failed`/`unclaimed_loot`/`cooldown_or_not_ready`/`item_not_found`/`difficulty_locked`/`safety_gate`），宿主映射 `RefusedReason` 时填入，状态机据此精确分支而不解析中文文本；`partial_equip` 与 `safety_gate` 在状态机统一投递入口 `dispatch_once` 即拦截暂停。

---

## 8. `deskrawl-app` 与前端接入规范

### 8.1 宿主侧原生执行后端（`crates/deskrawl-app`）

- 在 `deskrawl-app` 实现一个包装器或扩展 `ManagedBackend`（`app/managed.rs` 中现有的托管后端实现类型）的 `perform_native` 与 `equipment_summary` 方法：
  - `equipment_summary`：调用 `connection.character_equipment()`（只读，已有 API）转换为 `EquippedSummary`（按 `EquippedSlot` 的 `uid`、`instance` 词条、`slot_value` 填充；`slot_name` 用 `EquippedSlot.slot`）。失败返回 `ManagedError::Read`。
  - `Observation.maps`：后台定时（如每 5 秒缓存一次，避免每 500ms `tick` 都全量重算 `farm_sample`——`farm_sample` 较重，`map_candidates` 应单独做轻量只读采集缓存 5 秒 TTL；地图元数据如 `prereq_exact` 在完成通关后需要及时更新，5 秒 TTL 足够快）从 `connection.map_candidates()` 获取；`Observation.world_difficulties`/`equip_slot_ids`/`hero_classes` 从 `connection.catalog()` 或 `enum_constants` 在连接建立时缓存。`Observation.status` 沿用 `game_state()`（含 6.1 新字段）。
- `perform_native` 真实流程（`Win32Executor` 会话管理）：
  1. 检查第 0.3 节宿主侧安全门（`auto_execute`、`drag_confirmed`、`writes.allow_online`、鼠标左键未按下）；`DryRun` 模式允许只发 `Probe` 不调用任何游戏方法（为以后单步预演留接口）。
  2. 若动作是 `Apply`：先完整备份存档目录（调用现有 `store.backup_game_saves(&dirs, &context)`，参考 `managed.rs:1065` 取目录与上下文方式）。备份失败立即返回 `BulkOutcome::Refused`（带中文原因）并写 `NativeReceipt`。
  3. 投递前宿主只读复核：若是 `EquipItem` 或 `OpenNextChest` 且调用方传了 `expected_signature`，读取当前背包算摘要必须一致；若是 `EnterMap` 检查当前 `GameStatus` 非忙。
  4. 会话复用：在应用结构（或托管执行器状态结构）中保存可复用的执行器会话 `native_session`（类型与 `self.executor.open_session` 返回的会话类型一致）及其 `(pid, adapter_digest, managed_armed: bool)`：
     - 无会话、PID 变化或上次发送返回错误/超时 → 关闭旧会话（尽力 `Unload` 释放），重新 `open_session(pid, dll_path)`（沿用 `check_executor_ready` 与 DLL SHA-256 核对），发送 `Probe` 确认组件响应正常。
     - 若 `!managed_armed`：从 `ActionsFile` 构造 `ManagedArmPayload`（`adapter_id` 与现有 `Arm` 使用同一标识、`assembly_size`/`assembly_mtime` 来自 `ready` 对象、`managed: actions.managed.clone().unwrap()`——若 `actions.managed` 为 `None`，返回不可用中文原因“当前 actions.json 未包含 M13 原生动作识别结果（managed），请在本机模式重新识别生成”），发送 `ExecCommand::ArmManaged(payload)`；`Resp.outcome == Ok` 且 `resp.managed_armed`（或检查 `FLAG_MANAGED_ARMED`）为 true 时标记 `managed_armed = true`。
     - 发送具体业务 `Command`（由 `NativeAction` 经纯映射函数转换），`expected_signature` 按 `NativeRequest.expected_signature` 填入，`deadline_ms = monotonic_ms + 10s`（组件单回调均为毫秒级同步托管调用，10s 宽裕）。`send` 超时常量沿用 `DONE_TIMEOUT`（10s）。
     - 会话保持映射与钩子长驻（不每次 `Unload`——保持钩子挂载以接受后续请求；托管停止、应用关闭或用户点击卸载执行器时走现有 `Unload` 并关闭会话清理钩子）。注意：`Arm`（M8 批量）与 `ArmManaged` 在同一块 v3 共享内存的不同 `Command` 序号槽顺序执行，互不冲突；若同一个 `Win32Executor` 同一时刻只允许一个活跃会话（单钩子），则托管会话复用同一个 session 对象：既有的 `perform` 每次自行 `open_session` 会冲突！**必须核实 `Win32Executor::open_session` 是否支持多会话或全局单会话互斥**。
       - 定案安全方案：若 `open_session` 是全局互斥/单钩子设计（安装全局钩子并独占共享内存文件映射），则深度托管会话期间所有执行器投递（无论 `perform` 批量还是 `perform_native` 原生）**共用同一个长驻会话实例**，放入 `App` 内一个 `Mutex<Option<SharedExecSession>>` 或托管后端内部的共享会话管理器，并由 `app.begin("executor")` 现有互斥机制串行化（`begin("executor")` 已保证同一时刻只有一个 executor 操作）。实现时在 `deskrawl-app/src/app/managed.rs` 核对 `self.executor` 的会话管理：优先让 `perform_native` 复用托管后端已有的会话获取方式，长驻复用一个 `Session`（首次 `open_session` 后缓存于后端字段中；每次 `send` 前若 `session` 失活或序号失配则重连 + 重新 `Arm`/`ArmManaged`）。如果 `Session` 类型不可跨 async `await` 持有锁，则在 `spawn_blocking` 内完成整次“开/复用会话 → ArmManaged（必要时） → send”同步流程（参考现有 `perform` 在阻塞任务中运行会话的模式，`managed.rs` 注释说明 `perform` 慢速执行不持有 `managed` 锁）。规范写清：所有会话操作在阻塞线程中同步执行，不跨 `.await` 持有非 `Send` 或锁守卫。
  5. `SendOutcome::TimedOut` → `NativeResult.outcome = BulkOutcome::Unknown`（`check_game = true`，前端醒目提示用户进游戏查看，状态机绝不重发）；`NotClaimed` → `NotStarted`（可退避有限重试）；组件返回 `ProtoOutcome` 映射：
     - `Outcome::Ok` → `BulkOutcome::Ok`；
     - `Outcome::NoOp` → `BulkOutcome::NoOp`；
     - `Outcome::NotStarted` → `BulkOutcome::NotStarted`；
     - `Outcome::Refused(r)` → `BulkOutcome::Refused`（`detail` 用中文原因函数 `refused_reason_text(r)` 映射：`DifficultyLocked` →“目标难度超出当前可用上限”、…、`CooldownOrNotReady` →“冷却中或当前时机未就绪（未产生效果）”等 1–17 全量中文映射）；
     - `Outcome::Failed(FailureReason::PartialEquip)` → `BulkOutcome::Failed` 且 `NativeResult.partial_equip = true`（同时若 `outcome != Ok` 但 `returned_b` 为 `3..=5` 也置 `partial_equip = true`），让状态机直接读布尔字段而无需解析文本。
     - `Outcome::Failed(_)` 其他 → `BulkOutcome::Failed`；`Outcome::Unknown` → `BulkOutcome::Unknown`。
  6. 写 `NativeReceipt`（`store.write_receipt`）与 `action_log` 日志（`self.log("executor", "native", ...)`，只记中文动作名与结果，不记内存地址或物品 uid 原文）。

- **批 5 实现落点补充**（2026-12-26 落地定案）：
  - `App` 内缓存 `native_session: Mutex<NativeSessionCache>`（长驻会话 + `managed_armed` + `(pid, adapter_id, assembly_size, assembly_mtime)` key）与独立的 `native_meta: Mutex<NativeMetaCache>`（枚举表按会话缓存一次，地图候选 5 秒 TTL），避免 `observe` 被慢投递阻塞。`execute_native` 全程在 `begin("executor")` 操作槽内串行执行；旧 `execute_bulk`、仓库搬运在 `open_session` 前统一调用 `close_cached_native_session()`，托管 `Pause`/`Stop`/`Reset` 与 `deep.enabled=false` 保存时同样先关闭缓存会话，保证任意时刻只有一个 `WH_GETMESSAGE` 钩子挂载。
  - `NativeReceipt` 固定 `kind: "executor_native"`、`source: "executor"`、`schema: 1`：既不进 M7 `applied_before`（要求 `source != "executor"` 不满足）也不触发 D-023 `bulk_applied_before`（要求 `kind == "executor"` 不满足），同时作为普通回执出现在 `/receipts` 列表与前端 `check_game` 提示中，不污染 `managed` 轮次回执列表。
  - 门禁拒绝（`auto_execute=false`、`drag_confirmed=false`、鼠标左键按下、在线未开 `allow_online`）与投递前只读复核拒绝（`EquipItem`/`OpenNextChest` 背包摘要与期望不符 `inventory_changed`、`EnterMap` 时 `portal_casting`/`scene_switch_busy` 为 true 的 `scene_busy`）均在备份与装钩子**之前**返回，不写回执也不回填 `result.receipt`（`result.receipt` 仅在回执持久化尝试时回填）。`save.saving`（`save_busy`）与备份失败（`safety_gate`）写 `Refused` 回执但不装钩子、不发游戏命令。
  - 因组件 `rt.inventory_digest()` 固定返回 `None`（D-024），宿主发往组件的原生请求协议字段 `expected_signature` **恒为 0**（由组件拒绝一切非零签名的保护不会误伤原生动作），背包一致性由宿主投递前 `inventory_signature` 只读复核与 `expected_signature` 参数（宿主摘要 hex 对应的 u64）控制。
  - 回执写入失败只记 `receipt_failed` 操作日志并正常返回动作结果（不丢结果）。前端 `managed.js` 额外导出 `deepRiskySettings(settings)`（与服务端 `deep_risky` 条件一致）供 `view-managed.js` 合并风险确认弹窗并传 `confirm_risk: true`。
  - **实机验收后补强的两处组件底层细节**（均经真机 `ArmManaged` 与 WER/minidump + `RuntimeInvoker` 反汇编证据确认）：
    1. `Il2cppRuntime::find_field_at_offset(class, offset, is_static)` 增加 `is_static` 参数并在 `il2cpp_class_get_fields` 迭代候选时先比对 `FieldAttributes.Static` 再比对 `il2cpp_field_get_offset`：IL2CPP 静态字段偏移是静态块相对偏移，会与实例字段偏移数值重叠（例如 `SaveSystem` 首静态字段与某实例字段同偏移数值时，不按 `is_static` 过滤会匹配到 2 个候选返回非唯一）。`FakeRuntime`/`ManagedSim` 同步按 `is_static` 过滤并保留同属性多候选非唯一拒绝语义。
    2. `ProcessRuntime::invoke` 的 `Arg::Ref` 引用参数槽在 `void** parameters` 数组元素中**直接放 `Il2CppObject*` 对象指针本身**（`h.0 as Ptr`），**不能传 `&ptr` 指针变量的地址**：从 `GameAssembly.dll` 真实 `RuntimeInvoker` 机器码核对，引用类型形参槽由 invoker 以 `mov reg, [params + 8*i]` 直接读入方法参数寄存器（不二次解引用），值类型形参槽才以 `mov eax, [reg]` 解引用一次。此前给引用槽传 `&ptr` 导致原生方法把栈上地址当成托管字符串对象并沿伪类指针虚表槽 `call` 到地址 `0`，引发 `0xC0000005`（取指访问违例）/`0xC000041D` 终止进程。修正后 `EquipItem` 双链与 `ReturnTown` 读条、`ReconnectSlot` 均在真机正常返回。`ReturnKind::{Bool,Int32,Int32Pair}` 继续按装箱值类型拆箱（`il2cpp_runtime_invoke` 内部对值类型返回值调用装箱函数后返回对象指针，已反汇编核实）。

### 10.4 M13 实机验收执行记录（2026-12-26，本地 `Local` 角色，D-015 / D-016）

- 验收基线：在隔离 `git worktree`（HEAD `b641b01` + 仅 M13 的 71 个文件，不含工作区其它外部未提交改动）构建的宿主验收驱动与 release `deskrawl_executor.dll`；专用隔离 `CARGO_TARGET_DIR` 避免与主工作区依赖指纹串扰。开始前在仓库外目录做独立整目录冷备份并核对文件数非零；每次 `execute_native` 内部均按 D-016 先做 `backup_game_saves`（失败即拒绝不装钩子）并写 `NativeReceipt`（`kind=executor_native`、`source=executor`）。未在隔离 Store 之外保存任何测试规则（Step 11 所需的 1 条保留测试规则仅写入隔离数据目录）。
- D-015 只读核对：`GameStatus` 9 个新字段全部读取成功且 `issues` 为空（本地角色 `cloud_pending` 恒 false，`carriage_items` 只读真实载货列表），`map_candidates` 返回全部地图（含 2 张世界首领、1 张神话），`discover_executor_entries` 自动挂载 `managed`（31 方法 / 8 单例 / 29 字段 / 13 常量全部唯一识别，载荷编码约 17.6 KB 远低于余量阈值）。
- D-016 单步结果（本机 `Local` 角色）：
  - 步骤 0 `Probe` + `ArmManaged`：`Ok`、`main_thread_ok=true`、`managed_armed=true` 且二次 `Probe` 保持 `managed_armed=true`，关闭会话 `Unload` 干净（`unload_ok=true`、`module_gone=true`）。
  - 步骤 1/2/7 地面拾取：真实地面掉落从 4 件分单批拾取（`PickupGround` `Ok [2,0]` 与 `[1,0]` 批次），背包对应增加，原有装备 uid 全部保留、锁定状态未变；地面清空后后续 `EnterMap` 原生 `UnclaimedLoot` 防丢货门禁核验符合预期。
  - 步骤 2 马车收取：车上残留已销毁引用经 `CarriageCollect` 原生剪枝清理（`NoOp` 路径），装备零丢失。
  - 步骤 3 开箱：验收时背包全为装备无宝箱，`OpenNextChest` 返回 `NoOp` 且背包 0 变动；锁定箱双锁过滤由批 2 离线 56 项组件测试覆盖（未向背包伪造宝箱）。（真实宝箱双锁过滤已于 2026-12-27 补验，见下）
  - 步骤 4 换装双链：`EquipItem` 空槽链返回 `Ok (returned_b=2)`、有旧装链返回 `Ok (returned_b=1)`，目标槽穿戴 uid 回读精确一致，背包+穿戴全部 uid 多重集合前后完全相等（零丢失），`partial_equip=false`。
  - 步骤 5 切难度：当前难度 `NoOp`；超上限难度返回 `Refused` 且 `refusal_kind=difficulty_locked`，只读 `selected_difficulty` 不变。
  - 步骤 6 入图与回城：`EnterMap`（普通图）进入目标图 `GameArea=Combat`、`active_map_key` 一致且连续两次稳定；`ReturnTown` 读条 `portal_casting=true`（`Channeling`）后正常落到 `Town` 且 `portal_casting=false` 稳定。首轮实测曾发现角色处于游戏**原生自动推进**（`AutoRunMode=NextStage`）连续跳图状态时读条会被打断——根因是结算面板自动推进倒计时到期只查场景内部开关、不查传送读条状态，`NextStage` 直接调底层换图入口切到下一图。该问题已由 D-036 修复（新增 `get_auto_run`/`set_auto_run`/`settings_manager` 与 kind 19 命令，`ReturnTown` 发起前与已在读条 `NoOp` 分支均先压 `AutoRunMode=Off`，`DeepMachine` 入图/战斗前也主动压制）。修复后专项实机回归：显式把 `AutoRunMode` 设为 `NextStage` 后在普通图发起回城，读条全程无跳图稳定落到 `Town`；读条途中外部重新开启 `NextStage` 再调 `ReturnTown`（返回 `NoOp` 子码 `2`）同样立即把模式压回 `0` 并正常落到 `Town`。
  - 步骤 8 神话入图门禁：当前 `max_difficulty=Normal`（未达神话难度门槛），`EnterMap(MythicDungeon, tier=1)` 返回 `Refused` 且 `refusal_kind=entry_requirements_failed`，角色仍在 `Town`，未强行重试。（神话入图正向已于 2026-12-27 补验，见下）
  - 步骤 9/10 负向门禁与重连正向：非 `Dead` 状态 `RecoverDeath` 安全拒绝不调用复活；`Playing` 中 `ReconnectSlot` 返回 `Refused(wrong_game_state_or_area)` 不切换角色；重启游戏回到主菜单后调用原生 `ReconnectSlot`（`Local`、槽位序号 0）以 `newCharacter=false` 一次成功加载回原角色（`hero_class` 与断线前一致、`online=false`、落到 `Town`）。`auto_reconnect` 配置默认 false 已核验。未在活体角色上强做自杀式死亡循环测试（避免不必要局损失）。
  - 步骤 11 深度托管短时运行：开启分桶 `common=deposit`（其余品质含 `divine` 均 `keep`）+ 仅 1 条隔离保留规则，从 `Run` 经 `stabilizing → town_native_prep → unlocking_batch → entering_map → stabilizing → in_combat → … → town_native_prep → stopped` 完整走通入图、战斗、回城整理与临时锁清理；发出 `ReturnTownAndStop` 后最终 `Stopped` 且 `stop=returned_to_town`、`area=Town`。全部初始装备 uid 在背包与仓库合并集合中 100% 保全（未命中普通桶按配置入库至仓库），桶后临时锁全部清理（0 残留锁定），回执备份齐全。

#### 10.4.1 2026-12-27 补验记录（本地 `Local` 角色，D-016；验收目录 `deskrawl_auto-acceptance/m13-fill-20261227`）

上轮验收遗留三项本地可补的缺口（步骤 3 无实物宝箱、步骤 8 难度上限未达神话门槛、步骤 9 未走死亡正路径）。经维护者授权，本次先在完整备份后直接修改离线角色存档，补验完成后已恢复原存档并重新载入本地角色（难度与物品栏均回到修改前状态，游戏停在 `Town`）。存档修改仅用于本地验收夹具，不改动任何产品代码路径：

- **存档夹具**：先正常关闭游戏让存档落盘并整文件备份；按游戏自身存档读写路径（`SaveSystem` 读写在 `Assembly-CSharp` 内的加密封装，结构为版本魔数头 + HMAC-SHA256 + IV + AES-256-CBC/PKCS7，密钥由程序内字符串字面量经 SHA-256 派生）解密，再仅修改三处：① `WorldDifficulty` 与 `HighestDifficulty` 设为最高难度 `Inferno1`；② `CompletedMaps` 补齐全部普通地图在 `Normal` 与 `Inferno1` 的完成键（格式沿用游戏完成键规则 `地图键 + 分隔符 + 难度名`）；③ 背包注入 3 个带合法实例记录的消耗品宝箱（1 个槽位锁定、1 个实例锁定、1 个未锁定，内容物为空）。重新加密并以游戏能正常加载的方式写回后启动游戏，在主菜单经原生 `ReconnectSlot(Local, 0)` 一次成功载入角色。
- **难度门槛**：重载后只读状态 `selected_difficulty=Inferno1`、`max_difficulty=Inferno1`；地图候选中神话图 `mythic_min_diff_ok=true`、`mythic_max_unlocked_tier=1`、`material_ok=true`。
- **步骤 8 神话入图正向**：`EnterMap(MythicDungeon, 1, require_town=true)` → `Ok (returned_a=1, returned_b=1)`；连续两次稳定确认 `GameArea=Combat`、`active_map_key=MythicDungeon`、`mythic_target_tier=1`；随后 `ReturnTown` → `Ok (1,1)`，稳定回到 `Town` 且 `portal_casting=false`。
- **步骤 5 切难度正向**：`SetDifficulty(0)` → `Ok (0,1)` 且 `selected_difficulty=Normal`；`SetDifficulty(2)` → `Ok (2,1)` 且 `selected_difficulty=Inferno1`。
- **步骤 3 真实宝箱双锁过滤**：三只宝箱分别在槽位 1（槽位锁定）、槽位 2（实例锁定）、槽位 3（均未锁定）。执行 `OpenNextChest{min_slot_plus_one:0}` → `Ok (returned_a=3, returned_b=1)`：仅未锁定箱开启并消耗（该格清空），两个锁定箱格子保持 `count=1` 且锁定字段不变；再次执行 `OpenNextChest{0}` → `NoOp (0,0)`，前后两次快照完全一致（第二只锁定箱未被误开）。
- **步骤 9 死亡恢复正路径**：`Normal` 难度下经 `EnterMap` 进入 70 级普通图 `Volcano7`，等待角色被击杀（`player=Dead`）后：① `RecoverDeath{retreat:true}` → `Ok (1,1)`，稳定回到 `Town` 且 `player != Dead`；② 再次入图等待死亡后 `RecoverDeath{retreat:false}` → `Ok (0,1)`，短时内 `player` 脱离 `Dead`（复活读条 `Channeling`）；③ 复活后被高等级怪再次击杀，用 `RecoverDeath{retreat:true}` 收尾稳定回 `Town`。
- **回执与备份**：上述全部原生动作均生成 `kind=executor_native`、`source=executor` 回执，回执内 `backup.files > 0` 且 `schema=1`（逐次 D-016 存档备份）；验收证据与解密后的存档夹具留存在仓库外验收目录。

仍待在线角色的项：M12a 在线非空 `RunPlan` 首采、M13 在线角色子集验收（均需在线角色，本地角色不产生对应数据）。

### 8.2 路由与设置接口（`crates/deskrawl-app/src/routes.rs`、`app/managed.rs`）

现有路由全部保留复用，**无需新增大量路由**：
- `GET /managed`：返回 `managed_json`，其中 `settings.deep` 包含全部深度设置，`state` 包含 `status`（含新状态 snake_case 值）、`reason`、`stop`（含新停止原因 `returned_to_town`）、`deep`（只读状态摘要，供前端显示当前地图游标、神话层数、重连次数与退避剩余秒数、当前待核验动作、桶进度）。注意对外 `managed_json` 里的 `state` 直接序列化 `MachineState`（含 `deep`），大小保持精简（`equip_queue` 在 `MachineState.deep` 持久化项里序列化或 `#[serde(skip_serializing)]` 仅内存缓存——为重启安全，`equip_queue` 不必持久化：给它加 `#[serde(skip)]`，恢复后 `Paused` 继续时进入换装步重新规划，更安全！同样 `dispo_buckets` 可持久化因为它决定恢复桶位置；但恢复一律 `Paused`，用户点继续后从当前安全步重新评估。规范定案：`DeepRuntime` 中所有队列/临时候选缓存字段加 `#[serde(skip)]`，只持久化标量游标/计数/时间戳与 `pending` 概要——`pending_native` 也不持久化跨重启重发，加 `#[serde(skip)]`，恢复即清）。
- `POST /managed`：接收设置 JSON。检查请求体：现有 `managed_set_settings(settings: ManagedSettings, confirm_risk: bool)` 反序列化 `ManagedSettings`（`deny_unknown_fields`）。`validate_with_catalog` 与基础 `validate` 同时跑；**风险确认扩展**：当 `settings.deep.enabled == true` 且（`auto_execute == true`）或 `auto_reconnect == true` 或 `auto_open_chests == true` 时，若 `confirm_risk != true` 返回现有风险确认提示结构（提示文案更新为包含深度托管原生动作风险说明：“开启深度托管后将自动调用游戏函数执行拾取、回城入图、开箱、换装、按品质处置等操作，每次真实写入前会自动完整备份存档目录；换装与开箱请先在城镇小步验证”）。`auto_reconnect` 开启但未填模式或槽位序号直接返回校验错误。
- `POST /managed/stop`：保留现有停止语义（立即请求停止，安全时回滚未提交锁）；**新增支持 JSON body `{ "after_town": true }` 或复用新路由** `POST /managed/return-stop`（无 body，调用 `Command::ReturnTownAndStop`）——定案新增一条小路由 `.route("/managed/return-stop", post(managed_return_stop))` 调 `Command::ReturnTownAndStop`（需在 `Command` 枚举加此变体，旧 `Command` 变体不变）。前端提供按钮“回城整理后停止”。

### 8.3 前端（`crates/deskrawl-http/web/assets/managed.js`、`view-managed.js` 与 `app.css`）

- `managed.js` 纯函数更新（供 `node --test` 单测）：
  - `managedStatusText` 补充新状态中文标签：`stabilizing`“切场稳定确认中”、`entering_map`“进入目标关卡中”、`in_combat`“刷图进行中”、`advancing_mythic`“神话裂隙推进中”、`recovering_death`“死亡恢复中”、`returning_town`“主动回城中”、`town_native_prep`“回城原生整理中”、`unlocking_batch`“清理批次临时锁定中”、`reconnecting`“断线自动重连中”。
  - `managedActions(state)` 对这些新状态返回 `canPause: true, canStop: true, canEdit: true, hotReload: true, canRun: false, canReset: false`（与现有运行态规则一致；`Stopped` 时 `canRun: false` 与现有规则一致——注意现有 `managedActions({status:"stopped"}).canRun` 为 `false`，要重新开始需先 reset，`Idle` 才可 run；前端在“回城整理后停止”结束为 `stopped` 后显示“重置后可再次开始”提示）。
  - `settingsFromInputs` 支持新表单字段并输出 `deep` 嵌套对象：地图 ID 输入自动 trim 校验字符集提示、5 档品质下拉（`keep/sell/salvage/deposit`；神圣档禁用 `sell/salvage` 选项或选中时前端拦截提示）、满仓策略、自动换装门槛/部位跳过复选框/暗金职业多选、自动重连开关与模式/槽位序号（重连开关打开时若模式或序号为空，禁用提交并提示必填）。`settingsFromInputs` 中所有数值字段严格转数字并拒绝 `NaN`。
  - 页面轮询间隔：托管运行中已有轮询（保持现有间隔即可，新状态文本实时刷新）；展示 `deep` 进度摘要（当前地图 ID、目标难度、神话层数、本图死亡次数、重连尝试次数）。
- `view-managed.js` 新增“深度托管（M13）”折叠/分区卡片（放在现有批量托管设置下方，默认折叠或简洁分组）：上面全部设置项的原生表单控件，危险/自动项（自动换装、自动开箱、5 档品质处置、自动重连、深度托管总开关、自动执行）默认全部未勾选关闭；自动重连旁显著提示“需填写角色模式（Local/Online）与角色槽位序号（从 0 起），在线模式还需开启允许在线角色写入”。
- `web-tests/managed.test.mjs`：新增测试覆盖新状态 `managedActions`、状态中文标签、`settingsFromInputs` 对 `deep` 字段的解析与校验（神圣品质禁止卖/分解、重连缺模式/序号校验、双图 ID 相同拒绝、地图 ID 非法字符拒绝）。

---

## 9. 离线模拟与失败注入测试矩阵

所有测试使用虚构数据，不打开真实游戏进程（单测环境无 `DESKRAWL_GAME_DIR` 也必须全部通过）。目标新增测试数**不少于 160 个 Rust 测试 + 25 个 Node 测试断言用例**。

### 9.1 `deskrawl-exec-proto`（目标 ≥ 35 个新增测试）

- `layout.rs` 编译期断言与单元测试：`SHM_SIZE = 32768`、各偏移首尾相接不重叠、`OFF_MAP_ID + 64 == OFF_RESERVED_180`、`OFF_RESERVED_180 + 76 == 256`。
- 命令编码/解码 round-trip（`Request::encode` → `decode` 逐字段相等且缓冲区逐字节一致）：全部 11 个新命令的合法边界值（最小/最大允许值）。
- 拒绝用例（每条独立测试断言对应 `ProtoError`，且编码失败时缓冲区不被部分写入）：
  - `map_id` 为空（`len=0`）、超长（65 字节）、含小写合法外字符如空格/点/斜杠/中文/NUL/`..`；`map_id` 尾部非零填充；非 `EnterMap` 命令带 `map_id`；
  - 各命令不该非零的参数槽非零（逐一覆盖 `arg/p0/p1/p2/p3`）；`PickupGround`/`CarriageCollect` 的 `max` 为 0 或 65；`ReturnTown.mode`、`MythicAdvance`/`RecoverDeath`/`EnterMap.require_town` 参数为 2；`OpenNextChest` 超 4096；`EnterMap` 非 `require_town` 0/1 值；
  - 非 `Arm`/`ArmManaged` 命令载荷区非零；`ArmManaged` 载荷带非零 `arg`；未知 kind（19 等）拒绝；旧 v2 `MAGIC`/`version=2` 块报 `BadMagic`/`UnsupportedVersion`；`FLAG_MANAGED_ARMED` 与 `FLAGS_KNOWN` 往返。
- `ManagedActions`/`ManagedArmPayload` 校验：
  - 完整合法样本 `to_json`/`decode` 成功且长度 `< PAYLOAD_MAX_JSON - 4096`；
  - 数量不符（31 方法 / 8 单例 / 29 字段任一少一项或多一项）、key 重复、未知 key、`is_static` 与 key 不符、静态字段标在非静态字段上、`args` 非空、`field_offset` 为 0 或 ≥65536、`open_chest` 参数个数非 3 或第 2 参非 Boolean、第 3 参空串/NUL、`constants` 负数或交叉相等冲突、`reads.save_busy` 非法；`ManagedActions` 里未知 JSON 字段被 `deny_unknown_fields` 拒绝。
- `RefusedReason`（1–17）与 `FailureReason`（1–4）全值编码/解码与非法组合（结果码 0 但 reason 非 0 等）拒绝；`block.rs` 随机字节 fuzz 测试扩展到新区域长度（不 panic，非零保留位必拒）。

### 9.2 `deskrawl-executor`（目标 ≥ 50 个新增测试，全部基于 `FakeRuntime`）

- `FakeRuntime` 扩展：支持 `ObjectHandle` 虚拟内存对象表（含类、存活标志 `alive`、字段 map、数组元素、字符串值、`List` items/size），支持 `read_bool/read_i32/read_ref/array_len/array_ref_at/list_snapshot/string_new_ascii/object_alive/static_self_field/param_is_reference` 和 `Arg::Bool/Ref`、`ReturnKind::Object` 的完整模拟与调用次数记录（`invoke_log`）。
- `ArmManaged` 成功与失败：重复 `ArmManaged` 原子替换（新失败保留旧可用集合）、程序集大小/mtime 不符拒绝、`code_sha256_16` 不符拒绝、`token` 错拒绝、`param_is_reference(2)` 为 false 时 `open_chest` 拒绝、字段 `value_type` 不匹配拒绝、静态字段属性错拒绝、单例静态字段非 `self_typed` 拒绝；主菜单下单例对象为 null 时 `ArmManaged` 仍成功而执行命令返回 `ReceiverMissing`。
- 与 `Arm` 隔离：仅 `Arm` 未 `ArmManaged` 时发新命令返回 `Refused(NotArmed)` 且不调用任何游戏方法；`Unload` 清空两者；`ArmManaged` 不破坏已 `Arm` 的批量集合；`Probe` 同时报告两类状态。
- **11 个原语正常路径测试**：`PickupGround`（空列表 NoOp、部分满保留继续、达 `max_pickups` 提前停止）、`CarriageCollect`（只读真实载货列表、过滤已拾取、调 `carriage_prune` 一次、背包满不丢物）、`OpenNextChest`（跳过 `slot.Locked`、跳过 `gen.Locked`、`gen` 查不到跳过、只开第一个候选一次、`open_chest` 返回 false 映射 `CooldownOrNotReady`、无候选 `NoOp`）、`ReturnTown`（已在城镇 NoOp、读条中 NoOp(b=2)、正常发起、`mode=1` 取消读条）、`EnterMap`（普通图材料检查 false 不调 `travel_to_map`、神话图 `mythic_tier` 边界 1/100/0/101 拒绝、神话 `EnterMap` 原生入图后层数回读一致成功/不一致 `NativeRejected`、`map_id` 解析失败 `ItemNotFound`、地面掉落非空 `UnclaimedLoot`、战斗图 `require_town` 拒绝）、`SetDifficulty`（相同 NoOp、超上限 `DifficultyLocked`、成功后静态字段已写、写入后未变 `NativeRejected`）、`EquipItem`（覆盖神圣拒绝、源格锁定拒绝、`Count != 1` 拒绝、6 个原生校验各自为 false 时均不写、黑雾反向布尔 true 拒绝、戒指冲突反向布尔 true 拒绝；完整空槽链成功 `returned_b=2`、有旧装链成功 `returned_b=2`/`1` 核对 `inventory_add` 参数为 `(old_item,1,old_uid)`、第 3 步后 uid/item 核对失败拒绝清格 `NativeRejected`、`inventory_clear` 异常中止不再调 `inventory_add`、`inventory_add` 返回 false 报 `PartialEquip` 且 `returned_b=4`）、`MythicAdvance`（守卫为 true 拒、云未决不调用、成功守卫置位返回 Ok、未置位 `CooldownOrNotReady`）、`RecoverDeath`（非 `Dead` 状态拒绝且不调用、`revive_restart`/`death_return_town` 分别按 `retreat` 调用一次）、`ReconnectSlot`（非 `MainMenu` 拒绝、进游戏忙拒绝、Online 连接状态非 Connected 拒绝、Local 不要求云端连接、槽位记录 null `ItemNotFound`、成功调用时第一参严格为 `Bool(false)`）。
- **失败注入测试**：每个 `invoke` 调用点分别注入 `ManagedException`（断言后续写步骤调用次数为 0！）、注入返回值形状不符（`Void` 代替 `Bool` 等）返回失败而不 panic；`read_bool`/`read_i32`/`read_ref` 返回 `None` 时一律按拒绝处理不盲写；`inventory_digest` 返回 `None` 且 `expected_signature != 0` 时拒绝；存档忙（`save_system_busy` 返回 true 或 None）所有命令一律 `Refused(SaveBusy)` 且 `invoke_log` 为空；超时过期请求拒绝。

### 9.3 `deskrawl-game`（目标 ≥ 20 个测试，使用已有模型夹具/合成模型）

- 静态识别（用项目现有测试夹具或按模型构造的内存 `GameModel` 单元测试模式）：29 字段/31 方法/8 单例/13 常量识别规则在候选 0 或 2 个时返回带规则名的 `NotFound`/`NotUnique`；源码 lint 测试扫描 `managed_entries.rs` 源码文本确认不含任何已知混淆类名/字段名字面量（可与现有 `executor_entries/tests.rs` 的干净断言风格一致）。
- `game_state` 新字段只读解析测试（内存假读取器）：`carriage_items` 只读真实载货列表、不把候选临时列表算入；`cloud_pending` 在 `Local` 下恒 false；`map_completion_shown`/`completion_shown` 区分；读取失败记 `issues` 不中断其他字段。

### 9.4 `deskrawl-managed`（目标 ≥ 45 个测试，`SimBackend` 扩展支持 `perform_native` 模拟状态机）

- `DeepSettings` 默认值安全测试：`deep.enabled == false` 时，旧 `Machine` 跑完现有全套模拟测试场景结果与 M10b 完全一致（不破坏现有测试就是最大回归保障）。默认值下所有 `auto_*` 均 false、`divine` 为 `Keep`、所有 `disposition` 为 `Keep`、重连默认 false 且 `None`。
- 设置校验测试：`divine` sell/salvage 拒绝；双图 ID 相同/为空/非法字符拒绝；`mythic_max_tier < mythic_start_tier` 拒绝；`min_power_gain` NaN/无穷/负数拒绝；重连开启缺 `mode` 或 `slot_index` 拒绝、`mode = "online"` 小写拒绝；`stabilize_samples` 越界拒绝；`serde(deny_unknown_fields)` 生效；旧 JSON 文档加载后 `deep` 为默认安全值。
- 换装规划纯函数测试（覆盖至少 20 个用例）：神圣品质候选无论词条多强都绝不入选；`RandomEquipment` 跳过；背包锁定格跳过；`skip_slots` 跳过指定部位；`legendary_classes` 暗金职业过滤（匹配/不匹配/空列表）；`min_power_gain` 门槛（低于门槛不换、空槽 delta 大于门槛入选、`delta == 0` 不换防震荡）；`require_counted_affixes` 时 `uncounted > 0` 跳过；双戒指 `Ring1` 跳过仍可规划到 `Ring2`、`Ring1/Ring2` 分别取 delta 最大者；同槽多候选去重取最大 `delta`；当前英雄职业掩码不匹配跳过。
- 品质分桶规划与临时锁测试（覆盖至少 12 个用例）：5 档分别配置 `sell/salvage/deposit/keep` 只影响未命中装备；`Match` 与 `Unknown` 同品质装备仍保留锁定；非本桶装备 100% 进入锁定列表；M10b 硬保护物品（金条/符文/黑雾/神圣/读取不完整）永不被出售分解；所需锁定超过 500 件时拒绝计划而不是截断 keeper；`unlocked_outside_affected` 检出任何未锁定非目标格；桶完成后临时锁只解 `round.locked` 不解用户原有锁（模拟器对比桶前后用户锁集合完全相等）；`DepositOnly` 在满仓时不执行 Sell/Salvage 桶并暂停。
- `DeepMachine` 全流程模拟与失败注入（至少 25 个端到端模拟测试）：
  - `single_map` 完整循环：城镇检查 → 入图投递一次 → 两次间隔 ≥500ms 稳定确认后进 `InCombat` → 普通完成信号 → 回城 → 切场残留期间连续采样不一致不推进（断言在 `portal_casting=true` 或 `scene_switch_busy=true` 时绝不整理/入图）→ 稳定后进 `TownNativePrep`（顺序：拾取→马车→开箱→换装→分桶）→ 再入图；核验每次原生投递间隔均经过回读。
  - `dual_map`：A/B 图交替顺序断言；游标不重复翻转。
  - `push_map`：通关后前置解锁下一关时自动进下一关，未解锁时停留刷最高已解锁关。
  - `cross_difficulty`：达 `runs_per_difficulty` 后先 `SetDifficulty` 后 `EnterMap`（调用顺序断言）；新难度 `EnterMap` 返回 `EntryRequirementsFailed` 时自动 `SetDifficulty` 回原难度并进入冷却；`SetDifficulty` 超上限拒绝后回退冷却。
  - `world_boss_first` / `mythic_first` 优先与冷却回退：首领配额耗尽或入图被拒后进入 10 分钟冷却并改刷基础策略，冷却到期后重新尝试；首领跨日 `used >= limit` 但组件原生检查通过时仍能正常进入。
  - 死亡回退：`Dead` 第一次投递 `RecoverDeath(retreat=false)`、恢复确认前不重复投递；连续死亡达 `max_deaths_per_map` 改用 `retreat=true` 并在回城稳定后强制执行一次地面拾取；回退次数超上限暂停。
  - 神话推进：结算显示时 `MythicAdvance` 只调一次；重刷层数不变、下一层 +1；累计 `mythic_town_every_runs` 次后回城整理再重进同层。
  - “回城整理后停止”：`stop_after_return_town`、用户 `ReturnTownAndStop` 命令、时间预算到达三种途径均回到城镇完成整理后进入 `Stopped` 且 `stop == Some(ReturnedToTown)`，绝不再次入图；用户在战斗图中请求停止后先完成回城整理才停。
  - 切场超时恢复：传送读条卡死超时先投递一次 `cancel` 读条恢复（只一次），再超时进入 `Paused`。
  - 断线自动重连：默认关闭时主菜单直接 `Paused` 不投递；开启后断线且模式匹配时按退避间隔投递（间隔未到绝不重发）；模式不匹配拒绝自动重连；槽位不存在立即暂停不重试；达到最大尝试次数暂停；成功后进 `Checking` 重新稳定确认而非直接重发刷图动作。
  - 自动换装失败注入：`PartialEquip` 立即暂停且不再发任何后续装备/锁定命令；`Unknown` 暂停且 `check_game` 回执提示检查。
  - `restore_state`：在 M13 各活动状态持久化恢复后一律为 `Paused` 且 `pending_native` 清空，点继续后重新走 `Checking`/`Stabilizing`。

### 9.5 `deskrawl-app` 与 HTTP/Node 测试

- `NativeReceipt` 序列化 schema/kind/source 正确、不含 uid 明文/地址偏移（`uid` 仅摘要），写回执失败不丢动作结果但记录日志；D-016 备份失败时 `perform_native` 不安装钩子、不发任何命令，返回 `Refused` 并写回执。
- `perform_native` 的在线门禁（`writes.allow_online=false` 时 Online 动作一律拒绝）、`auto_execute=false` 拒绝、`drag_confirmed=false` 拒绝；会话复用（第二次投递不重复 `ArmManaged`，会话断开后重连重新 `ArmManaged`）；`PartialEquip` 映射到 `NativeResult.partial_equip == true`。
- 路由测试（`crates/deskrawl-app/tests/` 或 HTTP 测试）：`POST /managed` 保存带 `deep` 的设置、读取回环一致；缺风险确认拒绝开启危险组合；`POST /managed/return-stop` 触发对应命令。
- Node `.test.mjs`：新状态标签与按钮状态表、表单序列化/校验（神圣桶禁止项、重连必填、地图 ID 白名单）。

---

## 10. 全量门禁与 D-016 单步实机验收

### 10.1 分批实现与验证顺序

1. 批 1：`deskrawl-exec-proto`（布局 v3、命令、`ManagedActions`/`ManagedArmPayload`、响应码）→ 批内单测通过。
2. 批 2：`deskrawl-executor`（`Il2cppRuntime`/`sys.rs`/`FakeRuntime`/`ArmManaged`/11 原语）→ 离线全量单测通过；同时本机编译真实 DLL 供实机用。
3. 批 3：`deskrawl-game`（`managed_entries.rs` 生成器、`game_state.rs` 扩展与 `carriage_items` 修正、`map_candidates`）→ 离线测试 + 本机只读生成 `actions.json` 验证 31 方法 / 8 单例 / 29 字段 / 13 常量全部唯一识别成功（D-004/D-015 只读）。
4. 批 4：`deskrawl-managed`（设置、纯规划、桶执行器、`DeepMachine` 与 `Machine` 集成、模拟后端）→ 全量模拟测试通过。
5. 批 5：`deskrawl-app`（`perform_native`、`NativeReceipt`、D-016 备份、路由）与前端 → Rust 集成测试与 Node 测试通过。
6. **隔离全量门禁**（沿用仓库既有隔离 worktree 方法，避免工作区其他未提交外部改动混入验证）：
   - 在独立 `git worktree`（基于当前 `HEAD` + 仅本里程碑 diff，`CARGO_TARGET_DIR` 共享以加速，`git apply --cached` 核对索引树哈希）执行：
     - `cargo fmt --all -- --check`
     - `cargo clippy --workspace --all-targets --locked -- -D warnings`
     - `DESKRAWL_GAME_DIR=<本机游戏目录> cargo test --workspace --locked`（也跑一次不设环境变量的纯离线 `cargo test --workspace --locked`）
     - `node --test crates/deskrawl-http/web-tests/`（或按目录内 `.test.mjs` 规范命令执行全部前端测试）
   - 所有门禁退出码必须显式检查（禁止用 `| tail` 掩盖编译失败退出码）。

### 10.2 实机验收前置与顺序（严格按 D-016）

前提检查清单：
- 本机游戏正在运行，`GameInstall` 与进程路径核对一致；当前测试优先使用**本地角色（`Local`）**做首轮验收。在线角色验收仅在维护者明确开启 `writes.allow_online = true` 且单独按 D-016 备份后进行。
- 每次真实写入（含每次单步命令投递）前调用 `store.backup_game_saves` 完整备份整个存档目录；回执记录备份 ID、文件数与字节数。验收脚本额外在开始验收前做一次**独立的整目录冷备份**到仓库外目录（例如 `C:\Users\Administrator\Desktop\pro\deskrawl_auto-keys\m13-backups\<timestamp>\` 或数据目录备份目录），并核对备份文件数大于 0 且非空，防止单点遗漏。
- 每一项新增动作必须先完成对应离线模拟与失败注入测试（第 9 节全绿）才做实机。以下顺序严格按“从可逆单件到复杂状态”排列，每步执行后只读回读核对并保存回执编号与结果；任何一步失败立即停止后续步骤，不盲目重试：

| 步骤 | 动作与参数（从最小可逆开始） | 只读核验通过标准 | 失败恢复 |
| --- | --- | --- | --- |
| 0 | 只读 `Probe` + `ArmManaged`（不调任何游戏方法） | 组件响应 `Ok`、`FLAG_MAIN_THREAD_OK` 与 `FLAG_MANAGED_ARMED` 置位；角色仍在原状态 | 卸载组件（`Unload`）后重新挂载排查签名核对 |
| 1 | 城镇可逆环境：在背包放一件低价值未锁定物品且确认地上/车上少量货；执行单批 `PickupGround { max_pickups: 1 }` | 地面掉落数下降或背包件数增加；已锁定物品未被移动 | 背包满导致不掉落属预期安全行为，整理出 1 格再试 |
| 2 | `CarriageCollect { max_collect: 1 }`（车上预置 1–2 件掉落） | 真实载货数减少且背包相应增加或车上物因背包满原样保留（零消失） | 若载货数异常归零但背包未增 → 立即停并核查备份 |
| 3 | `OpenNextChest`：背包准备 1 个**锁定**宝箱 + 1 个未锁定普通宝箱 | 锁定宝箱保持原样未开，只开了未锁定那箱；返回 `returned_b=1`；再扫一次对锁定箱返回 `NoOp` | 若锁定箱被开 → 立即停止 M13 验收并修复过滤（用备份核查） |
| 4 | 单件换装并换回：`EquipItem` 选 1 件非神圣、非锁定、低价值装备（当前槽有旧装或空槽各测一次），随后把原装备用 `EquipItem` 换回 | 组件 `Outcome::Ok`；只读核对目标槽穿戴 `uid` 与源背包格变化一致；换回原装备后装备与背包摘要复原（或等价一致） | 任何 `PartialEquip`/`Unknown` 立即停手只读检查装备与背包，必要时从备份还原存档 |
| 5 | `SetDifficulty`：在城镇切到当前可用另一难度再切回原难度 | `selected_difficulty` 只读字段切后与切回均一致；未超上限切非法难度（构造超上限值）返回 `DifficultyLocked` 且不改变当前难度 | 切回原难度；异常时回城/小退恢复 |
| 6 | 普通图 `EnterMap` + `ReturnTown`（当前低难度已解锁简单关卡，从城镇发起） | 入图后 `GameArea == Combat`、`active_map_key == 请求 map_id`、连续两次稳定确认；发起 `ReturnTown` 后经历原生读条回城镇且 `portal_casting` 归 false、连续两次稳定 | 若切场卡死，先自动一次取消读条恢复，仍异常手动小退回城；检查存档备份 |
| 7 | 回城后拾取闭环：在车上带几件货回城 | 原生回城把车上货卸到城镇地面 → 托管稳定确认后 `PickupGround` 把它们收入背包，未丢货 | 对比回城前载货数与回城后地面/背包总账 |
| 8 | 神话图 `EnterMap`（`mythic_tier = 1`，当前难度达到神话门槛且材料充足）与 `MythicAdvance`（重刷当前层） | 层数装载一致、`GameArea == Combat`；完成一层后 `MythicAdvance` 后面板关闭且重开新局 | 材料不足时预期返回 `EntryRequirementsFailed`（不算实现错误，换足材料角色再验；不在缺材料上强行重试） |
| 9 | 失败回退 `RecoverDeath`：在可控低阶图让角色死亡后分别验证原地复活（`retreat=false`）与回城恢复（`retreat=true`） | 原地复活后 `player != Dead` 且回到本局；回城恢复后进入城镇稳定态；回城后地面拾取收回掉落 | 若游戏原生已自动回城则按实际回读判成功；超时未恢复用游戏自身菜单回城 |
| 10 | 断线重连（默认关闭项的显式开启测试）：**先测 `Local`**，显式配置 `reconnect_mode="Local"` 与真实槽位序号 `N`；角色退回主菜单后触发托管自动重连；随后测错误槽位序号（不存在的序号） | 正确槽位自动加载回原角色进入 `Playing` 且模式正确；不存在的槽位序号立即暂停且不创建新角色、不删除任何角色 | 失败手动在主菜单选人进游戏；再次确认存档角色列表未增删 |
| 11 | 完整“深度托管”短时运行：开启 5 档品质小批配置（先只开一个低品质桶 `deposit`）+ 回城整理后停止 + 双图/推图小循环（预算 5–10 分钟） | 全流程自动完成若干局，每步回执齐全、每次写入有备份记录；到达目标后停在城镇并 `Stopped(ReturnedToTown)`；用户原有手动锁定物品全程未变未误卖 | 随时点暂停/停止或“回城整理后停止”；核对回执与备份可回滚 |

在线角色单步验收（如执行）仅在上表本地全部通过且维护者授权下，对可逆子集（拾取、马车收取、回城、切难度、单件换装换回）单独执行并另做完整备份；`ReconnectSlot` 在线模式须额外核对 `Connected` 与 `CloudClient` 会话就绪。

### 10.3 提交纪律

- 提交一律 `git commit -s`（带 `Signed-off-by`）。
- 当前工作区存在大量与本里程碑无关的既有未提交外部改动（`git status` 中多个 `M` 文件）。实现阶段：
  - 新增的独立文件（如 `docs/m13-spike.md`、`docs/m13-spec.md`、新模块 `managed.rs`/`managed_entries.rs`/`deep` 等）可直接按完整文件 `git add`；
  - 对已有外部未提交改动的文件（如 `machine.rs`、`settings.rs`、`runtime.rs`、`sys.rs`、`block.rs`、`actions.rs`、`app/managed.rs`、`view-managed.js` 等），**严禁直接 `git add <文件>` 把外部改动一起暂存**：只把本里程碑改动的 hunk 提取成补丁，用 `git apply --cached` 精确暂存到索引（可用独立临时 `git worktree` 或 `git diff` 按文件/hunk 过滤生成补丁后核对 `git diff --cached` 内容），确保 `git diff --cached` 不含任何外部未提交改动、也不包含 `.workbuddy/`、`target/`、本地生成的 `actions.json` 或存档备份；
  - 绝不回滚、不 stash 覆盖工作区外部未提交改动（不执行 `git checkout --`、`git reset --hard`）。
- 提交前在隔离 worktree 验证的索引树哈希与最终暂存树一致；`docs/decisions.md` 只追加新条目，不改写 D-001..D-024 历史行。

---

## 11. 本次新增/变更决策记录索引（写入 `docs/decisions.md`）

M13 在 `docs/decisions.md` 追加 D-025 起的新决策（D-001..D-024 不变）：

- **D-025**：M13 深度托管默认整体关闭（`deep.enabled` 默认 false），且所有原生自动写入继续同时受 `auto_execute`、会话拖拽确认与在线 `writes.allow_online` 门禁；`ManagedSettings` 扩展字段全部 serde 默认兼容 schema 1。
- **D-026**：进程内协议升级到 v3（`DKEXEC02`、32 KiB、强类型新命令集，载荷上限约 31 KiB）；M13 托管方法集合通过独立 `ArmManaged` 与独立组件状态槽加载，与既有批量 `Arm` 隔离共存，组件绝不跨回调缓存游戏对象指针。
- **D-027**：普通地图推进统一采用“原生回城 → 切场连续稳定确认 → 城镇拾取/收取与整理 → 入图”闭环，不原地重开战斗图、不操作普通结算面板按钮，以确保马车货物零丢失和结算面板无残留；组件切图忙检查只读忙字节、不调会弹提示的门禁方法。
- **D-028**：马车收取只调单件拾取方法配合仅清理已销毁引用的剪枝方法，严禁清空载货或抛货方法；`carriage_items` 修正为只统计真实载货列表；地面拾取在背包满时依赖原生保留机制，满仓默认暂停托管。
- **D-029**：开箱跳过锁定实行组件双锁过滤（`InventorySlot.Locked` 与 `GeneratedItemData.Locked`），并采用单步原语加宿主冷却间隔驱动，绝不绕过游戏原生冷却。
- **D-030**：自动换装采用“宿主纯评分规划 + 组件单件严格顺序链”，组件与宿主双层硬排除神圣装备，源格锁定或 `Count != 1` 一律跳过，发生旧装放回失败（`PartialEquip`）时立即停止并暂停等待人工核对，绝不自动重穿。
- **D-031**：未命中装备 5 档品质处置通过“只保留目标桶未锁定、非本桶全部临时锁定 + 提交前白名单外零未锁定校验 + 桶后只清理本轮临时锁”实现，与 D-023 面板开关和 M10b 硬保护兼容；神圣品质只允许保留或入库。
- **D-032**：断线自动重连默认关闭，开启必须显式指定角色模式与角色槽位序号（`ReconnectSlot` 固定传 `newCharacter=false`），带模式一致性保护、指数退避与最大次数上限；主菜单同形签名删除角色方法严禁调用。
