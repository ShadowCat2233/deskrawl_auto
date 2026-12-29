# Deskrawl Auto

<p align="center">
  <strong>面向 Windows x64 的《桌面破坏神（Deskrawl）》开源桌面助手</strong><br>
  <em>An open-source Windows x64 desktop companion for Deskrawl: Idle ARPG</em>
</p>

<p align="center">
  <a href="https://github.com/ShadowCat2233/deskrawl_auto/releases"><img src="https://img.shields.io/github/v/tag/ShadowCat2233/deskrawl_auto?label=version&color=2563eb" alt="Version"></a>
  <a href="https://github.com/ShadowCat2233/deskrawl_auto/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/ShadowCat2233/deskrawl_auto/ci.yml?branch=main&label=CI" alt="CI"></a>
  <img src="https://img.shields.io/badge/platform-Windows%20x64-0ea5e9" alt="Platform">
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-16a34a" alt="License"></a>
</p>

<p align="center">
  <a href="#中文">中文</a> · <a href="#english">English</a>
</p>

---

## 中文

### 简介

**Deskrawl Auto** 是一个纯 Rust + 原生 WebView2 编写的轻量级桌面工具，用于帮助《桌面破坏神（Deskrawl）》玩家更高效地查看装备、管理仓库、按词条规则筛选锁定战利品，以及在明确授权下执行自动刷图与整理流程。

> **免责声明**：本项目为**非官方开源社区作品**，与 Deskrawl 游戏开发商无任何关联。默认以只读与本地安全模式运行；任何自动写入、挂机或市场操作均存在账号与存档风险，请在充分了解后再开启，在线存档无法通过本地备份回滚。

### 核心功能

| 模块 | 主要能力 |
| --- | --- |
| **背包、仓库与角色** | 实时查看背包与仓库全部格子（图标、品质配色、远古/黑雾标记、词条明细）、已穿戴装备与换装参考战力估算、物品流转台账与 JSON/CSV 导出 |
| **规则引擎与词条组合** | 按部位、品质、职业、等级、远古与多词条门槛编写保护规则（支持主/副/随机三池词条组合、导入导出与只读预演），新增命中装备支持自动锁定 |
| **自动挂机与深度托管** | 支持快速挂机与高级策略：普通图、英雄图（如塔赞荒漠·英雄）、神话裂隙、双图轮刷、自动推图、自动拾取/收马车/开箱、按品质分流处置、观星奖励判定、回城传送中断自动重试与断线重连 |
| **仓库分区与批量搬运** | 按品类自定义仓库页分区，支持背包/仓库双向批量搬运与后台自动整理，所有搬运先预演、确认后备份并生成回执 |
| **刷图统计与效率推荐** | 实时掉落预览、累计掉落统计、单局实测耗时校准与按经验/金币维度的刷图推荐 |
| **合成、技能与市场工具** | 魔方合成规划、宝石 10 合 1 制作、战斗技能预设切换、本地离线角色神秘商人购买规划，以及可选的 Steam 官方窗口登录、库存行情查询与上架/改价重挂 |
| **桌面体验** | 托盘实时摘要、自定义老板键、一键启停游戏、多语言物品名称切换与本机零遥测 |

### 安全与隐私设计

- **默认保守**：自动执行、在线角色写入、自动更新检查、合成与市场开关默认全部关闭。
- **高阶硬保护**：神圣/黑雾装备、宏伟/套装符文、金条、传说缰绳等高价值物品内置不可关闭的硬保护，防止误卖误拆。
- **先预演、先备份、可追溯**：批量写入与搬运前均会预演并自动备份本地存档目录，每次操作生成结构化回执；所有规则、日志与配置仅保存在 `%LOCALAPPDATA%\deskrawl_auto`，不上传任何用户数据。
- **独立安全通道**：本机界面仅绑定 `127.0.0.1` 并采用每会话随机令牌校验；Steam 登录只在独立官方网页窗口完成，本地仅以 Windows DPAPI 加密保存会话。

### 玩家快速上手

