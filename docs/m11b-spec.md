# M11b 规范：背包 ↔ 仓库双向搬运与多仓库页分区整理

本规范依据 `docs/m11b-spike.md` 编写，实现 M11 的第二个子阶段。遵循 `clean-room.md`、`privacy.md` 与 `decisions.md`（D-009、D-010、D-016、D-020、D-022、D-023）。

## 1. 分轮

| 轮 | 内容 | 状态 |
| --- | --- | --- |
| M11b-1 | 仓库页与容量只读（`deskrawl-game`）、格到格搬运计划（`deskrawl-core`） | 已实现（本文第 2、3 节） |
| M11b-2a | `actions.json` 可选搬运条目（`deskrawl-exec-proto`）与三个搬运入口的结构识别（`deskrawl-game`） | 已实现（本文第 4.1、4.2 节） |
| M11b-2b | 执行器单件搬运命令（共享内存协议 v2、`deskrawl-executor` 调用与保存忙检查） | 已实现并完成实机单件验收（第 4.3、4.4 节） |
| M11b-3 | 应用层编排（预演 → 确认 → 备份 → 执行 → 读回核验 → 回执）、分区配置、接口与前端 | 已实现（第 5.1、5.2 节；离线门禁与测试通过，批量实机验收结果记录于第 5.3 节） |

## 2. `deskrawl-game`：仓库页与容量只读（M11b-1）

### 2.1 类型与字段

| 逻辑部分 | 类型（metadata 名称） | 读取内容 |
| --- | --- | --- |
| 仓库 | `Storage`（静态自身单例） | 唯一的 `Int32` 实例字段（当前选中页，0 起）、唯一的“格子类型数组”实例字段（全部格位） |
| 玩家页数 | `GameManager`（静态单例）→ 三个玩家控制器字段（`PlayerCombatController`、`PlayerTownController`、`PlayerFishingController`）中非空者的 `Player` 字段 → `Player` | `Player` 上紧跟 `HashSet<LifeSkillFeature>` 实例字段之后的最近 `Int32` 实例字段（已解锁的额外仓库页数） |
| DLC 权益 | 存档系统 `SaveSystem`（已有辅助类型） | `CharacterMode` 字段；类型为 `LocalDlcEntitlement` 的两个实例字段（按 metadata 偏移升序为第一、第二项）及其 `SharedRewardsClaimed` |

- 格子类型取逻辑类型识别结果的 `slot`；仓库的“格子类型数组”字段名为 `格子类型全名 + "[]"`。
- 运行时核对类名、命名空间、token 与上述字段的偏移，不一致则该部分失败并记入 `issues`。

### 2.2 页布局与解锁

- `PAGE_SIZE = 50`、`MAX_PAGES = 8`（来自 `docs/m11b-spike.md` 的分页方法与常量；格位总数必须能被 50 整除且不超过 8 页，否则仓库部分失败）。
- `page_count = capacity / PAGE_SIZE`；`page_size` 恒为 50。
- 第 0 页恒解锁；第 1–3 页：`page <= 已解锁页数`；第 4 页：第一项 DLC 权益；第 5–7 页：第二项 DLC 权益。
- 在线角色（`CharacterMode = 1`）不读取 DLC 权益，第 4–7 页按未解锁处理并在 `issues` 中说明；存档系统不可用同样按未解锁处理。
- 无法读取玩家对象或解锁页数时，第 1–3 页按未解锁处理并记入 `issues`。
- `selected_page` 越界时按 0 输出并记入 `issues`。

### 2.3 对外接口

`GameConnection::storage_state(&mut self) -> Result<StorageState, GameError>`：

```text
StorageState {
  capacity: u32, page_size: u32, page_count: u32, selected_page: u32,
  pages: Vec<StoragePage>, issues: Vec<String>,
}
StoragePage { index: u32, unlocked: bool, used: u32, free: u32 }
```

- `used` 为该页非空格数（物品定义引用非空且数量大于 0），锁定页也如实统计；`free` 在未解锁页为 0，否则为 `page_size - used`。
- 连接级错误返回 `Err`；各部分读取失败只记 `issues`（仓库部分失败时 `capacity = 0`、`pages` 为空）。

## 3. `deskrawl-core`：搬运计划（M11b-1）

纯计算模块 `transfer`，不接触游戏内存，不假设格子编号含义。

### 3.1 类型

