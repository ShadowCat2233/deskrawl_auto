# 托管模式规范（M8）

M8 按 `managed-spike.md` 第 4.4 节的方案 (c1) 与第 5、6.1 节实现：

- 游戏自己循环刷图；
- 托管模式只读取状态，用 M5 规则判定背包物品，再用 M7 的单字节写入锁定要保留的物品；
- 批量出售、分解或存入，由用户在游戏中按下游戏自带的按钮，托管模式随后读回结果。

本文只记录在预研之上的决定；与预研冲突时以本文为准。

## 1. 范围

- **M8a**：
  - `deskrawl-managed`：状态机、`ManagedBackend` trait、模拟后端，以及预研第 5.4 节的全部失败注入测试；
  - `managed` 文档（store 的 `Managed`，schema 1）；
  - 接口 `GET/POST /api/v1/managed`、`POST /api/v1/managed/run|pause|stop|reset`；
  - 前端“托管”标签页。
- **M8b**：
  - 真实后端：`deskrawl-game` 提供只读的游戏状态接口（按预研第 2.3 节）；
  - 锁定复用 M7 的写入流程与回执，接口语义不变。
- **M8c-5**：自动执行批量动作的状态机部分，见第 4 节（执行器本身见 `executor-spec.md`）。
- **不做**：
  - 界面输入（模拟点击、按键）；进程内执行器按 D-022 另行实现，见第 4 节；
  - 单件移动与换装；
  - 修改游戏设置或注册表。

## 2. 决定

- **托管状态的持久化**：
  - 状态机的当前状态、轮次计数与最近一轮的计划保存在 `managed` 文档中，经 store 原子写入；
  - 程序重启后状态一律恢复为 `Paused`（若之前在运行）或 `Idle`，不会自动继续。
- **在线角色**：
  - 锁定步骤遵守 `settings.writes.allow_online`（M7），默认拒绝；
  - 被拒绝时托管停在 `Paused`，原因写入状态。
  - 只读的观察与规划在在线角色上照常进行，界面可以显示“若允许，将锁定 N 件”。
- **等待用户**：
  - `AwaitingUser` 状态中，界面显示需要用户在游戏中按下的按钮名称（取自游戏的本地化文本）和将受影响的物品数量；
  - 检测到背包变化后进入 `Verifying`；
  - 等待超时（默认 10 分钟，可配置 1–60 分钟）后进入 `Paused`。
- **核验**：
  - 批量动作完成后，所有被托管锁定的物品必须仍在原位且仍为锁定；
  - 任何一件丢失时立即 `Stopped`，回执中标为严重错误。
- **限额**：
  - 每轮最多锁定 50 件；
  - 同一数据目录第一次托管锁定只允许 1 件，沿用 M7 的规则；
  - `max_cycles`（默认 0，表示不限）与 `time_budget_minutes`（默认 0，表示不限）。
- **回执**：
  - 锁定回执沿用 M7；
  - 每轮另有一份摘要回执，存放在 `logs\receipts\managed-<轮 id>.json`，日志类别为 `managed`。
- **事件**：SSE 新增 `managed` 事件，内容为状态、轮次与当前步骤。

## 3. 验收

- **模拟后端**：
  - 跑完一整轮：观察 → 规划 → 锁定 → 等待用户 → 核验；
  - 在每个步骤注入每一类失败，状态机最终都处于 `Paused` 或 `Stopped`，回执一致（预研第 5.4 节）；
  - 暂停与恢复后重新规划；
  - 提交点之前的回滚：只解锁托管自己加的锁，从不解锁用户原有的锁。
- **接口与前端**：接口集成测试覆盖全部接口；前端纯函数有 `node --test` 测试。
- **实机**：
  - 在线角色上：只读状态监视，以及“若允许将锁定 N 件”的规划，并截图；
  - 真实锁定与完整一轮：等待 P-010（本地角色）与 P-006。
- 质量门槛全绿。

## 4. 自动执行（M8c-5）

依据 D-022、D-023 与 `executor-spec.md` 第 6 节。`deskrawl-managed` 只决定“是否执行、执行后怎么走”，执行器由应用层经 `ManagedBackend::perform` 提供（M8c-4）。

- **设置**：`managed` 文档的 `settings.auto_execute`，默认 `false`。旧文件没有该字段时按 `false` 读入，`schema` 仍为 1，不需要迁移。
- **后端扩展**（都有默认实现，现有后端不用改）：`executor_status`（默认不可用：`not_implemented`）、`perform`（默认返回“执行器不可用”）、`drag_confirmed`（默认 `false`）、`writes_allow_online`（默认 `false`）、`bulk_applied_before`（默认 `false`）。
- **提交点之后**：下列条件按顺序检查，全部满足才进入新状态 `ExecutingBulk`，否则沿用 `AwaitingUser`，并把第一个不满足的原因写入 `state.manual` 与 `round.commit.manual`：
  1. `auto_execute` 为真（`auto_execute_off`）；
  2. 在线角色需要 `writes.allow_online`，读不到角色模式时按在线处理（`online_not_allowed`）；
  3. 首次限制（`first_apply_deposit_only`）：同一数据目录首次成功 `apply` 之前只允许全部存入；分解与出售保持人工步骤，原因写入计划的 `execution` 说明；
  4. 执行器可用（`executor_unavailable`，附原因）；
  5. 本会话已确认“没有在拖拽物品”（`drag_not_confirmed`）。

  从暂停继续时重新检查一次，所以暂停期间打开或关闭 `auto_execute` 会生效。
- **`ExecutingBulk`**：每次推进至多调用一次 `perform`，模式固定为 `apply`，请求带提交点的背包摘要。调用前：
  - 正在保存、离开城镇等短暂条件：等待，超过 30 秒暂停；
  - 背包已与提交点不同：不调用，直接 `Verifying`，因此同一轮不会执行两次（包括重启前已经执行、状态未保存的情况）；
  - 条件不再满足（例如执行器被卸载）：退回 `AwaitingUser`。
- **结果**：`ok`、`no_op` → `Verifying`；`not_started` → `Paused`，可继续重试，连续 3 次 → `Stopped`（`executor_not_started`）；`failed` 或 `perform` 返回错误 → `Stopped`（`executor_failed`）；`refused` → `Stopped`（`executor_refused`）；`unknown` → `Stopped`（`executor_unknown`），轮次回执的 `check_game` 为真，要求用户在游戏中检查。提交点之后不能回滚。
- **核验**：沿用第 2 节。分解与存入还要对照执行器的返回件数与读回中消失的格子数，不等时只在 `verification.warnings` 记警告，不改变结论。
- **回执**：每次 `perform` 在 `round.bulk` 记一条（结果、返回值、前后摘要、异常、执行回执编号）。真实的 `ExecReceipt` 由应用层写出（M8c-4）。
- **重启**：`ExecutingBulk` 与其他运行中状态一样恢复为 `Paused`，原因说明继续时会先读回背包。
