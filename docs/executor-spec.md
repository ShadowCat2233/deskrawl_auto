# 进程内执行器规范（M8c）

依据：`docs/executor-spike.md`（机制、调用链、安全设计）、`docs/decisions.md` 的 D-016、D-020、D-021、D-022、D-023，以及 `docs/managed-spec.md`、`docs/write-spec.md`、`docs/gap-spec.md`。预研中的“待维护者事项 P-011 至 P-013”已由 D-023 决定，以 D-023 为准。

实现者只依据 `docs/` 与本机游戏文件，遵守 `clean-room.md` 与 `privacy.md`。仓库中不得出现游戏文本、地址、偏移、token 或代码摘要的实际值（测试夹具一律用虚构数据）。

## 1. 总则

- 每一轮只交付一个 crate 或一个明确范围，通过 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo build --release --workspace`、`cargo deny check licenses bans sources`，前端有改动时再加 `node --test "crates/deskrawl-http/web-tests/*.test.mjs"`。
- 关键行写中文注释说明“为什么”；错误类型明确；禁止 TODO、占位实现、“此处省略”；正常流程不 panic。
- `unsafe` 只允许出现在 `deskrawl-executor` 与 `deskrawl-app` 的 `sys.rs` 模块（沿用各 crate 现有约定），其余 crate 保持 `forbid`。
- 提交使用 `git commit -s -m "<Conventional Commit>" -- <明确路径>`，不要提交不属于本轮的文件。
- 不访问：`C:\Users\Administrator\Desktop\pro\Deskrawl-Assistant`、`deskrawl_auto-oracle`、`deskrawl_auto-keys`、`deskrawl_auto-acceptance`、Downloads、任何聊天与代理记录目录、端口 18741、名为 `Deskrawl-Assistant*` 的进程。

## 2. 范围与分轮

| 轮 | 内容 | 依赖 |
| --- | --- | --- |
| M8c-1 | `deskrawl-exec-proto`：协议、共享内存布局编解码、`actions.json` 模型与校验 | 无 |
| M8c-2 | `deskrawl-executor`（cdylib）：钩子回调、共享内存、`Arm/Probe/Unload`、IL2CPP 抽象与假运行时测试；实机只做 `Probe` 与安装卸载 | M8c-1 |
| M8c-3 | `deskrawl-game` 识别规则入库、`actions.json` 生成、`deskrawl-adapt generate` 输出 | M8c-1 |
| M8c-4 | `deskrawl-app`：钩子安装与移除、共享内存客户端、启用前核对、`ExecReceipt`、`perform` | M8c-1 至 3 |
| M8c-5 | `deskrawl-managed`：`ExecutingBulk` 状态、`auto_execute` 设置、模拟 `perform`、穷举失败注入 | M8c-1 |
| M8c-6 | `deskrawl-http` 与前端：设置、风险说明、状态与回执展示；实机完整验收 | M8c-4、5 |

M8c-2 与 M8c-3 可并行，M8c-4 与 M8c-5 可并行。本文第 3 节为 M8c-1 的详细规范，其余各轮开始前补写对应小节。

## 3. M8c-1：`deskrawl-exec-proto`

### 3.1 要求

- 纯库，无 `unsafe`，无 I/O；依赖只允许 `serde`、`serde_json`、`thiserror`、`sha2`（均已在工作区使用或已通过 `cargo deny`）。不依赖其他内部 crate。
- 所有编码都是定长小端二进制（共享内存部分）或 JSON（`actions.json`），编码与解码互为逆运算，解码对任何输入都不 panic，一律返回明确的错误类型。

### 3.2 共享内存布局

固定总长 `SHM_SIZE = 4096` 字节，`repr` 由手写的偏移常量与读写函数实现（不使用 `unsafe` 的结构体转换），所有整数小端。头部：

| 偏移 | 长度 | 字段 |
| --- | --- | --- |
| 0 | 8 | 魔数 `b"DKEXEC01"` |
| 8 | 4 | 协议版本 `PROTOCOL_VERSION = 1` |
| 12 | 4 | 宿主（`deskrawl_auto`）进程编号 |
| 16 | 8 | 请求序号 `request_seq`（宿主写，只增不减） |
| 24 | 8 | 已处理序号 `done_seq`（组件写） |
| 32 | 4 | 状态 `state`：0 空闲、1 已请求、2 执行中、3 完成、4 已撤销 |
| 36 | 4 | 命令种类 `kind`：1 `Arm`、2 `Probe`、3 `SalvageAll`、4 `SellAll`、5 `DepositAll`、6 `Unload` |
| 40 | 4 | 命令参数 `arg`（分解的品质值，其余为 0） |
| 44 | 4 | 保留，必须为 0 |
| 48 | 32 | 适配包标识摘要（SHA-256） |
| 80 | 8 | 请求中的背包摘要（前 8 字节，见 3.4） |
| 88 | 8 | 截止时间（宿主写，毫秒，单调时钟，仅供组件拒绝过期请求） |
| 96 | 160 | 保留，必须为 0 |
| 256 | 4 | 响应结果码 `outcome`（见 3.3） |
| 260 | 4 | 响应原因码 `reason`（`outcome` 为 `Refused` 或 `Failed` 时有意义，否则 0） |
| 264 | 4 | 响应 `returned_a`（分解件数或存入格数，没有则 0） |
| 268 | 4 | 响应 `returned_b`（存入的“未放入格数”，没有则 0） |
| 272 | 4 | 响应标志：位 0 `main_thread_ok`，位 1 `exception_present`，位 2 `armed` |
| 276 | 4 | 回调线程编号 |
| 280 | 4 | 游戏窗口线程编号 |
| 284 | 4 | 执行耗时（微秒） |
| 288 | 4 | 组件版本（`major<<16 | minor<<8 | patch`） |
| 292 | 4 | 异常文本长度（UTF-16 代码单元数，最大 128） |
| 296 | 8 | 执行前背包摘要 |
| 304 | 8 | 执行后背包摘要 |
| 312 | 256 | 异常文本（UTF-16LE，定长，超出截断） |
| 568 | 456 | 保留，必须为 0 |
| 1024 | 3072 | 载荷区：前 4 字节为长度，其后为 UTF-8 JSON（仅 `Arm` 使用） |

- 解码时校验魔数、版本、`kind` 与 `arg` 合法、保留区为 0；`state` 与 `kind` 的组合不合法时返回 `InvalidState`。
- `Arm` 命令的三个条目写入载荷区，内容是 `ArmPayload` 的 JSON，含适配包标识、`GameAssembly.dll` 的大小与修改时间、`actions.json` 的 `executor` 条目数组（见 3.5）。载荷（含 4 字节长度前缀以外的 JSON）超过 3072 - 4 字节返回 `PayloadTooLarge`；非 `Arm` 命令的载荷区必须全 0。

### 3.3 命令与响应的 Rust 类型

- `Command`：`Arm(ArmPayload)`、`Probe`、`SalvageAll { rarity: Rarity }`、`SellAll`、`DepositAll`、`Unload`。`Rarity` 为 `Common=0, Uncommon=1, Rare=2, Epic=3`（以预研中的 0–3 为准，名称仅用于内部显示，实际合法性由 `actions.json` 的 `args` 决定）。**协议中没有方法名、token、地址或任意参数**。
- `Outcome`：`Ok=0, NoOp=1, NotStarted=2, Failed=3, Unknown=4, Refused=5`；另有 `RefusedReason`（原因枚举，见下），`Refused` 用于组件在前置检查时拒绝：`NotArmed`、`ThreadMismatch`、`SaveBusy`、`ReceiverMissing`、`SignatureMismatch`、`ArmCheckFailed`、`Expired`、`Reentrant`、`UnknownCommand`。原因码存在响应的 `reason` 字段，类型 `Response` 里用枚举表达，不让调用方解析裸数字。
- `Request` 与 `Response` 提供 `encode(&self, buf: &mut [u8; SHM_SIZE])` 与 `decode(&[u8; SHM_SIZE])`，以及宿主侧“开始请求”“撤销请求”、组件侧“领取请求”“写响应”的纯函数状态转换，状态转换不合法返回错误。
- 序号规则：组件只处理 `request_seq > done_seq` 且 `state == 已请求` 的请求；撤销（`state` 由宿主改为已撤销）后组件不得执行；重复投递不重复执行。

### 3.4 背包摘要

`inventory_signature(slots: impl Iterator<Item = SlotDigest>) -> u64`：对每个非空格子，按格子序号、容器、物品定义编号、数量、锁定位、品质依次计算 SHA-256，取前 8 字节为摘要；`SlotDigest` 是本 crate 定义的纯数据结构。组件与宿主用同一个函数计算，保证可比较。空背包的摘要为固定常量，并在测试中固定。

### 3.5 `actions.json` 模型与校验

```text
{ "schema": 1,
  "executor": [
    { "key": "salvage_all_by_rarity" | "merchant_sell_all" | "storage_deposit_all",
      "class": { "image": "...", "namespace": "...", "name": "..." },
      "method": { "token": u32, "static": bool, "params": ["类型全名"], "returns": "类型全名" },
      "rva": u32,
      "code_sha256_16": "32 个小写十六进制字符",
      "receiver": null | { "class": { ... }, "static_field": "..." },
      "args": [u32] } ] }