- `SlotCategory`：`material`（物品类型 1）、`consumable`（2）、`equipment`（3、4）、`rune`（5）、`gem`（6）、`commodity`（7）；`from_item_type` 对其它值返回 `None`。
- `Direction`：`deposit`（背包 → 仓库，按类别分区）、`withdraw`（仓库 → 背包，目标为整个背包）、`reshelve`（仓库 → 仓库，把已选格子搬到各自类别的目标页）。
- `SlotItem { index, count, max_stack, stackable, key, category }`：`index` 为格子序号；`stackable` 由调用方按游戏口径给出（`max_stack > 1` 且无 uid）；`key` 为堆叠匹配键（同一定义同键，不可堆叠物品唯一）。
- `PageInfo { index, unlocked }`、`PlanRequest { direction, source, destination_capacity, page_size, destination_slots, pages, zones }`。
- `PlannedMove { from, to, count, key, category, page, merge }`、`Leftover { from, count, reason: target_page_full }`、`TransferPlan { direction, moves, leftovers, moved_count }`。
- 错误 `TransferError`：`Invalid`（请求不合法）、`ZoneMissing`、`PageUnknown`、`PageLocked`。

### 3.2 校验

- `page_size > 0`、`destination_capacity > 0` 且能被 `page_size` 整除；`pages.len() * page_size == destination_capacity`；`pages[i].index == i`。
- 源格子与目标格子的 `index` 在范围内、互不重复、`count > 0`、`max_stack > 0`（`reshelve` 的源格子还要求在目标容器范围内）。
- `deposit` 与 `reshelve`：源格子出现的每个类别都必须在 `zones` 中配置目标页，目标页存在且已解锁；否则返回对应错误，不生成任何步骤。
- `withdraw`：`zones` 忽略；目标容器以一页表示（`page_size = destination_capacity`，`pages = [{0, true}]`）。

### 3.3 计划规则

- 目标容器先按 `destination_slots` 建立占用模拟；`reshelve` 时把全部源格子标为占用且不可作为放置目标、不参与合并（避免覆盖尚未搬走的物品，代价是同一计划内不复用搬空后的源格）。
- 每个源格子按给定顺序处理：
  - `reshelve` 中源格子已在目标页时跳过（不产生步骤、不计剩余）。
  - 可堆叠物品：先按目标页内格子序号升序并入同键且未满的已有堆叠（`merge = true`），剩余数量再依次放入目标页的空格（每格最多 `max_stack`，`merge = false`）。
  - 不可堆叠物品：整个放入目标页的第一个空格（`count = 原数量`）。
  - 只使用目标页（分区页）；目标页放不下的剩余写入 `leftovers`（`target_page_full`），不借用其它页。
- 输出 `moves` 顺序即建议执行顺序；`moved_count` 为各步骤数量之和。
- 计划不使用也不修改锁定标志；调用方按需在构造 `source` 时排除锁定格子（批量搬运）或允许（手动选择）。

## 4. 搬运条目与执行器单件搬运命令（M11b-2）

### 4.1 `actions.json` 与 `Arm` 载荷（M11b-2a）

- `schema` 仍为 1（与可选的 `reads` 同一做法）：新增**可选**顶层数组 `moves`，恰好 3 个条目，逻辑名（`MoveKey`）各一次：
  - `move_inventory_to_storage`（背包格 → 仓库格，`Storage.gku`，返回 `System.Boolean`）；
  - `move_storage_to_inventory`（仓库格 → 背包格，`Storage.gkv`，返回 `System.Boolean`）；
  - `move_storage_to_storage`（仓库格 → 仓库格，`Storage.gkm`，返回 `System.Void`）。
- 每个搬运条目的字段与批量条目相同（`key`、`class`、`method`、`rva`、`code_sha256_16`、`receiver`、`args`），约束：非静态方法、恰好 3 个 `System.Int32` 参数、按逻辑名要求返回 `System.Boolean` 或 `System.Void`、`receiver` 必填且类名/静态字段非空、`args` 为空。错误为 `ActionsError::MoveCount` / `MoveDuplicateKey` / `MoveMissingKey` / `MoveField`。
- 不含 `moves` 的旧 `actions.json` 仍合法；此时搬运命令不可用，三个批量动作不受影响。`ActionsFile::move_entry(key)` 取条目，`validate_moves` 供组件与生成器共用。
- `ArmPayload` 增加可选 `moves`（原样携带 `actions.json` 的 `moves`），编解码往返保留。

### 4.2 `deskrawl-game` 结构识别（M11b-2a）

- 规则（`docs/m11b-spike.md` 第 3.1 节）：仓库 `Storage` 上签名为 `(Int32, Int32, Int32)` 的实例方法，返回布尔值或无返回值，且代码直接调用格子间按数量搬运（`InventorySlot` 上的静态 `bool(InventorySlot, InventorySlot, Int32)`）与仓库的变化通知（`Storage` 上的无参无返回实例方法）。
- 方向分类：
  - 调用的变化通知**不**再直接调用另一个仓库变化通知方法（只通知仓库的 `gkh`）：`move_storage_to_storage`；
  - 调用的变化通知会再调用只通知仓库的方法（背包+仓库通知的 `gki`），且直接调用页解锁判定（`Storage` 上的实例 `bool(Int32)`）：`move_inventory_to_storage`；
  - 同一通知但未调用页解锁判定：`move_storage_to_inventory`。
