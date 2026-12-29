# Deskrawl Auto（非官方）

[中文](#中文) · [English](#english)

## 中文

### 玩家快速开始

完整解压玩家包，双击唯一的程序 `deskrawl_auto.exe`。在游戏中进入角色，再到首页点「连接游戏」。只查看背包无需修改任何设置。

想挂机时先回城，打开「自动挂机 → 快速挂机」，选择地图、满包处理方式和要保留的物品。默认运行 30 分钟，满包暂停。确认后会保存勾选的保护规则并替换已有托管方案。只想自己打怪，可以在地图列表选「只提醒我存仓，不自动进图」。

快速挂机只列出当前难度下可进入的普通地图。高级策略在「自动挂机 → 高级托管」中。操作记录、故障日志与版本适配已移到「设置」。详见[玩家快速上手](docs/玩家快速上手.txt)。

### 这是什么

`deskrawl_auto` 是一个面向 Windows x64 的开源桌面助手，帮助 Deskrawl 玩家查看背包与仓库、按自己的规则筛选装备，并在用户明确指令下执行锁定、搬移等操作。

**本项目为非官方作品，与 Deskrawl 游戏开发者及任何既有助手项目均无关联。** 项目采用洁净室流程独立实现，详见 [`docs/clean-room.md`](docs/clean-room.md)。

### 状态

当前版本 **v0.2.1**（开发主线已完成 M0–M13 全部里程碑，M14 代码与离线门禁完成，并在持续推进对标 v2.0.2 原工具的对齐补齐）。已完成：只读查看（M1–M6）、锁定与解锁（M7）、托管模式与进程内批量执行器（M8）、自动更新与 Steam 会话（M9）、运行时物品图标与硬保护、钱包费率核验与游戏启停（M10），以及角色已穿戴与换装战力估算、仆从规则、仓库分区与批量搬运（M11）。M12 只读分析（在线掉落预览、累计掉落统计与刷图推荐）与 M13 深度托管自动化（原生动作、自动推图/轮刷/世界首领、按品质分流、断线重连）均已实现并通过本地角色实机验收；M14 合成与拍卖行联动代码与离线门禁已完成（实机验收见 `docs/pending-user.md` P-011）。对标原工具 v2.0.2 的对齐批次也已合入：词条组合规则体系（按装备分组的主/副/随机词条池与命名组合、导入导出、批量删除、同部位复制追加/替换、只读预演）、一键全部解锁、物品导出与筛选排序、新增装备自动锁定监控、物品流转台账、后台自动整理、观星高价值奖励判定、宝箱满回城、合成高级选项（3 同名与重 roll 配方、跳过符文、锁定消耗交接、规则参与、最高品质过滤）、适配自动检查与回退、Steam 改价重挂与手动上架自动取回仓库物品；M16 宝石 10 合 1 原生制作与战斗技能预设切换（含组件 `bgx` 前等级/已学双门禁、逐件备份与 pending 核验不重发）代码与离线门禁已完成，实机验收待 P-012；另已开放本地离线角色的神秘商人自动购买（原生单件 `iae(item,1)` 购买、货币上下文自动同步与防错扣金币门禁、逐件备份核验，默认关闭，在线角色不开放；已在本地离线角色完成灵魂碎片盲盒与金币商品两种模式实机验收 P-013，使用前需重新生成含最新 `m16` 段 11/5/18 项的 `actions.json`）。每次写入或搬运都先预演、经你确认后才执行，执行前自动备份游戏存档并生成回执；默认只允许对本地（离线）角色写入，自动执行默认关闭，远程更新源默认留空、Steam 需手动登录。

### 使用

1. 启动游戏并进入角色。
2. 运行 `deskrawl_auto.exe`，在「开始」页点「连接游戏」。连接后点「查看背包」，无需先配置规则。
3. **背包**页显示背包与仓库的每个格子（图标、名称、品质、等级、锁定、规则判定）；点击格子查看词条与逐条规则的判定解释，可按判定结果、品质、品类或名称筛选。
4. **规则**页新建或编辑规则：按容器、品质、类型、部位、职业、等级筛选，设置词条条件与命中数量。保存时会校验规则能否达成；“预览”显示当前快照中会命中的格子。规则可导入、导出为 JSON。
5. 锁定与解锁：在背包页的格子详情中点击“锁定”或“解锁”，或在规则页点击“执行锁定计划”按规则批量锁定（每批最多 50 格，第一次只允许一格）。助手先预演并列出将写入的格子，确认后备份存档再写入；不能写入时页面顶部会说明原因。**回执**页列出每一批的逐项结果。对在线角色写入需在设置中另行允许：在线存档由服务器保存，本地备份无法回滚。
6. **托管**页：选择批量操作（全部存入、全部出售或按品质全部分解）后点击“开始托管”。回到城镇且背包有变化时，助手先按规则与不可关闭的高阶物品硬保护（神圣/黑雾装备、宏伟/套装符文、金条、传说缰绳等）锁定要保留的物品；开启“自动执行”后，由内置执行器在游戏主线程调用对应的批量方法（首次成功前只允许全部存入，每次执行前后读回核验并生成回执），未开启时提示你在游戏中亲自按一次对应按钮。页面显示硬保护生效数量；运行中修改规则或托管设置会在当前动作核验完成后生效，不打断在途动作。可随时暂停、停止，或在提交点之前停止并回滚本轮加的锁。
7. 游戏启停：窗口顶部可请求启动游戏（经 Steam 协议）或向运行中的游戏发送正常关闭消息（保存中会拒绝关闭）。设置页可清理界面缓存（只清内置 WebView2 的磁盘缓存，不动凭证、规则、设置与日志）。
8. **日志**页查看保存、导入、设置等操作记录；**设置**页切换物品名称语言、开关自动刷新、打开数据目录或按区块重置。
9. 托盘与老板键：窗口模式下通知区域有助手图标，菜单顶部显示连接场景与托管进度的只读摘要（每 2 秒刷新），并可显示/隐藏窗口、连接、断开、刷新或退出。在设置页的“窗口与托盘”中可开启“关闭窗口时隐藏到托盘”，并录制一个老板键（至少含一个修饰键，如 `Ctrl+Alt+D`）来切换窗口显示。
10. 更新：在设置页填写发布仓库（GitHub 的 `owner/name`）后可检查更新；安装前会验证维护者签名与 SHA-256，安装后自动重新启动（详见 [`docs/release.md`](docs/release.md) 第 5 节）。仓库默认为空，此时不会联网检查。
11. **Steam**页（窗口模式）：点击“登录 Steam”会打开独立窗口中的 Steam 官方登录页，账号与密码只输入给 Steam，助手只保存加密后的会话（Windows DPAPI）。登录后核验账号真实钱包币种与动态费率（未核验或费率非法时禁止出售），可读取本游戏的 Steam 库存、查询行情、预览并上架出售（显示卖家实得与手续费，确认后才提交；本数据目录第一次只允许 1 件，上架可能需要在 Steam 手机令牌中确认），以及读取和撤销挂单。每次出售或撤单都生成回执。离线或关闭网络时不会向 Steam 发送任何请求（详见 [`docs/steam-spec.md`](docs/steam-spec.md)）。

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
| M10 | 运行时物品图标与品类、品质配色；高阶物品硬保护与运行中热更新；Steam 钱包与费率核验、游戏启停、托盘摘要与清理缓存（[`docs/m10-spec.md`](docs/m10-spec.md)，预研见 [`docs/m10a-spike.md`](docs/m10a-spike.md)） |
| M11 | 已实现：角色已穿戴与换装估算、仆从规则与按装备复制规则（M11a）；双向搬运、仓库分区与批量执行回执（M11b）（[`docs/m11a-spec.md`](docs/m11a-spec.md)、[`docs/m11b-spec.md`](docs/m11b-spec.md)） |
| M12 | 已完成：在线掉落预览、累计掉落统计与刷图经验/效率推荐（[`docs/m12a-spec.md`](docs/m12a-spec.md)、[`docs/m12b-spec.md`](docs/m12b-spec.md)）；在线非空 `RunPlan` 首采补验待在线角色 |
| M13 | 已完成：深度托管自动化与原生动作扩展、自动换装与分桶处置、断线重连（[`docs/m13-spec.md`](docs/m13-spec.md)），本地角色实机验收与补验通过 |
| M14 | 代码与离线测试已完成：合成、成长预设、商人只读规划与拍卖行上传/Steam 联动（实机验收待维护者 P-011，[`docs/m14a-spec.md`](docs/m14a-spec.md)、[`docs/m14b-spec.md`](docs/m14b-spec.md)） |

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

Currently at **v0.2.1** (milestones M0–M13 complete; M14 code-complete with offline gates; ongoing v2.0.2 parity batches on `main`): read-only views (M1–M6), lock and unlock (M7), managed mode with the in-process bulk executor (M8), updater and the Steam session (M9), runtime item icons/categories/hard protection/hot-reload/Steam wallet & fee verification/game launch & close/tray summary/cache clearing (M10), character equipment panel, power estimates, companion rules, storage zones and two-way batch transfers (M11). M12 read-only analysis and M13 deep managed automation are implemented and accepted on a local character; M14 synthesis/auction integration awaits maintainer live acceptance (P-011). v2.0.2 parity batches also landed: affix-combination rule sets per equipment group (main/sub/random pools with named combos, import/export, batch delete, same-slot copy append/replace, read-only preview), unlock-all, item export & richer filters/sorting, new-item auto-lock watcher, item ledger, background auto-organize, observe-stars reward gate, chest-full town return, advanced cube options, adapt auto-check & rollback, Steam relist-with-new-price, and manual auction auto-withdraw from storage. M16 gem 10-in-1 crafting and combat skill presets (native crafting service, level/learned gates before `bgx`, per-step save backups and pending verification without re-sending) are code-complete with offline gates, awaiting maintainer live acceptance (P-012), and local offline-character merchant auto-buy (native `iae(item,1)` single purchase, currency-context auto-sync and guard against wrong gold deduction, per-item backup/verification, off by default) is also implemented and verified live on a local character for both SoulShard blind-box and gold item modes (P-013; regenerate `actions.json` with the latest 11/5/18 `m16` section first). Every write or transfer is previewed first and runs only after you confirm; the game save is backed up and a receipt is written for each batch. By default writes are only allowed for local (offline) characters, automatic execution is off by default, update sources are empty by default, and Steam requires manual login. The interface is in Simplified Chinese; item names can be shown in any language the game ships.

### Usage

1. Start the game and enter a character.
2. Run `deskrawl_auto.exe` and click the connect button in the top-right corner.
3. The inventory tab shows every slot of the bag and stash (icon, name, rarity, level, lock, rule verdict). Click a slot for its affixes and a per-rule explanation; filter by verdict, rarity, category or name.
4. The rules tab creates and edits rules (container, rarity, type, slot, class and level filters, affix conditions, hit count). Saving checks that a rule can be satisfied; preview lists the slots it would match in the current snapshot. Rules import and export as JSON.
5. Lock and unlock from a slot's details, or run the rules' lock plan from the rules tab (up to 50 slots per batch; the very first apply is limited to one slot). The assistant shows a dry run, asks for confirmation, backs up the save and then writes; the receipts tab lists every batch item by item. Writing to an online character must be allowed separately in settings: online saves live on the server and a local backup cannot roll them back.
6. The managed tab: pick a bulk action (deposit all, sell all, or salvage all of one rarity) and start. Whenever you are back in town and the bag has changed, the assistant first locks the items your rules keep together with the non-disableable hard protection for high-tier items (divine/black-mist equipment, grand/set runes, gold bars, legendary reins and similar). With "auto execute" enabled the built-in executor calls the matching bulk method on the game's main thread (only deposit-all is allowed until the first success, and every run is read back and written to a receipt); otherwise the assistant asks you to press the button in the game yourself. The page shows how many items the hard protection keeps; edits to rules or managed settings made while running take effect after the in-flight action is verified and never interrupt it. You can pause, stop, or — before the commit point — stop and roll back this round's locks.
7. Starting and closing the game: the top bar can ask Steam to launch the game or send a normal close message to a running game (closing is refused while the save is being written). Settings can clear the UI cache (only the built-in WebView2 disk cache; credentials, rules, settings and logs are never touched).
8. The logs tab lists saved changes; the settings tab switches the item-name language, toggles auto refresh, opens the data folder and resets sections.
9. Tray and boss key: in window mode the assistant has a notification-area icon whose menu starts with a read-only summary of the connection/scene and managed progress (refreshed every 2 seconds), and can show/hide the window, connect, disconnect, refresh or quit. Under settings you can make closing the window hide it to the tray, and record a boss key (at least one modifier, e.g. `Ctrl+Alt+D`) that toggles the window.
10. Updates: after entering the release repository (GitHub `owner/name`) in settings you can check for updates; the maintainer signature and SHA-256 are verified before installing, and the assistant restarts afterwards (see section 5 of [`docs/release.md`](docs/release.md)). The repository is empty by default, so nothing is checked online.
11. The Steam tab (window mode): "log in" opens a separate window with the official Steam login page; you type your credentials into Steam only, and the assistant keeps just the encrypted session (Windows DPAPI). After login it verifies the account's real wallet currency and dynamic fees (selling is refused until verified and when a fee is invalid). Once verified you can read this game's Steam inventory, look up market prices, preview and list items for sale (seller proceeds and fees are shown and nothing is submitted until you confirm; the very first sale is limited to one item, and listings may need confirming in the Steam Mobile Authenticator), and read or cancel your listings. Every sale or cancellation writes a receipt. Offline, or with network access turned off, nothing is sent to Steam (see [`docs/steam-spec.md`](docs/steam-spec.md)).

Useful flags: `--no-window` (no window; start the local service and print its address for a browser), `--port <port>`, `--data-dir <dir>`, `--game-dir <dir>`, `--offline`.

Rules, settings, backups and logs stay in the local data folder (default `%LOCALAPPDATA%\deskrawl_auto`); nothing is uploaded.

### Roadmap

M1 repository skeleton and local HTTP service → M2 data directory and atomic storage → M3 read-only game access → M4 adaptation package tooling → M5 rule engine and catalog → M6 desktop window and original frontend, v0.1 (read-only) → M7 lock and unlock → M8 managed mode and the in-process bulk executor ([`docs/managed-spec.md`](docs/managed-spec.md), [`docs/executor-spec.md`](docs/executor-spec.md)) → M9 updater, release process and Steam session ([`docs/steam-spec.md`](docs/steam-spec.md)) → M10 icons, categories, rarity colours, hard protection, hot-reload, real wallet/fee verification, game launch/close, tray summary and cache clearing ([`docs/m10-spec.md`](docs/m10-spec.md)) → M11 character panel, companion rules, two-way moves and storage zones ([`docs/m11a-spec.md`](docs/m11a-spec.md), [`docs/m11b-spec.md`](docs/m11b-spec.md)) → M12 live loot preview, cumulative loot statistics and farming recommendations ([`docs/m12a-spec.md`](docs/m12a-spec.md), [`docs/m12b-spec.md`](docs/m12b-spec.md)) → M13 deep managed automation and native actions ([`docs/m13-spec.md`](docs/m13-spec.md)) → M14 synthesis, growth presets, merchant planning and auction-house/Steam integration ([`docs/m14a-spec.md`](docs/m14a-spec.md), [`docs/m14b-spec.md`](docs/m14b-spec.md)).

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