```

- 类型 `ActionsFile`、`ExecutorEntry`、`ClassRef`、`MethodSig`、`ReceiverRef`；`serde(deny_unknown_fields)`。
- `ActionsFile::parse(&[u8]) -> Result<ActionsFile, ActionsError>` 与 `validate()`：
  - `schema == 1`；`executor` 恰好三个条目，三个 `key` 各出现一次；
  - 分解：`static == true`、`receiver == null`、`params == ["<枚举类型的全名>"]` 且恰好 1 个、`returns` 为 32 位整数类型名、`args` 恰好 4 个且值各不相同、不得大于 3；
  - 出售：`static == false`、`params` 为空、`returns` 为空类型名、`receiver` 非空、`args` 为空；
  - 存入：`static == false`、`params` 为空、`receiver` 非空、`args` 为空；
  - `code_sha256_16` 恰好 32 个小写十六进制字符；`rva != 0`；`token != 0`；`class.image`、`class.name` 非空；字符串长度各不超过 256；
  - 任何不合格都返回带条目与字段名的错误。
- `ArmPayload { adapter_id, assembly_size, assembly_mtime_unix, entries }` 与 `ArmPayload::from_actions(adapter_id, size, mtime, &ActionsFile)`，`encode/decode` 为 JSON，长度限制见 3.2。
- 与适配包集成（`manifest` 的哈希清单与签名）由 `deskrawl-adapt` 现有校验负责，本 crate 不做。

### 3.6 测试

- 编码解码往返：每种命令、每种响应、边界长度的异常文本（0、128、超过 128 被截断）。
- 魔数、版本、保留区非零、非法 `kind`、非法 `arg`、`state` 与 `kind` 不合法组合、缓冲区被改写任意单个字节后的行为（解码要么得到另一个合法值，要么返回错误，绝不 panic；可用穷举所有偏移与若干字节值的测试覆盖）。
- 序号与状态转换：正常一问一答、重复投递、撤销后领取、乱序序号、回绕保护（`u64` 不回绕，到上限返回错误）。
- `actions.json`：合法样例（虚构数据）通过；逐字段篡改（缺条目、重复 key、静态性不符、参数不符、`args` 越界或重复、摘要格式、未知字段、超长字符串）全部被拒绝，错误中带字段名。
- `inventory_signature`：与格子顺序、容器、数量、锁定位、品质各自相关；空背包为固定常量。
- 文档注释写明每个偏移的含义；`architecture.md` 的依赖表登记新 crate；`gap-spec.md` 第 8 节 `actions.json` 条目指向本文第 3.5 节；`CHANGELOG.md` 记一行。

### 3.7 验收

通过第 1 节全部门禁，新增测试不少于 40 个，并提交报告：新增文件、测试数量、门禁输出摘要、与本规范的偏离及理由。

## 4. M8c-2：`deskrawl-executor`（cdylib）

### 4.1 要求

- 新 crate `deskrawl-executor`，`crate-type = ["cdylib", "rlib"]`（rlib 供测试与示例使用）。依赖：`deskrawl-exec-proto`、`windows-sys`（与工作区现有版本一致，只增加所需 feature）。不依赖其他内部 crate。
- `unsafe_code = "deny"`，只在 `sys.rs` 放开，且 `undocumented_unsafe_blocks = "deny"`：每个 `unsafe` 块上写中文 `// SAFETY:` 说明不变量。除 `sys.rs` 外的逻辑（命令处理、核对、状态转换）全部是安全 Rust，并通过 trait 与系统隔离，便于用假实现测试。
- 工作区发布配置现为 `panic = "abort"`。Cargo 不支持按 crate 覆盖 panic 策略，因此：把工作区 `[profile.release]` 与 `[profile.dev]`（如有）的 `panic` 改为 `"unwind"`，在 `docs/architecture.md` 登记理由（组件在游戏进程内运行，panic 必须在 FFI 边界被捕获并转成响应，不能终止游戏）；回调入口用 `std::panic::catch_unwind` 包住，捕获后写 `Failed`/`Internal` 响应。其余二进制行为不变，工作区的 `panic = "deny"` lint 与禁止 `unwrap/expect` 的规则继续生效。
- 不创建线程，不在 `DllMain` 中做任何工作（`DllMain` 只对 `DLL_PROCESS_ATTACH` 调用 `DisableThreadLibraryCalls` 并返回真），不写游戏内存，不修改任何游戏文件、注册表或 PlayerPrefs。