- 三条规则各自候选必须恰好一个，否则 `EntriesError::Move(MoveEntriesError::NotFound / NotUnique / …)`；条目记录类、方法签名、RVA、入口代码摘要与接收对象（`Storage` 的单例字段）。`ExecutorEntries::to_actions_file()` 输出带 `moves` 的 `actions.json`，并按 `validate_moves` 校验。
- 真实游戏文件复核：`write_probe entries` 在真实 `GameAssembly.dll` 上识别出三条搬运入口，`actions.json` 通过 `validate_moves`。

### 4.3 执行器搬运命令（M11b-2b）

- 共享内存协议版本升级为 2（`HOOK_MESSAGE_NAME` 随之为 `deskrawl_auto.executor.v2`，新旧组件不响应对方消息）。新增命令种类 `MoveSlot`（编码 7）：`arg` 为方向编码（1 背包 → 仓库、2 仓库 → 背包、3 仓库 → 仓库），原保留区划出搬运参数区依次存放源格子下标、目标格子下标与数量（均为 32 位）；数量为 0 在解码时拒绝（`InvalidMoveValue`），方向编码不在 1–3 时拒绝（`InvalidArg`）；非搬运命令的搬运参数区必须为 0（否则 `NonZeroReserved`）。
- `Arm` 载荷的可选 `moves` 由组件逐条核对（列/非静态/参数个数与类型/返回类型/RVA 与代码摘要/接收对象单例字段），错误为 `ArmCheckError::Move(MoveCheckError)`（文本带搬运逻辑名）；`actions.json` 不含 `moves` 时启用仍成功，只让搬运命令返回 `NotArmed`；`Probe` 也重新核对搬运条目，失败即清除启用状态。
- `MoveSlot` 执行（`deskrawl-executor` 的 `move_slot`）：沿用批量的前置检查（截止时间、线程一致与 VM 线程、适配包摘要一致、保存忙标志、游戏状态、备份前后背包摘要（`expected_signature`）；接收对象每次重读、不缓存）。按方向选择搬运条目与返回形状：背包 ↔ 仓库为装箱 `Boolean`（新增 `ReturnKind::Bool` / `Value::Bool`，拆箱检查值类型后读 1 字节），仓库内搬运为 `Void`。调用参数为 3 个 `Int32`（源、目标、数量）；结果映射：`Boolean true → Ok`、`false → NoOp`（游戏拒绝搬运）；`Void → Ok`（是否生效由宿主读回仓库核对）；托管异常 → `Failed(ManagedException)` 并附异常文本；返回值形状不符 → `Unknown`。
- 离线测试：`deskrawl-exec-proto` 编解码测试覆盖协议版本、布局、搬运参数往返、数量 0 与方向非法、非搬运命令参数区非零；`deskrawl-executor` 新增 `tests/move_slot.rs`（7 项：未启用/缺少 `moves`、三个方向的调用参数与返回形状、`Boolean false → NoOp`、保存忙/摘要不符/游戏状态拒绝且不调用、托管异常、参数越界、`Arm` 核对失败与 `Probe` 重新核对）。
- 实机单件验收见第 4.4 节。应用侧的钩子消息名（`deskrawl-app/src/sys.rs` 的 `EXECUTOR_HOOK_MESSAGE`）必须与组件 `HOOK_MESSAGE_NAME` 同步为协议 v2（验收时发现应用侧仍为 `v1` 导致 `NotClaimed`，已改为 `v2`）；协议升级时两处一起改。

### 4.4 实机单件验收（M11b-2b）

验收工具：`crates/deskrawl-app/examples/move_acceptance.rs`（读文件识别条目 → 执行前后各读一次只读快照 → 经 `Win32Executor` 安装钩子并 `Arm` → 发一条 `MoveSlot` → `Unload` 并核对模块移除 → 输出差异 JSON）。命令：

```
cargo run -p deskrawl-app --example move_acceptance -- \
  --dll target/debug/deskrawl_executor.dll \
  --direction <storage-to-inventory|inventory-to-storage|storage-to-storage> \
  --from <源格> --to <目标格> --count <件数>
```

环境：运行中的真实游戏（单人角色，等级 1，生命 220）；写入前已将游戏 `data` 目录备份到 `target/m11b2-acceptance/backup-before-data`。夹具（单人角色仓库）：第 0 页 idx0 `GemAmethyst1`×30、idx5 `GemAmethyst1`×20、第 1 页 idx51 `GemAmethyst2`×5（锁定）、第 4 页 idx200 `GemAmethyst2`×5、第 5 页 idx250 `HunterSetRune1_1`×2、第 7 页 idx399 `GemAmethyst1`×10；背包 60 格全空；页解锁 0/4/5/7（两项 DLC 权益已领取），第 1–3 页锁定。

