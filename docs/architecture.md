# 架构

Windows x64 桌面程序。原生窗口内嵌 WebView2，界面通过本机 HTTP API 与后端通信。后端负责读取（以及按用户指令修改）游戏进程中的物品状态，并按用户规则筛选装备。

## Workspace

Rust 2024 edition，单一 cargo workspace，`resolver = "3"`。所有 crate 版本号统一由 `[workspace.package]` 管理，`publish = false`。

| crate | 类型 | 职责 | 允许依赖的内部 crate |
| --- | --- | --- | --- |
| `deskrawl-core` | lib | 规则模型、判定、物品/词条模型、预览计算。无 I/O，无 Windows API。 | — |
| `deskrawl-exec-proto` | lib | 进程内执行器协议（`executor-spec.md` 第 3 节、`m14a-spec.md`、`m16-spec.md`）：v4 版 65536 字节（64 KiB）共享内存布局的定长小端编解码、命令与响应、宿主与组件的纯函数状态转换、背包摘要、`actions.json` 模型与校验、`Arm`/`ArmManaged`/`ArmM14`/`ArmM16` 载荷。纯计算，无 I/O、无 `unsafe`；外部依赖只有 `serde`、`serde_json`、`thiserror`、`sha2`。 | — |
| `deskrawl-executor` | cdylib + rlib | 进程内执行器组件（`executor-spec.md` 第 4 节）：由宿主经 `WH_GETMESSAGE` 线程钩子加载进游戏进程，导出钩子回调 `deskrawl_executor_hook_proc` 与 `deskrawl_executor_version`；在游戏窗口线程处理共享内存中的 `Arm`/`Probe`/批量命令/`Unload`；命令处理是纯安全 Rust，经 `Platform` 与 `Il2cppRuntime` trait 与系统隔离（测试用假实现）。`unsafe` 只在 `sys` 模块（以及 `hook_probe` 示例的 `sys` 模块）。rlib 只供测试与宿主侧示例链接。 | exec-proto |
| `deskrawl-store` | lib | 数据目录解析、原子写、备份、JSONL 日志、配置迁移。 | core |
| `deskrawl-game` | lib | 进程/模块枚举、内存读写、PE 与 IL2CPP metadata 解析、物品对象读取、写操作。 | core |
| `deskrawl-adapt` | lib | 适配包规范（见 `gap-spec.md`）、验签、信任库、来源加载、本机布局生成。 | core, game |
| `deskrawl-adapt-cli` | bin `deskrawl-adapt` | 适配包命令行工具；发布签名命令（`release-sign`、`release-verify`）。 | adapt, store, updater |
| `deskrawl-http` | lib | 本机 HTTP 服务、安全中间件、路由、内嵌静态资源（见 `api.md`）。 | core, store |
| `deskrawl-managed` | lib | 托管模式（`managed-spec.md`）：设置与 `managed` 文档、计划、状态机、轮次回执、`ManagedBackend` trait 与模拟后端。纯逻辑，无 I/O；读取与写入经应用层实现的后端。M8 只用到 core 与 game。 | core, game, store |
| `deskrawl-steam` | lib | Steam 社区客户端（`steam-spec.md`）：会话与 SteamID、库存、行情、上架、挂单与撤单，主机白名单、限速与退避。登录窗口与 Cookie 读取在 `deskrawl-app` 的 bin。 | core, store |
| `deskrawl-updater` | lib | GitHub Releases 更新检查、发布包验签与替换。 | store |
| `deskrawl-app` | lib + bin `deskrawl_auto` | lib：应用状态与第 3 节接口（`app-spec.md`），游戏访问经 `GameBackend` trait 以便测试替身；bin：窗口、托盘、热键、生命周期、命令行参数、单实例、组装上述 crate。 | 全部 |

依赖方向只允许自上而下（表中“允许依赖”列），禁止循环。`deskrawl-core` 不得依赖任何异步运行时或平台 API。