### 4.2 导出与回调

- 导出 `deskrawl_executor_hook_proc`：`extern "system" fn(code: i32, wparam: usize, lparam: isize) -> isize`，是 `WH_GETMESSAGE` 的 `GetMsgProc`。逻辑：
  1. `code < 0` 直接 `CallNextHookEx`；
  2. 仅当 `wparam == PM_REMOVE` 且消息号等于本组件注册的消息（`RegisterWindowMessageW`，名称含协议版本，例如 `deskrawl_auto.executor.v1`）才处理，把该消息的 `message` 改成 `WM_NULL`，其他消息原样交给 `CallNextHookEx`；
  3. 处理 = 用消息的 `lParam`（宿主进程编号）打开共享内存 `Local\deskrawl_auto.executor.<pid>`（只读写映射，成功后缓存，宿主编号变化时重新打开），然后调用 `handle_request`。
- 再导出 `deskrawl_executor_version() -> u32` 供宿主加载后核对组件版本。
- 重入保护：模块内一个 `AtomicBool`，处理期间再进入的回调直接放行不处理。
- 线程核对：第一次处理时记录当前线程编号与游戏窗口线程编号（用 `GetCurrentThreadId` 与 `GetWindowThreadProcessId(窗口)`，窗口取本进程中第一个可见的顶层窗口，找不到则 `ThreadMismatch`），此后每次核对；同时要求 `il2cpp_is_vm_thread(null)` 为真且 `il2cpp_thread_current` 非空。