| 步骤 | 命令参数 | 结果（快照读回） |
| --- | --- | --- |
| 1 仓库 → 背包 | `storage-to-inventory --from 0 --to 0 --count 5` | `Arm` ok（`main_thread_ok`，回调/窗口线程一致，组件 0.2.0）；`MoveSlot` ok；仓库 idx0 30→25，背包 idx0 空→`GemAmethyst1`×5 |
| 2 背包 → 仓库（合并） | `inventory-to-storage --from 0 --to 5 --count 5` | `MoveSlot` ok；背包 idx0 清空，仓库 idx5 20→25 |
| 3 仓库 → 仓库（拆分） | `storage-to-storage --from 5 --to 6 --count 3` | `MoveSlot` ok；仓库 idx5 25→22，idx6 空→`GemAmethyst1`×3 |

每步 `Unload` 均为 `unload_ok=true`、`module_gone=true`，游戏窗口保持响应；三次写入前后快照均 `complete=true`、`issues=[]`。

结论：

- 三个方向与 `gku`/`gkv`/`gkm` 的对应正确（`StorageToInventory` → `gkv`、`InventoryToStorage` → `gku`、`StorageToStorage` → `gkm`）；
- `count` 的语义为“搬移件数”：源堆叠按数量减少、目标为空格时新建该数量的堆叠（步骤 3）、目标为同定义堆叠时按数量合并（步骤 2）；实测与计划口径（`docs/m11b-spec.md` 第 3.3 节“搬运数量”）一致；
- 背包 ↔ 仓库（返回 `Boolean`）的 `true` 映射为 `Ok`；仓库内搬运（`Void`）以写入前后只读快照差分为准（步骤 3 读回一致）；
- 组件生产实现的 `inventory_digest()` 为 `None`，请求使用 `expected_signature = 0`（D-024），响应的前后摘要均为 0，依赖宿主只读快照核对（步骤 1–3 均按预期变化，无多余改动）；
- 持久化：本轮只核对内存状态（只读快照）；验收后 `data/save.json` 的修改时间未更新（存档待城镇自动保存或正常退出落盘），落盘观察与回执留给 M11b-3；
- 验收后夹具状态：仓库 idx0 25、idx5 22、idx6 3，其余同前；需要复原时用 `target/m11b2-acceptance/backup-before-data` 内的存档。

## 5. `deskrawl-app` 与前端（M11b-3）

### 5.1 第一步：宿主接入 `MoveSlot`（已实现）

- 新模块 `crates/deskrawl-app/src/app/storage.rs`：`StorageMoveSpec { direction, from, to, count }` 与 `App::storage_move`，经 `Executor` / `ExecSession` 投递 `Arm` 与 `MoveSlot`。`direction` 接口取值为 `inventory-to-storage`、`storage-to-inventory`、`storage-to-storage`（对应协议 `MoveDirection` 1–3）。
- 接口 `POST /api/v1/storage/move`（`docs/api.md` 第 15 节）：`count = 0` 或仓库内搬运 `from == to` 在路由层返回 `400 invalid_request`；未连接返回 `409 not_connected`；在线角色且未允许 `writes.allow_online` 返回 `403 online_character`；托管运行中或已有操作在运行返回 `409 busy`。
- 其余前置检查按顺序写入响应的 `preconditions`，任一失败即返回 `outcome: "refused"` 且不打开执行器会话：`save_state`（读取存档状态）、`allow_online`、`executor_ready`（`check_executor_ready`：已连接、DLL 校验、`actions.json` 与 `reads`、游戏在游玩且位于城镇、非一局中、存档不在保存、窗口可用）、`moves`（`actions.json` 必须含 `moves`）、`drag_confirmed`（D-023）、`mouse_left_up`、`snapshot_before`、`slot_state`。
- 投递前的单步校验与预期结果（`plan_single_move`）：
  - 源格存在且数量不少于 `count`；不可堆叠物品（`max_stack <= 1` 或有 uid）一次只能搬 1 件；
  - 目标格为空，或为同一定义的可堆叠物品且合并后不超过 `max_stack`；
  - 计算出预期搬运后的背包与仓库非空格子集合（源格清空则移除，目标格新建或合并），并记录发生变化的格子。
- 会话流程（`run_move_session`）：
  1. `Arm`（载荷携带 `actions.json` 的 `moves`）：非 `Ok`、未领取、超时或出错分别映射为 `refused` / `not_started` / `failed`；
  2. `Arm` 后再次只读核对背包与仓库必须与执行前完全一致（`unchanged_after_arm`），否则拒绝并取消投递；
  3. 投递 `MoveSlot`，`expected_signature` 固定为 0（D-024，宿主只读核对）；响应映射：`Ok` → `ok`、`NoOp` → `no_op`、`Refused` → `refused`、`Failed` → `failed`、`Unknown`/超时/传输错误 → `unknown` 并置 `check_game: true`、未领取 → `not_started`；
  4. 无论结果如何都执行 `Unload` 并记录 `close { unload_ok, module_gone, detail }`，随后再读一次只读快照并刷新应用缓存快照与 `snapshot` 事件。
