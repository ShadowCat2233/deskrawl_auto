# 架构

Windows x64 桌面程序。原生窗口内嵌 WebView2，界面通过本机 HTTP API 与后端通信。后端负责读取（以及按用户指令修改）游戏进程中的物品状态，并按用户规则筛选装备。

## Workspace

Rust 2024 edition，单一 cargo workspace，`resolver = "3"`。所有 crate 版本号统一由 `[workspace.package]` 管理，`publish = false`。

| crate | 类型 | 职责 | 允许依赖的内部 crate |
| --- | --- | --- | --- |
| `deskrawl-core` | lib | 规则模型、判定、物品/词条模型、预览计算。无 I/O，无 Windows API。 | — |
| `deskrawl-store` | lib | 数据目录解析、原子写、备份、JSONL 日志、配置迁移。 | core |
| `deskrawl-game` | lib | 进程/模块枚举、内存读写、PE 与 IL2CPP metadata 解析、物品对象读取、写操作。 | core |
| `deskrawl-adapt` | lib | 适配包规范（见 `gap-spec.md`）、验签、信任库、来源加载、本机布局生成。 | core, game |
| `deskrawl-adapt-cli` | bin `deskrawl-adapt` | 适配包命令行工具。 | adapt, store |
| `deskrawl-http` | lib | 本机 HTTP 服务、安全中间件、路由、内嵌静态资源（见 `api.md`）。 | core, store |
| `deskrawl-managed` | lib | 托管自动化状态机。 | core, game, store |
| `deskrawl-steam` | lib | Steam 公开行情、会话类操作。 | core, store |
| `deskrawl-updater` | lib | GitHub Releases 更新检查、发布包验签与替换。 | store |
| `deskrawl-app` | bin `deskrawl_auto` | 窗口、托盘、热键、生命周期、命令行参数、组装上述 crate。 | 全部 |

依赖方向只允许自上而下（表中“允许依赖”列），禁止循环。`deskrawl-core` 不得依赖任何异步运行时或平台 API。

`deskrawl-adapt-cli` 依赖 `deskrawl-store` 只为确定默认信任库位置 `<数据目录>\config\trust.toml`，并在写入时持有数据目录锁、经 `Store` 备份与原子替换；`deskrawl-adapt` 本身不依赖 store，信任库路径由调用方传入。

## 质量门槛

每个提交和 PR 必须通过：

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
cargo deny check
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