### 4.3 `handle_request` 与运行时抽象

- 纯安全 Rust，入参：共享内存缓冲区（`&mut [u8; SHM_SIZE]`）、`&mut dyn Il2cppRuntime`、`&dyn Platform`、`&mut ExecutorState`。流程严格按 `deskrawl-exec-proto` 的状态转换：`component_claim` → 校验截止时间与序号 → 执行 → `component_respond`。
- `Platform` trait：当前线程编号、游戏窗口线程编号、单调时钟（毫秒）、加载的 `GameAssembly.dll` 的基址、路径、大小与修改时间。
- `Il2cppRuntime` trait（生产实现在 `sys.rs`，测试用假实现）：
  - `resolve_class(image, namespace, name) -> Option<ClassHandle>`；
  - `find_method_by_token(class, token) -> Option<MethodInfo>`，`MethodInfo` 含参数个数、参数类型全名、返回类型全名、是否静态、代码地址；
  - `read_code_bytes(address, len) -> Option<Vec<u8>>`（读取入口处 `CODE_DIGEST_LEN` 字节，由 `deskrawl_exec_proto::code_digest_hex` 计算摘要；该函数与常量已在 proto 中提供，生成器与组件共用，不得另写算法；`write_probe entries` 原来的 `.pdata` 范围算法作废）；
  - `static_field_object(class, field) -> Option<ObjectHandle>`（读单例，并核对原生对象存活标志由游戏方法 `UnityEngine.Object` 的原生指针字段表示，通过运行时抽象返回 `alive: bool`）；
  - `invoke(method, receiver: Option<ObjectHandle>, args: &[Arg]) -> InvokeResult { Ok(Value) | ManagedException(String) }`；
  - `is_vm_thread() -> bool`、`save_system_busy() -> Option<bool>`、`game_state_allows() -> Option<bool>`（游戏状态为游玩中、城镇、不在一局中，具体字段由 `Arm` 条目之外的固定只读规则读取；本轮若无法从 IL2CPP 导出可靠取得，则 `game_state_allows` 返回 `None` 并让宿主在外部只读检查，组件侧对 `None` 视为“不额外拒绝”，在文档中说明）。