- 读回核对（`verified { state, detail }`）：
  - `ok`：`outcome = "ok"` 时，变化格子按「物品定义 + 数量 + 实例」比较（忽略 uid 与格子锁定标志），其余格子必须与执行前完全一致；不一致时为 `mismatch`，并在 `detail` 追加“读回与计划不一致”；
  - `no_op`：要求两个容器与执行前完全一致，返回 `unchanged`，否则 `mismatch`；
  - `refused` / `not_started` / `failed` / `unknown`：`not_checked`（仍输出 `changes`）；读回快照不可用或容器不可读时为 `unavailable`。
  - `changes` 为执行前后两个容器的非空格子差异（`container`、`index`、`before`、`after`，仅含 `asset`、`item_type`、`count`、`has_uid`、`slot_locked`），超过 100 条截断并置 `changes_truncated`。
- 操作日志：类别 `storage`、事件 `move`，记录方向、源/目标、数量、结果与读回状态。
- 离线测试：`crates/deskrawl-app/tests/storage.rs` 15 项（请求校验、未连接、在线角色限制与允许后成功、拖拽确认与鼠标按键、非城镇、缺少 `moves`、六类非法格子状态、三个方向的成功搬运与读回、`no_op`、读回不一致、`Arm` 拒绝、未领取、超时）；`tests/support/mod.rs` 的 `FakeBackend` 增加背包/仓库槽位覆盖与 `apply_move` 模拟。
- 实机单件验收（真实游戏、单人角色 `M11aProbe`，服务 `--no-window --port 38419 --data-dir target/m11b3-live/data --offline`，`Arm` 使用从真实游戏文件识别出的带 `moves` 的本地 `actions.json`）：
  - `storage-to-inventory 6→0 ×1`：`ok` / 读回 `ok`，仓库 idx6 3→2，背包 idx0 空→`GemAmethyst1`×1；
  - `inventory-to-storage 0→6 ×1`：`ok` / 读回 `ok`，背包 idx0 清空，仓库 idx6 2→3（合并复原）；
  - `storage-to-storage 6→7 ×1` 与 `7→6 ×1`：`ok` / 读回 `ok`，仓库 idx6/idx7 3/0 → 2/1 → 3/0（复原）；
  - 每步 `component.version = 0.2.0`、`main_thread_ok = true`、`close.unload_ok = true`、`close.module_gone = true`，`preconditions` 全部通过；撤销拖拽确认后调用返回 `refused`（`drag_confirmed = false`）且未打开会话；夹具最终状态与验收前一致。

### 5.2 分区、预演/批量执行、备份回执与前端（已实现）

