# Deskrawl Auto（非官方）

[中文](#中文) · [English](#english)

## 中文

### 这是什么

`deskrawl_auto` 是一个面向 Windows x64 的开源桌面助手，帮助 Deskrawl 玩家查看背包与仓库、按自己的规则筛选装备，并在用户明确指令下执行锁定、搬移等操作。

**本项目为非官方作品，与 Deskrawl 游戏开发者及任何既有助手项目均无关联。** 项目采用洁净室流程独立实现，详见 [`docs/clean-room.md`](docs/clean-room.md)。

### 状态

当前处于 **M1（pre-alpha）**：仓库骨架、社区文件、CI，以及本机 HTTP 服务 `deskrawl-http`（安全中间件、`ping`、`shutdown`、内嵌首页）。尚无可供玩家使用的功能，暂无截图。

### 路线图

| 里程碑 | 内容 |
| --- | --- |
| M1 | 仓库骨架与本机 HTTP 服务 |
| M2 | 数据目录、原子写、备份与迁移 |
| M3 | 游戏进程只读访问 |
| M4 | 适配包工具链 |
| M5 | 规则引擎与物品目录 |
| M6 | 桌面窗口与原创前端，发布 v0.1（只读） |
| M7 | 锁定、搬移等写操作 |
| M8 | 托管自动化 |
| M9 | Steam 行情、自动更新与发布流程 |

完整说明见 [`docs/roadmap.md`](docs/roadmap.md)，架构见 [`docs/architecture.md`](docs/architecture.md)，本机 API 见 [`docs/api.md`](docs/api.md)，隐私说明见 [`docs/privacy.md`](docs/privacy.md)。

### 构建

需要 Rust 稳定版工具链（仓库内 `rust-toolchain.toml` 会自动选择）：

```
cargo build --release
```

手动体验本机服务：

```
cargo run -p deskrawl-http --example serve -- --port 38417
```

### 质量门槛

每个提交与 PR 都必须通过：

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --workspace --locked
cargo deny check
```

### 参与贡献

请先阅读 [`CONTRIBUTING.md`](CONTRIBUTING.md)。所有提交需要 DCO 签名（`git commit -s`），并遵守洁净室规则。行为准则见 [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)，安全问题请按 [`SECURITY.md`](SECURITY.md) 私下报告。

### 许可证

本项目以 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可证发布，使用者可任选其一。

除非你另有明确声明，你有意提交以纳入本项目的任何贡献（按 Apache-2.0 许可证的定义）均按上述双许可证授权，不附加任何额外条款或条件。

## English

### What it is

`deskrawl_auto` is an open-source Windows x64 desktop companion for Deskrawl players. It helps you view your inventory and stash, filter equipment with your own rules, and — only on your explicit command — perform actions such as locking or moving items.

**This is an unofficial project. It is not affiliated with the developers of Deskrawl or with any existing assistant project.** It is implemented independently under a clean-room process; see [`docs/clean-room.md`](docs/clean-room.md).

### Status

Currently at **M1 (pre-alpha)**: repository skeleton, community files, CI, and the local HTTP service `deskrawl-http` (security middleware, `ping`, `shutdown`, embedded index page). There are no player-facing features yet, and therefore no screenshots.

### Roadmap

M1 repository skeleton and local HTTP service → M2 data directory and atomic storage → M3 read-only game access → M4 adaptation package tooling → M5 rule engine and catalog → M6 desktop window and original frontend, v0.1 (read-only) → M7 write actions (lock, move) → M8 managed automation → M9 Steam market data, updater and release process.

See [`docs/roadmap.md`](docs/roadmap.md) for details (the specification documents are written in Chinese).

### Building

Requires the stable Rust toolchain (selected automatically via `rust-toolchain.toml`):

```
cargo build --release
```

To try the local service:

```
cargo run -p deskrawl-http --example serve -- --port 38417
```

### Quality gates

Every commit and pull request must pass:

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --workspace --locked
cargo deny check
```

### Contributing

Please read [`CONTRIBUTING.md`](CONTRIBUTING.md). Every commit needs a DCO sign-off (`git commit -s`) and must follow the clean-room rules. See [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) for community standards and [`SECURITY.md`](SECURITY.md) for private vulnerability reports.

### License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