- `ExecutorState`：是否已 `Arm`、已解析的三个方法与接收对象字段、记录的线程编号、重入标志、上次处理序号。
- 命令行为：
  - `Probe`：不调用游戏方法；写响应标志 `main_thread_ok`、线程编号、组件版本、`armed`；已 `Arm` 时再核对三个方法仍可解析。
  - `Arm(payload)`：先核对 `GameAssembly.dll` 的大小与修改时间等于载荷；再对每个条目按 `executor-spike.md` 第 4.3 节第 3、4、5 步逐项核对（类、token、静态性、参数个数与类型名、返回类型名、代码地址 = 基址 + `rva`、代码摘要、接收对象静态字段存在）；全部通过才 `armed`；任一失败 `Refused/ArmCheckFailed`，并清除已 `armed` 状态。
  - `SalvageAll/SellAll/DepositAll`：未 `Arm` → `NotArmed`；线程不符 → `ThreadMismatch`；存档系统“忙” → `SaveBusy`；接收对象缺失或原生对象不存活 → `ReceiverMissing`；请求摘要（`request.signature`，宿主写入的背包摘要）与组件现读背包得到的摘要不同 → `SignatureMismatch`（背包读取经 `Il2cppRuntime::inventory_digest()` 抽象返回 `Option<u64>`，用 proto 的 `inventory_signature`，读不到则 `SignatureMismatch`）；通过后记录执行前摘要，调用，记录执行后摘要与耗时；返回值按方法签名解释（分解 `Int32`，存入为 `(Int32, Int32)`），托管异常 → `Failed/ManagedException` 并带异常文本；分解参数只允许 `args` 中的四个值之一。
  - `Unload`：清除 `armed`、缓存与共享内存映射，写 `Ok`。
- 每个动作都不重试；分解、出售的前置不满足一律拒绝，不降级。

### 4.4 测试（假运行时，不碰游戏）

- 每条命令的成功路径，以及每种拒绝与失败：未 `Arm`、`Arm` 时 token、静态性、参数、返回类型、RVA、摘要、接收对象各自不符，大小或时间不符；线程不符；保存忙；接收对象缺失；摘要不符；托管异常；越界品质；截止时间已过；重复序号；撤销后领取；重入。
- 状态与回执：每次处理后缓冲区都能被 `deskrawl-exec-proto` 解码，且字段符合预期；panic 注入（假运行时故意 panic）被转成 `Failed/Internal`，缓冲区仍合法。
- 至少 40 个测试。

### 4.5 实机验收（只做 `Probe` 与安装卸载，不 `Arm`，不调用任何游戏方法）

提供示例 `crates/deskrawl-executor/examples/hook_probe.rs`（宿主侧，`unsafe` 同样只在该示例的 `sys` 模块，并按 `deskrawl-app` 现有约定写注释）：

```
cargo run -p deskrawl-executor --example hook_probe -- --pid <游戏进程编号> --dll <deskrawl_executor.dll 路径> probe
cargo run -p deskrawl-executor --example hook_probe -- --pid <游戏进程编号> --dll <路径> install-uninstall
```