- 分区持久化：settings 文档（schema 1）新增 `storage` 字段（`StorageSettings`），含 `zones`（`BTreeMap<SlotCategory, u32>`，类别名 `material`/`consumable`/`equipment`/`rune`/`gem`/`commodity` → 页号 0 起）。默认全部指向第 0 页（恒解锁）；静态校验页号 `< 8`；支持 `reset_section("storage")` 与“设置”页区块重置（前端重置列表已加入“仓库分区”）。旧 settings 文件无 `storage` 字段时经 `serde(default)` 取默认分区，不判为损坏。
- 接口（详见 `docs/api.md` 第 15.2–15.6 节）：
  - `GET /api/v1/storage`：`{layout: StorageState, zones, revision, online, allow_online, drag_confirmed}`；
  - `PUT /api/v1/storage/zones`：`{zones, expected_revision?}` 合并更新（未提交的类别保持原值），保存时校验页号在实时 `StorageState.pages` 中存在（未解锁页允许保存，运行期预演/执行前按 `PageLocked` 拒绝）；写日志 `storage/zones_updated`；`expected_revision` 不符返回 `409 conflict`；
  - `POST /api/v1/storage/transfer/preview`：`{direction: deposit|withdraw|reshelve, indices, include_locked=true}`。从后端读取**实时只读快照**与（非 `withdraw` 时的）实时 `StorageState`，调用 `deskrawl_core::transfer::plan_transfer`。手动选择默认包含锁定格，`include_locked=false` 时跳过锁定格并返回 `skipped_locked`；所选格为空、重复、越界，或 `ZoneMissing`/`PageUnknown`/`PageLocked` 均返回 `400 invalid_request`（带具体原因）。不可堆叠源格若格内 `count > 1`（实机符文静态 `max_stack=1` 但格内 `count=2`），也在计划阶段返回 `400 invalid_request`（`plan_transfer` 会生成整格多于一堆的单步，而 5.1 单步校验仅允许每次 1 件，提前拒绝避免执行中途 `partial`）。返回 `{direction, move_direction, captured_at, zones, plan, skipped_locked, plan_hash}`；预演不写游戏、不打开执行器会话。`plan_hash` 为 `{direction, moves, leftovers}` 序列化后的 SHA-256 十六进制。
  - `POST /api/v1/storage/transfer/execute`：`{direction, indices, include_locked?, confirm, plan_hash}`。`confirm != true` 或哈希格式错误 `400`；在单一阻塞任务内持有 `managed_tick_lock` 并复用操作槽（不在步骤间重入 `storage_move` 的公开加锁入口），按顺序逐条调用 5.1 的 `storage_move_blocking`（每条各自 `Arm`（带 `moves`）→ `unchanged_after_arm` 复核 → `MoveSlot`（`expected_signature = 0`）→ `Unload` → 读回快照核对并刷新缓存快照）。
    - 同步门禁（不写回执）：未连接 `409 not_connected`、操作冲突 `409 busy`、在线未允许 `403 online_character`、计划不合法或计划步骤为空 `400 invalid_request`、当前计划哈希与请求不符 `409 stale_preview`、首次使用限制（本数据目录无任一 `completed_steps > 0` 的 `storage_transfer` 回执且 `plan.move_steps > 1`）`400 first_transfer_single`。
    - 备份与执行：先检查全局执行前提（`check_executor_ready`、`drag_confirmed`、`mouse_left_up`），不通过时不建备份、不开会话，写出 `refused` 回执并返回 `200`。随后 `backend.save_directories()` + `store.backup_game_saves` 完整备份存档目录（含 `manifest.json` 与逐文件 SHA-256）；备份失败不投递任何搬运，写 `cancelled` 回执。执行中任一步不满足 `outcome == "ok" && verified.state == "ok"` 立即停止，记录已完成步骤与剩余未执行步骤（`skipped_steps`）。
    - 回执 `TransferReceipt`（`schema: 1`、`kind: "storage_transfer"`）经 `store.write_receipt` 原子写入既有回执存储目录（`data/logs/receipts/<标准回执 id>.json`，与存储层其它回执同目录；同时可通过既有 `GET /api/v1/receipts` 与 `/api/v1/receipts/{id}` 访问），不含 `mode: "apply"` 字段因此不触发 M7 `applied_before`。回执含 `planned_steps`、`completed_steps`、`planned_count`、`moved_count`、`skipped_steps`、`moves`、`leftovers`、`steps[]`、`backup {id, path, files, bytes}`、`outcome`、`pause_reason`、`detail`、`check_game`。`outcome`：`ok` / `paused`（全部计划步骤完成但目标页满有剩余，`pause_reason = target_page_full`，`detail` 明确提示“暂停等待”）/ `partial`（部分完成后停止）/ `refused`（备份后首步未完成或未开始前的全局拒绝）/ `cancelled`（备份失败）/ `unknown`（`check_game = true`）。写出 `receipt` SSE 事件，日志类别 `storage`（`transfer`、`transfer_refused`、`transfer_cancelled`）。
    - 另有 `GET /api/v1/storage/receipts?limit=`（默认 20，1–100）只列最近搬运回执。持久化落盘观察不纳入本轮（与 5.1 一致，只核对内存只读快照，落盘由游戏自身保存机制完成）。
- 前端“仓库”页（`view-storage.js`，位于“背包”与“角色”之间）：
  - 页卡片显示解锁状态、占用/空闲格数与当前分区类别；分区下拉未解锁页禁选，保存调 `PUT /storage/zones`（携带 `expected_revision`）并同步刷新 settings 缓存避免后续整份设置保存回写旧分区；提供“确认未在拖拽物品 / 撤销拖拽确认”按钮。
  - 方向选择（存入、取出、重分区）、包含锁定格开关、源格多选（支持全选未锁定/清空）、生成预演展示步骤数（合并/新格）、剩余件数与逐行预演表；选择变化即作废旧预演并禁用执行按钮。
  - 执行前弹确认框（说明步数、件数、剩余与备份保证），调 `execute` 后展示 `receiptView` 回执（含 `receiptTitle`/`receiptView` 对 `storage_transfer` 的专门分支，全局“回执”页也可正常查看），刷新快照、页布局与最近 10 条搬运回执列表。`api.js` 新增 `put`。