1. 从 [Releases](https://github.com/ShadowCat2233/deskrawl_auto/releases) 下载最新的 `deskrawl_auto-<版本>-windows-x64.zip`（建议按 [`docs/release.md`](docs/release.md) 校验 `SHA256SUMS` 与维护者签名）。
2. 完整解压到任意目录，保持目录内文件完整，双击运行 `deskrawl_auto.exe`。
3. 启动《桌面破坏神》并进入角色，在助手首页点击 **「连接游戏」** 即可只读查看背包与角色信息。
4. 如需自动挂机：先回城，打开 **「自动挂机」** 选择目标地图（支持普通图、可用英雄图与神话裂隙）、检查保留规则与处理方式，确认后点击 **「开始自动刷图」**。

更多操作细节见 [`docs/玩家快速上手.txt`](docs/玩家快速上手.txt)。

常用命令行参数：

```powershell
deskrawl_auto.exe --port 38417 --no-window --offline
# 可选参数：--no-window（无窗口仅启本机服务） --port <端口> --data-dir <目录> --game-dir <目录> --offline
```

### 从源码构建

环境要求：Windows x64、Rust 稳定版工具链（仓库内 `rust-toolchain.toml` 会自动选择）、MSVC 构建工具；如需运行前端测试与打包，需 Node.js 24 与 `cargo-deny`。

```powershell
# 构建发布版
cargo build --release --workspace --locked

# 运行完整质量门槛（每次 PR / 发布前必跑）
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
node --test "crates/deskrawl-http/web-tests/*.test.mjs"

# 生成带 THIRD_PARTY_LICENSES.md 与 SHA256SUMS 的发布压缩包
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-release.ps1
```

### 文档与贡献

- 架构与规范：[`docs/architecture.md`](docs/architecture.md) · [`docs/api.md`](docs/api.md) · [`docs/privacy.md`](docs/privacy.md) · [`docs/clean-room.md`](docs/clean-room.md) · [`docs/release.md`](docs/release.md) · [`CHANGELOG.md`](CHANGELOG.md)
- 参与贡献：请先阅读 [`CONTRIBUTING.md`](CONTRIBUTING.md)，所有提交须带 DCO 签名（`git commit -s`）并遵守洁净室开发规范。
- 社区规范与安全反馈：[`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) · [`SECURITY.md`](SECURITY.md)

### 开源许可证

本项目采用 **MIT** 或 **Apache-2.0** 双许可证授权，你可以任选其一使用或分发：

- [Apache License, Version 2.0](LICENSE-APACHE)
- [MIT License](LICENSE-MIT)

---

## English

### Overview

**Deskrawl Auto** is a lightweight, open-source Windows x64 desktop companion for *Deskrawl: Idle ARPG*, built in Rust with an embedded WebView2 UI. It helps players inspect inventory, stash, and equipped gear, lock valuable drops using customizable affix rules, and optionally run structured farming and town-organization workflows.

> **Disclaimer**: This is an **unofficial community project** and is not affiliated with the developers of Deskrawl. Automation and write features carry account/save risks; online characters cannot be rolled back with local backups.

### Highlights

- **Inventory, Stash & Character Views**: Full grid inspection with runtime icons, rarity colors, ancient/black-mist badges, affix details, power comparisons, item ledger, and JSON/CSV export.
- **Rules & Affix Combos**: Filter by slot, rarity, class, level, ancient status, and multi-stat thresholds (including 3-pool affix combos, JSON import/export, dry-run preview, and new-item auto-lock).
- **Managed Farming & Town Prep**: Supports normal stages, eligible zero-material Heroic maps (e.g. *Tazan Wastes Heroic*), Mythic Rifts, dual-map rotation, auto-pickup/carriage/chests, per-rarity sell/salvage/deposit buckets, automatic interrupted-portal retries, and reconnect handling.
- **Storage Zones & Batch Transfers**: Assign item categories to stash tabs, preview and run two-way batch transfers with save backups and receipts, plus optional background auto-organize.
- **Farming Analytics**: Live loot preview, cumulative drop tracking, measured run-time calibration, and XP/gold map recommendations.
- **Crafting, Skill Presets & Optional Steam Market**: Cube planning, gem 10-in-1 crafting, combat skill presets, offline merchant planning/buying, and optional official-window Steam login (DPAPI-encrypted session) for inventory quotes and listing management.

### Safety & Privacy

- **Safe by default**: Auto-execution, online writes, update checks, crafting, and market toggles are all off by default.
- **Non-disableable hard protection**: High-tier items (Divine/Black Mist gear, Grand/Set runes, Gold Bars, Legendary Reins) are always protected from accidental sale or salvage.
- **Local-only**: Configs, backups, receipts, and logs live strictly under `%LOCALAPPDATA%\deskrawl_auto`; nothing is uploaded. The local HTTP API binds exclusively to `127.0.0.1` with a per-session random token.

### Quick Start

1. Download `deskrawl_auto-<version>-windows-x64.zip` from [Releases](https://github.com/ShadowCat2233/deskrawl_auto/releases) and verify `SHA256SUMS` (see [`docs/release.md`](docs/release.md)).
2. Extract the archive completely and run `deskrawl_auto.exe`.
3. Launch *Deskrawl*, enter your character, and click **Connect** in the assistant to browse your inventory in read-only mode.
4. To automate farming, return to town, pick a map and protection rules in **Managed**, review the summary, and start.

### Build & Quality Gates

Requires Windows x64, the stable Rust toolchain (`rust-toolchain.toml`), MSVC build tools, Node.js 24, and `cargo-deny`:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --workspace --locked
cargo deny check
node --test "crates/deskrawl-http/web-tests/*.test.mjs"
```

Release packages are assembled via `scripts/package-release.ps1`.

### Contributing & License

Please see [`CONTRIBUTING.md`](CONTRIBUTING.md) (all commits require DCO sign-off via `git commit -s` and clean-room compliance), [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md), and [`SECURITY.md`](SECURITY.md).

Dual-licensed under either of:

- [Apache License, Version 2.0](LICENSE-APACHE)
- [MIT License](LICENSE-MIT)

at your option.