- 做法：宿主 `LoadLibraryW` 加载组件 DLL，取回调地址；创建共享内存；按进程编号找游戏主窗口与窗口线程；`SetWindowsHookExW`；写 `Probe` 请求，`PostMessageW` 注册消息；轮询状态；打印响应；`Unload`；`UnhookWindowsHookEx`；确认游戏进程模块列表中该模块已消失（`CreateToolhelp32Snapshot` 只读枚举）。
- 实机条件：D-021、D-022、D-023 允许；游戏在城镇，用在线角色。开始前不需要备份存档（本轮不写任何存档数据），但仍要确认游戏在 `Probe` 之后继续正常运行（再读一次只读状态与 `state_probe`）。
- 报告中要写明：回调线程是否等于窗口线程、`il2cpp_is_vm_thread` 是否为真、卸载后模块是否消失、游戏是否正常；若线程假设不成立，立即停止并报告，不要自行改方案。
- 钩子安装在目标线程上，卸载后若游戏崩溃或异常，立即停止所有实机动作并报告。

## 5. M8c-3：生成 `actions.json`

- `deskrawl-game`：把 `crates/deskrawl-game/examples/write_probe.rs` 中 `entries` 子命令的识别规则移入库，新增模块 `executor_entries`，对外 `pub fn discover_executor_entries(game: &GameFiles) -> Result<ExecutorEntries, EntriesError>`；`ExecutorEntries` 能转换为 `deskrawl_exec_proto::ActionsFile`。识别规则保持原样：每条规则的候选必须恰好一个，否则返回带规则名的 `EntriesError::NotUnique/NotFound`，不生成。代码摘要从磁盘上的 `GameAssembly.dll` 读取方法入口处 `CODE_DIGEST_LEN` 字节，用 `deskrawl_exec_proto::code_digest_hex` 计算（不用 `.pdata`）。`write_probe entries` 改为调用库函数，保持输出不变。
- `deskrawl-adapt`：`generate` 额外输出 `data/actions.json`（规格 `gap-spec.md` 第 8 节与本文 3.5），识别失败时不输出该文件并在 `generate` 的人类可读输出里说明原因，退出码仍为 0（只读与锁定功能不受影响）；`pack/verify/inspect/diff` 把 `actions.json` 当作可选数据文件，按 `gap-spec.md` 的哈希清单规则处理；`verify` 对存在的 `actions.json` 调用 `ActionsFile::validate`。
- 测试：识别规则用虚构的反汇编片段与虚构元数据（沿用 `deskrawl-game` 现有测试夹具的方式）；候选 0 个、2 个、签名不符各自报错；`actions.json` 往返；`generate` 在没有游戏文件时的行为不变。至少 20 个新测试。
- 实机（只读）：在本机游戏上运行 `deskrawl-adapt generate --game <游戏目录> --out <临时目录>`，确认生成了通过 `validate` 的 `actions.json`；临时目录结束后用单条 `Remove-Item -LiteralPath` 删除；报告中不得贴出 token、RVA 或摘要的值。

## 6. M8c-5：托管状态机的 `ExecutingBulk`