- 离线测试：
  - `crates/deskrawl-app/tests/storage_transfer.rs` 11 项（布局/分区读取与未连接、分区校验合并与持久化/日志/revision 冲突、deposit 分区合并与预演只读、withdraw 忽略分区合并入背包、未解锁分区保存后运行期拒绝与 `include_locked=false` 锁定跳过及缺失分区/空索引/重复索引、首次单步限制与 confirm/plan_hash 门禁及成功后放开多步与备份清单/回执读取、未确认拖拽写 `refused` 回执不备份不执行、满页 `paused` 剩余、读回不一致立即中止后续步骤与备份失败 `cancelled`、reshelve 跳过已在目标页格子与在线门禁、不可堆叠 `count>1` 源格计划阶段 400 且目标容器存在该格不阻塞）。
  - `crates/deskrawl-http/web-tests/storage.test.mjs` 7 项（类别映射、方向与源容器、分区下拉禁选锁定页、快照格子整理排序与页号、计划摘要统计、回执标题与暂停原因文案）；连同既有 node 测试共 70 项通过。
  - `settings.rs` 单测覆盖 `storage` 默认 JSON、部分分区、非法类别/页号拒绝与区块重置；`error.rs` 单测覆盖 `first_transfer_single`（400）。

### 5.3 实机批量验收

环境：运行中的真实游戏（`Deskrawl.exe` PID 114220，窗口响应正常），单人离线角色 `M11aProbe`（`online = false`）。临时助手实例以 `--no-window --offline --port 38420 --data-dir <绝对路径>/target/m11b3-batch-live/data3` 启动（数据目录全新，确保首次单步门禁从未触发过的初始状态验证）；本地构建 debug 版 `deskrawl_app` 与 `deskrawl_executor.dll` 0.2.0（含 `moves` 的 `actions.json`）。写入前已手动复制游戏 `data` 目录到 `target/m11b3-batch-live/backup-before-live-data`，并由每次批量执行前的自动备份兜底。

验收基线（只读快照 `complete` 正常）：

- 背包：60 格全空；
- 仓库：idx0 `GemAmethyst1`×25、idx5 `GemAmethyst1`×22、idx6 `GemAmethyst1`×3、idx51 `GemAmethyst2`×5（锁定，位于未解锁的第 1 页）、idx200 `GemAmethyst2`×5（第 4 页）、idx250 `HunterSetRune1_1`×2（第 5 页）、idx399 `GemAmethyst1`×10（第 7 页）；页布局共 8 页（每页 50 格），解锁页为 0/4/5/6/7，页 1–3 未解锁（第 1 页内有原锁定夹具 idx51）。

验收步骤与结果（全部经新批量接口 `/storage/transfer/preview` → `/storage/transfer/execute` 与 `/storage/zones` 执行）：

