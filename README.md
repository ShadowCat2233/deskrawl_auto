# Deskrawl Auto（非官方）

[中文](#中文) · [English](#english)

## 中文

### 这是什么

`deskrawl_auto` 是一个面向 Windows x64 的开源桌面助手，帮助 Deskrawl 玩家查看背包与仓库、按自己的规则筛选装备，并在用户明确指令下执行锁定、搬移等操作。

**本项目为非官方作品，与 Deskrawl 游戏开发者及任何既有助手项目均无关联。** 项目采用洁净室流程独立实现，详见 [`docs/clean-room.md`](docs/clean-room.md)。

### 状态

当前处于 **M8（开发中）**：在 M6（v0.1 预发布，只读）的基础上增加锁定与解锁（M7）和托管模式（M8）。每次写入都先预演、经你确认后才执行，执行前自动备份游戏存档并生成回执；默认只允许对本地（离线）角色写入。搬移暂不支持。

### 使用

1. 启动游戏并进入角色。
2. 运行 `deskrawl_auto.exe`，在窗口右上角点击“连接游戏”。
3. **背包**页显示背包与仓库的每个格子（名称、品质、等级、锁定、规则判定）；点击格子查看词条与逐条规则的判定解释，可按判定结果、品质或名称筛选。
4. **规则**页新建或编辑规则：按容器、品质、类型、部位、职业、等级筛选，设置词条条件与命中数量。保存时会校验规则能否达成；“预览”显示当前快照中会命中的格子。规则可导入、导出为 JSON。
5. 锁定与解锁：在背包页的格子详情中点击“锁定”或“解锁”，或在规则页点击“执行锁定计划”按规则批量锁定（每批最多 50 格，第一次只允许一格）。助手先预演并列出将写入的格子，确认后备份存档再写入；不能写入时页面顶部会说明原因。**回执**页列出每一批的逐项结果。对在线角色写入需在设置中另行允许：在线存档由服务器保存，本地备份无法回滚。
6. **托管**页：选择批量操作（全部存入、全部出售或按品质全部分解）后点击“开始托管”。回到城镇且背包有变化时，助手按规则锁定要保留的物品，然后提示你在游戏中按一次对应的批量按钮；按完后助手核验每件托管锁定的物品都还在，再等待下一次。助手不会模拟按键或点击，按钮始终由你亲自按下。页面上的“只读预览”随时显示当前会锁定哪些物品；在线角色未允许写入时只显示“若允许，将锁定 N 件”。可随时暂停、停止，或在按按钮之前停止并回滚本轮加的锁。
7. **日志**页查看保存、导入、设置等操作记录；**设置**页切换物品名称语言、开关自动刷新、打开数据目录或按区块重置。
8. 托盘与老板键：窗口模式下通知区域有助手图标，菜单可显示/隐藏窗口、连接、断开、刷新或退出。在设置页的“窗口与托盘”中可开启“关闭窗口时隐藏到托盘”，并录制一个老板键（至少含一个修饰键，如 `Ctrl+Alt+D`）来切换窗口显示。
9. 更新：在设置页填写发布仓库（GitHub 的 `owner/name`）后可检查更新；安装前会验证维护者签名与 SHA-256，安装后自动重新启动（详见 [`docs/release.md`](docs/release.md) 第 5 节）。仓库默认为空，此时不会联网检查。
10. **Steam**页（窗口模式）：点击“登录 Steam”会打开独立窗口中的 Steam 官方登录页，账号与密码只输入给 Steam，助手只保存加密后的会话（Windows DPAPI）。登录后可读取本游戏的 Steam 库存、查询行情、预览并上架出售（显示卖家实得与手续费，确认后才提交；本数据目录第一次只允许 1 件，上架可能需要在 Steam 手机令牌中确认），以及读取和撤销挂单。每次出售或撤单都生成回执。离线或关闭网络时不会向 Steam 发送任何请求（详见 [`docs/steam-spec.md`](docs/steam-spec.md)）。

常用命令行参数：`--no-window`（不开窗口，只启动本机服务并打印地址，供浏览器打开）、`--port <端口>`、`--data-dir <目录>`、`--game-dir <目录>`、`--offline`。

规则、设置、备份与日志都保存在本机数据目录（默认 `%LOCALAPPDATA%\deskrawl_auto`），助手不会上传任何数据。

### 路线图

| 里程碑 | 内容 |
| --- | --- |
| M1 | 仓库骨架与本机 HTTP 服务 |
| M2 | 数据目录、原子写、备份与迁移 |
| M3 | 游戏进程只读访问 |
| M4 | 适配包工具链 |
| M5 | 规则引擎与物品目录 |
| M6 | 桌面窗口与原创前端，发布 v0.1（只读） |
| M7 | 锁定与解锁（搬移推迟） |
| M8 | 托管模式：规则锁定 + 由你在游戏中按批量按钮（[`docs/managed-spec.md`](docs/managed-spec.md)，预研见 [`docs/managed-spike.md`](docs/managed-spike.md)） |
| M9 | 自动更新与发布流程；Steam 会话：登录、库存、行情、上架与撤单（[`docs/steam-spec.md`](docs/steam-spec.md)，预研见 [`docs/steam-spike.md`](docs/steam-spike.md)） |

完整说明见 [`docs/roadmap.md`](docs/roadmap.md)，架构见 [`docs/architecture.md`](docs/architecture.md)，本机 API 见 [`docs/api.md`](docs/api.md)，隐私说明见 [`docs/privacy.md`](docs/privacy.md)。

### 构建

需要 Rust 稳定版工具链（仓库内 `rust-toolchain.toml` 会自动选择）：

```
cargo build --release
```

发布包由 `scripts/package-release.ps1` 生成，下载后的签名与 SHA-256 校验方法见 [`docs/release.md`](docs/release.md)。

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
node --test "crates/deskrawl-http/web-tests/*.test.mjs"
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

Currently at **M8 (in development)**: on top of M6 (v0.1 pre-release, read-only), the assistant can lock and unlock items (M7) and run a managed mode (M8). Every write is previewed first and runs only after you confirm; the game save is backed up and a receipt is written for each batch. By default writes are only allowed for local (offline) characters. Moving items is not supported yet. The interface is in Simplified Chinese; item names can be shown in any language the game ships.

### Usage

1. Start the game and enter a character.
2. Run `deskrawl_auto.exe` and click the connect button in the top-right corner.
3. The inventory tab shows every slot of the bag and stash (name, rarity, level, lock, rule verdict). Click a slot for its affixes and a per-rule explanation; filter by verdict, rarity or name.
4. The rules tab creates and edits rules (container, rarity, type, slot, class and level filters, affix conditions, hit count). Saving checks that a rule can be satisfied; preview lists the slots it would match in the current snapshot. Rules import and export as JSON.
5. Lock and unlock from a slot's details, or run the rules' lock plan from the rules tab (up to 50 slots per batch; the very first apply is limited to one slot). The assistant shows a dry run, asks for confirmation, backs up the save and then writes; the receipts tab lists every batch item by item. Writing to an online character must be allowed separately in settings: online saves live on the server and a local backup cannot roll them back.
6. The managed tab: pick a bulk action (deposit all, sell all, or salvage all of one rarity) and start. Whenever you are back in town and the bag has changed, the assistant locks the items your rules keep and asks you to press the matching bulk button in the game once; afterwards it verifies that every item it locked is still there, then waits for the next round. It never simulates keys or clicks — you always press the button yourself. A read-only preview shows what would be locked; for an online character without write permission it only says how many items it would lock. You can pause, stop, or — before pressing the button — stop and roll back this round's locks.
7. The logs tab lists saved changes; the settings tab switches the item-name language, toggles auto refresh, opens the data folder and resets sections.
8. Tray and boss key: in window mode the assistant has a notification-area icon whose menu shows/hides the window, connects, disconnects, refreshes or quits. Under settings you can make closing the window hide it to the tray, and record a boss key (at least one modifier, e.g. `Ctrl+Alt+D`) that toggles the window.
9. Updates: after entering the release repository (GitHub `owner/name`) in settings you can check for updates; the maintainer signature and SHA-256 are verified before installing, and the assistant restarts afterwards (see section 5 of [`docs/release.md`](docs/release.md)). The repository is empty by default, so nothing is checked online.
10. The Steam tab (window mode): "log in" opens a separate window with the official Steam login page; you type your credentials into Steam only, and the assistant keeps just the encrypted session (Windows DPAPI). Once logged in you can read this game's Steam inventory, look up market prices, preview and list items for sale (seller proceeds and fees are shown and nothing is submitted until you confirm; the very first sale is limited to one item, and listings may need confirming in the Steam Mobile Authenticator), and read or cancel your listings. Every sale or cancellation writes a receipt. Offline, or with network access turned off, nothing is sent to Steam (see [`docs/steam-spec.md`](docs/steam-spec.md)).

Useful flags: `--no-window` (no window; start the local service and print its address for a browser), `--port <port>`, `--data-dir <dir>`, `--game-dir <dir>`, `--offline`.

Rules, settings, backups and logs stay in the local data folder (default `%LOCALAPPDATA%\deskrawl_auto`); nothing is uploaded.

### Roadmap

M1 repository skeleton and local HTTP service → M2 data directory and atomic storage → M3 read-only game access → M4 adaptation package tooling → M5 rule engine and catalog → M6 desktop window and original frontend, v0.1 (read-only) → M7 lock and unlock (moving deferred) → M8 managed mode: rule-based locking plus a bulk button you press in the game ([`docs/managed-spec.md`](docs/managed-spec.md); spike: [`docs/managed-spike.md`](docs/managed-spike.md)) → M9 updater and release process, plus a Steam session for login, inventory, prices, listing and cancelling ([`docs/steam-spec.md`](docs/steam-spec.md); spike: [`docs/steam-spike.md`](docs/steam-spike.md)).

See [`docs/roadmap.md`](docs/roadmap.md) for details (the specification documents are written in Chinese).

### Building

Requires the stable Rust toolchain (selected automatically via `rust-toolchain.toml`):

```
cargo build --release
```

Release bundles are built by `scripts/package-release.ps1`; see [`docs/release.md`](docs/release.md) (Chinese) for verifying the signature and SHA-256 of a download.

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
node --test "crates/deskrawl-http/web-tests/*.test.mjs"
```

### Contributing

Please read [`CONTRIBUTING.md`](CONTRIBUTING.md). Every commit needs a DCO sign-off (`git commit -s`) and must follow the clean-room rules. See [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) for community standards and [`SECURITY.md`](SECURITY.md) for private vulnerability reports.

### License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