- 只改 `deskrawl-managed`（以及它依赖的 `deskrawl-store` 设置结构），不依赖 `deskrawl-executor` 或 `deskrawl-app`。
- 设置：`settings.managed.auto_execute: bool`，默认 `false`，`schema` 与迁移沿用现有设置文档的规则（旧文件缺字段时按默认值读入，不报错）。
- `ManagedBackend` 增加（带默认实现，使现有后端无需改动）：`executor_status(&mut self) -> ExecutorStatus`（`Unavailable(原因) | Available`，默认 `Unavailable(NotImplemented)`）与 `perform(&mut self, request: &BulkRequest) -> Result<BulkResult, ManagedError>`（默认返回 `ManagedError::ExecutorUnavailable`）。类型 `BulkRequest`、`BulkResult`、`BulkAction`、`BulkOutcome` 按 `executor-spike.md` 第 5.1 节。
- 状态机：提交点之后，若 `auto_execute` 为真、写入允许规则满足（在线角色需要 `writes.allow_online`）、`executor_status` 为 `Available`、本会话用户已确认“没有在拖拽物品”（新增后端方法 `drag_confirmed()`，默认 `false`），则进入 `ExecutingBulk`，否则沿用 `AwaitingUser`，并在状态里写明原因（枚举，供界面显示）。
- `ExecutingBulk` 的转换：`Ok`/`NoOp` → `Verifying`；`NotStarted` → `Paused`（可重试，计数器加一，连续 3 次后停止）；`Failed`、`Unknown`、`Refused` → `Stopped`，`Unknown` 的回执要求用户检查游戏；`perform` 返回错误 → `Stopped`。
- 首次 `apply` 限制：同一数据目录首次成功执行前，只允许 `DepositAll`；计划里的分解或出售在首次成功前不执行，保持人工步骤，并在计划说明中写明原因（D-023）。
- `Verifying`：沿用现有核验，另外对照 `BulkResult.returned`：分解件数或存入格数应等于读回中消失的格子数，不等时记为警告，不改变结论。
- 回执：`BulkResult.receipt` 的编号写入轮次回执（只记录编号字符串，真实 `ExecReceipt` 在 M8c-4 由 app 写）。
- 测试：模拟后端实现 `perform`，按 `executor-spike.md` 第 2.2 节规则建模三个批量方法（跳过锁定、受保护、开关范围、战斗自动化、仓库容量）；对“每一步 × 每类失败”（`NotStarted`、`Failed`、`Unknown`、`Refused`、返回值不符、核验发现锁定物品丢失、`perform` 返回错误）穷举断言状态与回执；`auto_execute=false`、执行器不可用、在线角色未允许、未确认拖拽各自走回 `AwaitingUser`；重启后恢复为 `Paused`。至少 30 个新测试；现有测试全部保持通过。

## 7. M8c-4a：保存忙标志进组件，背包校验改为宿主侧（D-024）

M8c-2 的实机结果与偏离清单显示：生产运行时读不到存档系统“忙”标志、背包摘要与游戏状态，所有批量命令都会被拒绝。处理方式：

- **保存忙标志必须由组件在主线程自己读**（分解与存入自己不检查，见预研第 2.2 节）。`actions.json` 增加顶层可选对象 `reads`：

  ```text
  "reads": { "save_busy": { "class": ClassRef, "static_field": "...", "field_offset": u32 } }
  ```

  含义：`class` 的静态字段 `static_field` 是存档系统单例，`field_offset` 是该对象上“忙”布尔字段的偏移（与 `deskrawl-game` 的 `write.rs` 中 `pick_busy` 的结构识别规则得到的是同一个字段）。`reads` 缺失时 `actions.json` 仍合法，但执行器不可用（`Arm` 拒绝，原因“缺少保存忙读取规则”）。`deny_unknown_fields` 与字段校验（非空、长度、无 NUL、`field_offset != 0` 且小于 65536）照旧；`schema` 保持 1，因为还没有发布过任何适配包。
- **背包摘要改为宿主侧校验**：组件不读背包。请求里的 `expected_signature` 为 0 表示“组件不核对”，非 0 时组件仍按 M8c-2 的接口拒绝（`SignatureMismatch`，生产实现永远无法证明相等，所以宿主必须写 0）。宿主在投递前一刻只读核对背包摘要，响应回来后再读一次，以此判断与计划的一致性；两次读取之间只隔一次主线程消息处理，窗口足够小。
- **游戏状态（游玩中、城镇、不在一局中）仍由宿主只读核对**；组件侧 `game_state_allows` 保持 `None` 表示不额外拒绝。
- 回执中记录“背包校验由宿主完成”。

交付：