`deskrawl-adapt-cli` 依赖 `deskrawl-store` 只为确定默认信任库位置 `<数据目录>\config\trust.toml`，并在写入时持有数据目录锁、经 `Store` 备份与原子替换；`deskrawl-adapt` 本身不依赖 store，信任库路径由调用方传入。

发布签名（`app-spec.md` 第 4 节）的实现放在 `deskrawl-updater` 的 `release` 模块：更新器（只允许依赖 store）与 `release-sign`/`release-verify` 命令共用这一份实现，因此 `deskrawl-adapt-cli` 依赖 `deskrawl-updater`。私钥文件的读取与公钥的格式检查仍在 `deskrawl-adapt`，命令行把解析出的密钥交给 `release` 模块。

### `deskrawl-executor` 的外部依赖与 panic 策略

| 依赖 | 用途 | 许可证 |
| --- | --- | --- |
| `windows-sys` 0.61（与工作区同版本） | 组件：`DisableThreadLibraryCalls`、`CallNextHookEx`、`RegisterWindowMessageW`、`OpenFileMappingW`/`MapViewOfFile`、`VirtualQuery`、`EnumWindows`/`GetWindowThreadProcessId`、`GetModuleHandleW`/`GetProcAddress`（解析 `GameAssembly.dll` 的 IL2CPP 导出）、`K32GetModuleInformation`、`GetTickCount64`；示例另用 `SetWindowsHookExW`、`CreateFileMappingW`（只授予当前用户 SID 的 DACL）、Toolhelp 只读快照 | MIT OR Apache-2.0 |

- 不依赖其他内部 crate，也不新增外部 crate；错误类型手写 `Display`，不引入 `thiserror`。
- 组件不创建线程，`DllMain` 只对 `DLL_PROCESS_ATTACH` 调用 `DisableThreadLibraryCalls`，不写游戏内存，不修改游戏文件、注册表或 PlayerPrefs；IL2CPP 只经公开导出访问，唯一直接读取的运行时结构是 `MethodInfo` 的首字段（方法代码指针，没有对应导出）。
- 共享内存的状态字段用 32 位原子比较交换修改：组件“领取”与宿主“撤销”竞争时只有一方成功；组件在本地副本上运行 `deskrawl-exec-proto` 的状态转换，写回时最后以 Release 顺序发布状态。
- **panic 策略**：工作区 `[profile.release]` 的 `panic` 由 `"abort"` 改为 `"unwind"`（工作区没有 `[profile.dev]` 覆盖，开发构建本来就是 unwind）。组件运行在游戏进程内，panic 必须在 FFI 边界被 `catch_unwind` 捕获并转成 `Failed/Internal` 响应，而不能终止游戏；Cargo 不支持按 crate 设置 panic 策略，因此整个工作区改用 unwind。其他二进制的行为不变：工作区禁止 `panic!`、`unwrap()`、`expect()` 的 lint 继续生效，正常流程不会 panic。组件还在第一次处理消息时为自己的 std 安装静默的 panic 钩子，避免 panic 文本经标准错误进入游戏日志。

### `deskrawl-app` 的外部依赖

| 依赖 | 用途 | 许可证 |
| --- | --- | --- |
| `tao` 0.34 | 原生窗口与事件循环 | Apache-2.0 |
| `wry` 0.53（关闭默认特性，只启用 `os-webview`） | WebView2 视图、WebView2 运行时检测 | Apache-2.0 OR MIT |
| `clap` 4 | 命令行参数 | MIT OR Apache-2.0 |
| `windows-sys` 0.61 | 附着父进程控制台、命名事件（单实例）、`MessageBoxW`、`GetAsyncKeyState`（组合键捕获） | MIT OR Apache-2.0 |
| `tray-icon` 0.29（关闭默认特性，Windows 上不需要 Linux 的 `libappindicator`） | 托盘图标与菜单（经 `muda` 0.22，Apache-2.0 OR MIT） | MIT OR Apache-2.0 |
| `global-hotkey` 0.11 | 注册老板键（`RegisterHotKey`） | Apache-2.0 OR MIT |
| `tokio`、`axum`、`serde`、`serde_json`、`sha2`、`getrandom`、`anyhow`（仅 bin） | 与其他 crate 相同 | 见 `deny.toml` |

