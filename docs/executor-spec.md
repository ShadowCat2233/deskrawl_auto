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

## 4. 后续各轮摘要（开始前补写详细规范）

- **M8c-2**：钩子回调只处理注册消息，处理后改为 `WM_NULL` 并调用下一个钩子；重入标志；`catch_unwind`；该 crate 的发布配置使用 `panic = "unwind"` 并在 `architecture.md` 登记；IL2CPP 访问经 trait（`Il2cppRuntime`），生产实现放 `sys.rs`，测试用假运行时；`Probe` 返回线程核对。实机验收：`Probe` 报告回调线程等于窗口线程且 `il2cpp_is_vm_thread` 为真；加载、卸载后模块消失、游戏正常。
- **M8c-3**：把 `write_probe entries` 的识别规则移入 `deskrawl-game`，`deskrawl-adapt generate` 输出 `actions.json`；单元测试用虚构反汇编片段。
- **M8c-4**：`deskrawl-app` 加载组件 DLL 前核对其 SHA-256 等于随包清单；启用前核对第 4.3 节五步；`perform` 返回 `BulkResult`；`ExecReceipt` 入 store（schema 1）；设置 `settings.managed.auto_execute` 默认 `false`；会话开始时要求用户确认“没有在拖拽物品”，执行时要求鼠标左键未按下（D-023）；每次 `apply` 前备份存档目录。
- **M8c-5**：`ExecutingBulk` 状态与 `ManagedBackend::perform`、`executor_status`；穷举失败注入；首次 `apply` 限存入（D-023 的顺序）。
- **M8c-6**：接口、界面开关、风险说明（转述 D-022）；实机完整验收。