- `deskrawl-exec-proto`：`ActionsFile` 增加 `reads` 与校验，`ArmPayload` 带上它；测试补齐（缺失、重复、越界偏移、未知字段）。
- `deskrawl-game`：生成器输出 `reads.save_busy`（复用现有结构识别，候选不是恰好一个就不输出 `reads`，并在 `generate` 的人类可读输出里说明）。
- `deskrawl-adapt`：`verify` 把 `reads` 当作 `actions.json` 的一部分校验。
- `deskrawl-executor`：`Arm` 时核对 `reads.save_busy`（类存在、静态字段存在、单例非空时偏移处可读）；生产运行时 `save_system_busy()` 经 IL2CPP 读取该字节：单例为空或读取失败返回 `None`（视为忙，拒绝）；`expected_signature == 0` 时跳过摘要核对。
- 类型名格式问题：M8c-2 偏离项 9 指出组件用 `il2cpp_type_get_name` 得到的类型全名必须与生成器写入的格式一致。本轮补一个测试夹具说明两端的约定（例如嵌套类型分隔符、泛型写法），生成器与组件按同一约定。若无法在不运行游戏的情况下确定，则在实机验收（下一小节）中核对并按实际格式修正生成器，把约定写进 `docs/gap-spec.md`。
- 实机验收（只读加探测）：重新 `generate` 到临时目录，`hook_probe` 增加子命令 `arm --actions <actions.json> --adapter-id <id>`：安装钩子、发 `Arm`、打印响应（含失败检查名）、`Unload`、卸载钩子。`Arm` 只核对，不调用任何游戏批量方法。若 `Arm` 失败，按失败检查名修正（生成器或组件），重复直到通过或确认需要维护者决定；不要发送任何批量命令。游戏需保持在城镇附近但此轮不要求。

实现说明（比上文更严格的地方）：`Arm` 对 `reads.save_busy` 还要求单例静态字段的类型就是声明类型自身、偏移处恰好有一个布尔类型的实例字段；读取前核对对象的类是该类型或其子类，读到的字节只接受 0 或 1。`hook_probe arm` 在 `Arm` 之前先发一次 `Probe`，线程核对不通过时不发 `Arm`。

## 8. M8c-4b：`deskrawl-app` 集成

- `deskrawl-app` 的 `sys.rs` 增加钩子安装与移除、共享内存创建与映射、投递消息、读取游戏窗口线程；结构沿用 `hook_probe` 的做法，但放进 `deskrawl-app` 并带完整错误类型。
- 组件 DLL 随发布包放在程序旁（`deskrawl_executor.dll`），加载前核对其 SHA-256 等于随包的清单（发布脚本把它纳入 `SHA256SUMS` 与签名，`docs/release.md` 补充）；不允许从其他路径加载。
- `ManagedBackend::executor_status`：检查设置、适配包与 `actions.json`、`GameAssembly.dll` 大小与修改时间、DLL 哈希、进程在城镇与不在一局中、窗口可见；不满足时返回具体原因。
- `perform`：
  1. 前置：`writes.allow_online`（在线）、`auto_execute`、首次 `apply` 限制（`bulk_applied_before`）、会话拖拽确认、鼠标左键未按下（`GetAsyncKeyState`）、模式；
  2. 每次 `apply`（及 `test`）前备份存档目录（沿用 M7 的备份实现，不得批量删除旧备份）；
  3. 安装钩子并 `Arm`；宿主只读核对背包摘要并写 0 到 `expected_signature`；投递命令；按 4.4 的超时轮询（2 秒未开始则撤销，10 秒未完成为 `unknown`）；
  4. 读回背包，计算 `after`，生成 `ExecReceipt`（schema 1，写入 store 的 `receipts`，遵守现有回执命名与原子写入，不含地址、偏移、uid 只留摘要）；
  5. 无论结果如何，随后发送 `Unload` 并移除钩子；
  6. `dry_run` 只做 `Probe` 与前置检查；`test` 只允许存入且背包恰有一件未锁定物品。
- 设置：`settings.managed.auto_execute`（M8c-5 已有）通过现有设置接口可读写；打开需要请求体带 `confirm_risk: true`（界面的二次确认在 M8c-6）。
- 测试：用假执行器（可注入各类响应与超时的 `Executor` trait 实现）覆盖 `perform` 的全部分支与回执；共享内存与钩子的真实实现只做不触及游戏的单元测试（对本进程的假窗口线程）。

## 9. M8c-6

接口、界面开关、风险说明（转述 D-022）；实机完整验收，顺序按 D-023（存入、最低品质分解、只开一个品质开关的出售），每一步之前完整备份存档目录。