Win32 调用集中在 bin 的 `sys` 模块，是该 crate 唯一允许 `unsafe` 的位置。`tao`、`wry`、`tray-icon`、`global-hotkey` 在 Linux、macOS、Android 上才引入的依赖不进入 Windows 构建，`deny.toml` 的 `[graph] targets` 因此只检查 `x86_64-pc-windows-msvc`。`global-hotkey` 依赖 `windows-sys` 0.59，与工作区的 0.61 并存（`cargo deny` 的重复版本警告）。

### `deskrawl-updater` 的外部依赖

| 依赖 | 用途 | 许可证 |
| --- | --- | --- |
| `semver` 1 | 版本比较 | MIT OR Apache-2.0 |
| `reqwest` 0.13（rustls、ring） | GitHub API 与资产下载，自定义重定向策略 | MIT OR Apache-2.0 |
| `rustls`、`rustls-platform-verifier` | TLS 与系统证书验证 | Apache-2.0 OR ISC OR MIT / MIT OR Apache-2.0 |
| `zip` 9 | 解压发布包 | MIT |
| `ed25519-dalek`、`sha2`、`base64` | 发布签名与 SHA-256 | BSD-3-Clause / MIT OR Apache-2.0 |
| `rcgen` 0.14、`tokio-rustls` 0.26（仅测试） | 自签名证书与本机 HTTPS 测试服务器 | MIT OR Apache-2.0 |

### `deskrawl-steam` 与 Steam 会话的外部依赖（M9c）

| 依赖 | 用途 | 许可证 |
| --- | --- | --- |
| `reqwest` 0.13、`rustls`、`rustls-platform-verifier` | 与 `deskrawl-updater` 相同（同版本） | 见上表 |
| `zeroize` 1 | 解密后的会话明文用后清零（`deskrawl-store`、`deskrawl-steam`） | Apache-2.0 OR MIT |
| `windows-sys` 0.61 的 `Win32_Security_Cryptography` 特性 | `CryptProtectData`/`CryptUnprotectData`（`deskrawl-store` 的 `sys` 模块） | MIT OR Apache-2.0 |
| `rcgen`、`tokio-rustls`（仅测试） | 本机 HTTPS 模拟 Steam | MIT OR Apache-2.0 |

`zeroize` 是本里程碑唯一新增的直接依赖（此前已经作为 `ed25519-dalek` 的依赖在锁文件中）；读取登录窗口 Cookie 用的是现有 `wry` 版本的公开接口 `cookies_for_url`。

## 质量门槛

每个提交和 PR 必须通过：

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --workspace --locked
cargo deny check
node --test "crates/deskrawl-http/web-tests/*.test.mjs"
```

## 编码约定

- 错误使用 `thiserror` 定义的具体类型；只有二进制入口可使用 `anyhow`。
- 正常流程不得 `panic!`、`unwrap()`、`expect()`；测试代码除外。
- 注释只说明代码本身无法表达的约束与原因，用中文书写。
- 不留 `TODO`、`unimplemented!()`、`todo!()` 或占位实现。
- 用户可见文案使用简体中文。
- 不硬编码用户路径；路径来自参数、环境变量或 Windows 已知目录。
- 用户数据只做原子替换，替换前先备份；不批量删除用户文件。

## 发布

Release 构建与源码构建行为一致，没有隐藏开关、没有远程授权。发布包附带 `SHA256SUMS` 与其 Ed25519 签名（`SHA256SUMS.sig`）。