| 步骤 | 操作 | 结果 |
| --- | --- | --- |
| 0 静态资源 | 读取 `GET /` 与 `GET /assets/view-storage.js` | HTML 含 `tab-storage`/`panel-storage`，`view-storage.js` 200 返回（17326 字节，含 `createStorage`） |
| 1 分区配置与并发 | 确认拖拽 `POST /managed/drag-confirm {confirmed:true}`；`PUT /storage/zones {zones:{gem:4}, expected_revision}`；再用旧 `expected_revision` 改 `gem:5`；再设 `gem:8` | 首次 PUT 200，`gem` 更新为 4 其余保持 0；过期 revision 返回 `409 conflict`（`detail` 带当前 revision）；不存在页 8 返回 `400 invalid_request` |
| 2 首次多步门禁 | 预演 `withdraw indices=[5,200]`（2 步，`plan_hash` 正常生成）；随后直接 `execute` | 预演 200（`moves` 2 条）；`execute` 返回 **`400 first_transfer_single`**（`detail`：“首次仓库搬运只允许单步搬运（本次计划 2 个搬运步骤）”）；`GET /storage/receipts` 仍为空，快照与基线完全一致（未搬运） |
| 3 参数门禁 | `confirm:false`；伪造 64 位 `plan_hash`（`"0"*64`） | 分别返回 `400` 与 `409`（`stale_preview`），未打开执行会话 |
| 4 首次单步批量 | 预演 `withdraw indices=[6], include_locked=false` → `execute` | 预演 1 步（`from=6 → to=0`，`count=3`，`merge=false`，`category=gem`）；执行 `outcome=ok`、`completed_steps=1/1`、`moved_count=3`，`steps[0]` 为 `outcome=ok, verified=ok`。仓库 idx6 清空，背包 idx0 变为 `GemAmethyst1`×3。回执 `20261225T144045974Z-53f62d5e`；自动备份 `20261225T144047Z-cb9a01ab`（5 个文件、33812 字节，含 `manifest.json`，路径 `<data3>/backups/game-saves/...`） |
| 5 回执检索 | `GET /storage/receipts?limit=20`、`GET /receipts/{id}`、`GET /receipts?limit=20` | `/storage/receipts` 精确返回该 1 条 `storage_transfer` 回执；全局回执详情与列表均可查到同一 `id` |
| 6 未解锁分区运行期拦截 | `PUT /storage/zones {zones:{gem:1}}`（页 1 锁定）→ 预演 `deposit indices=[背包0]` | 保存成功；预演返回 **`400 invalid_request`**（`detail`：“类别 gem 配置的目标页 1 未解锁”）。随后恢复 `gem:4` |
| 7 符文多于一堆前置拒绝 | 预演 `withdraw indices=[250]`（`HunterSetRune1_1` 静态 `max_stack=1` 但格内 `count=2`） | 返回 `400 invalid_request`（提示改用单步接口每次 1 件），不进入执行、不产生中途 `partial`（见下方发现） |
| 8 两步取出批量（含合并） | 首次成功后再预演 `withdraw indices=[200,399]` → `execute` | 不再触发 `first_transfer_single`。2 步计划：idx200 `GemAmethyst2`×5 → 背包 idx1（`merge=false`），idx399 `GemAmethyst1`×10 → 背包 idx0（与已有 ×3 **合并**为 ×13，`merge=true`）。执行 `outcome=ok`、`completed_steps=2/2`，两步均 `outcome=ok, verified=ok`。回执 `20261225T144048016Z-24bce5a6`，备份 `20261225T144048Z-f57c074a`（5 文件 / 33812 字节） |
| 9 两步按分区存入 | 预演 `deposit indices=[背包1, 背包0]`（`zones.gem=4`）→ `execute` | 预演两步均指向第 4 页：背包 idx1 `GemAmethyst2`×5 → 仓库 idx200，背包 idx0 `GemAmethyst1`×13 → 仓库 idx201。执行 `outcome=ok`、`completed_steps=2/2`，两步均 `verified=ok`，精确落入第 4 页目标格。回执 `20261225T144048692Z-31101127`，备份 `20261225T144048Z-3d292956`（5 文件 / 33812 字节） |
| 10 夹具精确复原与收尾 | 经 5.1 单步 `POST /storage/move` 做两次 `storage-to-storage`（idx201 → idx399 ×10、idx201 → idx6 ×3），恢复 `zones` 全部回 0、撤销拖拽确认 | 两次复原均 `outcome=ok`、`verified.state=ok`、`close.unload_ok=true`、`close.module_gone=true`；最终背包与仓库全部非空格子的 `index/asset/item_type/count/slot_locked/has_uid` **与验收前基线逐项相等**；`GET /storage/receipts` 恰有 3 条 `storage_transfer` 回执 |

补充观察与验收结论：

- **发现并已修复一处预演与单步校验口径冲突**：符文 `HunterSetRune1_1` 在游戏静态 `ItemDef` 中 `max_stack=1`（`uid` 为空 → `stackable=false`），但仓库格内实际堆叠数量为 `2`。`plan_transfer` 对不可堆叠物品按“整格数量一步”生成 `count=2` 的搬运，而 5.1 的 `plan_single_move` 对不可堆叠物品要求 `count == 1`，导致首轮试跑时第二步被拒、批次提前停止并如实返回 `outcome=partial, completed_steps=1`（第一步 `200 → 背包` 已正确完成并落备份/回执，中止保护符合设计）。该中途状态随即用单步接口精确复原并核对与基线一致。修复方式：在 `build_transfer_plan` 中仅对**所选源格**做 `!stackable && count > 1` 前置检查（目标容器里存在此类格子不影响其它格子的计划），预演与执行计划阶段直接返回 `400 invalid_request`，并在 `tests/storage_transfer.rs` 增加回归测试 `preview_rejects_non_stackable_multi_count_slot`（连同目标容器含该格不阻塞的断言，共 11 项测试通过）。修复后全流程在全新数据目录 `data3` 上一次性通过。
- **卸载与模块移除**：所有成功搬运步骤完成后游戏窗口保持 `Responding = True`，无残留执行器模块；`Unload` 与 `module_gone` 在单步返回中均为 `true`。
- **存档落盘观察**：验收窗口约 3 秒内 `save.json` mtime 未变化（`1798209635.9927213` → 不变），符合“搬运只改内存，由游戏自身存档机制落盘”的预期；验收窗口外游戏后台自动保存曾正常更新 `save.json`（如 `1798208351` → `1798209493`），且三次自动备份均成功复制到存档文件（每份 5 个文件、含 `manifest.json` 与逐文件 SHA-256）。
- **回执兼容性**：3 条 `storage_transfer` 回执写入 `<数据目录>/logs/receipts/<id>.json`，同时出现在 `GET /api/v1/storage/receipts` 与既有 `GET /api/v1/receipts`、`GET /api/v1/receipts/{id}` 中；回执不含 `mode: "apply"`，不影响 M7 `applied_before`。验收完成后已通过 `POST /api/v1/shutdown` 关闭临时助手实例。
