# 功能对齐审查报告：Deskrawl-Assistant v2.0.2 → deskrawl_auto（Rust 重构版 v0.2.1）

- 审查日期：2026-12-30
- 审查对象：`deskrawl_auto`（HEAD `fd21b2b`，workspace version 0.2.1）
- 对照基准：`Deskrawl-Assistant` tag `v2.0.2`（commit `8a7bc46`，`VERSION='2.0.2'`）；已核对其与应用附件 `Deskrawl-Assistant-v2.0.2.exe` 内嵌 `deskrawl_assistant` 模块清单与字节码一致，未把参考仓库工作区未提交改动当作 v2.0.2 行为。
- 审查方式：只读源码逐项对照（原版 Python/JS 与 Rust/JS），不运行原 EXE、不启动游戏、不改动任何项目文件。

## 1. 审查结论摘要

**总体判断：Rust 重构版不是原版的等价全量移植，而是“安全与架构更强、部分功能语义收窄、若干关键闭环尚未打通”的重写。**

- **已扎实对齐的底座**：只读游戏快照与内存读取、物品/词条/枚举目录、背包仓库视图与手动锁定/解锁（含一键全部解锁、仓库解锁）、规则引擎三值判定、通用搬运与回执、托管深度动作（拾取/收车/开箱/回城/入图/切难度/技能类动作）、游戏内拍卖行上传与 Steam 登录/库存/报价/出售基础流程、适配包签名信任链、GitHub 更新验签、本地存档备份、硬保护与更严格的写入安全门禁。
- **最大的不对齐不是“少一个按钮”，而是三条原版自动闭环在 Rust 中断链**：
  1. **词条组合规则体系与主规则/锁写引擎完全割裂**：组合只能独立预演和手动“一键锁定”；`/rules/apply`、监控 `auto_lock_new`、导出、物品命中筛选都不使用组合；且组合求值不区分原生主/副词条池、`main` 被硬编码为全中。
  2. **原版托管回城自动执行合成、成长、商人、技能、拍卖，Rust 全部改成手动面板 API**：`deskrawl-managed` 与 `app/managed.rs` 不调用任何 M14/M16/合成/成长/商人逻辑，`m14_runtime_gates` 在托管运行时直接拒绝；Steam 自动上传/自动出售开关即使打开也不会后台执行，只能人工点“执行”。
  3. **部分 M14 页面与组合/角色页没有前端入口**：`view-m14.js`、`view-character.js`、`view-combos.js` 未被任何主入口 import；M14 的成长计划（天赋/生活技能）、拍卖自动上传、手动上架交易所卡片玩家点不到；托管左栏 04/05/06 只挂了 M16 三个卡片与“魔盒批量合成”按钮。
- **其他高优先级缺口/缺陷**：
  - M16 制作/技能/商人在执行器组件内 `check_write_gates` 强制**仅本地角色**，但宿主提示与 README 对外宣称支持在线角色（开启 `allow_online` 也会被组件拒绝）。
  - 自动推图不选“最高已解锁关卡”而是默认最低级；无败退回退一关逻辑（`current_map_id` 全文件无减一赋值）。
  - 观星在 v2.0.2 已被官方停用，Rust 属于重新启用；但实现改为“打完结算后看背包差值”，不是原设计的“开打前看服务器掉落计划直接跳过”，类别由 14 降为 9，原版 4 类固定必中奖励可被取消。
  - 回城整理默认相反（原版默认按品质入库、满仓 fallback 卖/分解、神圣固定入库；Rust 总开关默认关、五桶默认 Keep）；无仆从装备独立行、无仓库目标页配置、无每桶 fallback。
  - 自动换装只搜背包不搜仓库；过渡装规则方向相反；战力只做词条加权分，不含原版的基础面板/装备特效/镶嵌宝石/强化重算/双戒比较。**另发现前端 `EQUIP_PREF_SLOTS` 键名与游戏 `EquipSlotId` 不一致（Legs/Amulet/Bracers/Cloak vs Pants/Necklace/Gloves/Back，且缺 Shoulder），`equip_slot_id` 枚举表加载后会校验报错。**
  - Steam 自动出售：`highest_buy_order` 永久返回空；断点恢复用“当前时间+空基线”可能错卖用户原有同名库存；金条/开光石被强制 `uid/instance_id` 校验永久跳过；缺统一待交易聚合面板、myhistory 成交核验、assumed_sold、下架退回追踪与 15s/30s/60s 后台节奏；改价重挂完全在前端 JS 串行、关页即断。
  - 监控 `auto_lock_new` 失败时会把新增装备并入已知集合导致本会话永久漏锁，改规则不补锁；台账只在监控开时记录、槽位 diff 会把移动记成“移除+获得”、`target` 恒为 `null`，且没有原版游戏原生 `WaveManager`/马车处置台账。
  - 后台自动整理：无 8 件单轮预算 / `target_free` 迟滞，达到阈值会把所有装备一次性扫入仓库；失败不关停自动整理，可能每 2 秒重复报错；无独立马车按类型收取。
  - 桌面外壳：关闭窗口默认直接退出（原版始终隐藏托盘）；托盘无“待交易物品”子菜单与点击改价；老板键允许 Win/F12–F24/Alt+F4 且换键先卸旧、失败会丢旧键。
- **明确按既有决策或更严安全门禁刻意不对齐**：Steam 社区加速（D-007：hosts/自签证书/127.0.0.1:443 代理）、匿名社区统计（D-010：原版 v2.0.2 实为强制开启、每 30 秒上报，Rust 零遥测）、在线角色写操作默认禁止（`writes.allow_online=false`，加 `confirm_allow_online`）、搬运必须执行器拖拽并做 D-023 确认、首次 apply 单格约束、硬保护额外纳入金条/缰绳/读取异常。这些是安全优势，但会让“功能默认可用性”低于原版，使用说明必须写清。
- **原版已停用、Rust 属新增/超集**：刷图经验收益与刷图推荐（原版 `features.REPORTING_ENABLED=False`，接口 410、UI 隐藏）、观星（hidden+强制关闭）、多语言物品名称切换（原版无，Rust 后端与设置页真实存在）、CSV 导出（原版仅 JSON）、日志页游标分页/关键字筛选（原版也用分页但 Rust 为自有格式）、首次出售单件限制、绑带等安全加固。

### 1.1 关键质量门禁（本次实跑）

| 检查 | 结果 |
| --- | --- |
| `cargo test --workspace --locked --offline --no-fail-fast`（设置 `DESKRAWL_GAME_DIR` 指向已安装游戏） | 退出码 0；1378 个测试通过、0 失败、1 忽略（含 doctest） |
| `node --test "crates/deskrawl-http/web-tests/"*.test.mjs` | 145 个测试通过、0 失败 |
| `cargo fmt --all -- --check` | 退出码 0 |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | 退出码 0 |

> 说明：上述检查只能证明 Rust 工程“自洽且测试全绿”，不证明功能与原版对齐；多个高风险缺口正是测试固定了当前受限行为或前端未挂载导致 Node 测试未覆盖真实入口。

## 2. 判定口径

- **相同**：用户可观察能力、场景与核心语义一致。
- **等效**：机制/交互不同，但达成同一结果（会说明差异）。
- **部分对齐**：存在对应能力，但场景、范围、默认行为、参数、触发链路或前端入口有实质缺失。
- **缺失/断链**：无对应实现，或只有后端/未挂载页面，玩家实际不可达。
- **刻意不对齐/边界差异**：有安全/合规决策或更严门禁导致主动不同。
- **原版已停用 / Rust 新增**：原版 v2.0.2 已停用或没有，Rust 额外提供。
- **未核实**：本次只读审查未能取得直接源码证据的项（只在少数备注出现，不作为结论）。

## 3. 分领域详细对照

### 3.1 规则与词条组合

| 子功能 | 原版 v2.0.2 | Rust 重构版 | 判定 | 差异与证据 |
| --- | --- | --- | --- | --- |
| 规则基本组织 | 以装备为最小单位组织“词条组合”，主/副/随机池；一组合默认绑定一件装备；UI 强制 `len(equipment_keys)==1` | 两套独立文档：通用 `RuleSet`（按容器/类型/品质/职业/等级等过滤）+ `AffixComboDoc`（按 `equip_slot`/可选 `asset` 分组） | 部分对齐 | 组合可跨具体装备为部位通用（Rust 扩展），但两套语义互不等价：`crates/deskrawl-core/src/affix_combo.rs:37-53,81-99`；`crates/deskrawl-core/src/rules.rs:132-154` |
| 组合是否参与锁定/监控/导出/筛选 | 规则就是词条组合；锁定时逐件按 fresh 词条重判，`lock_rules`/`lock_selected`/`unlock_all` 统一使用；规则命中进入锁定、筛选与导出 | **只做展示/预演与手动一次性锁定**：`lock_plan`（`crates/deskrawl-app/src/app/writes.rs:714-768`）、`lock_plan_scoped`（`parity.rs:170-236`）、`auto_lock_new`（`parity.rs:398-420`）、`export_items`（`parity.rs:282-330`）都只编译 `inner.rules`；`update_affix_combos` 只保存 `inner.affix_combos`（`app/affix_combos.rs:63-84`）；前端仅 `view-rules-studio.js:306-310` 手动“一键按词条组合锁定背包”调用 `/affix-combos/preview`→`/inventory/lock` | **缺失/断链（P0）** | 组合不参与 `/rules/apply`、后台监控自动锁、物品导出/预览的规则归因；`view-combos.js` 本身未被 `app.js` 导入，实际入口是 `view-rules-studio.js` 的子视图 |
| 主词条池求值 | 按原生 `value.group=='primary'` 计数，校验 `group_confidence` 与 `groups_complete`，副词条不会当主词条 | `compile_combo` 给 `main`/`sub`/`pool` 各编译一个只有 `equip_slots`+`rarities` 过滤的普通 `Rule`（`affix_combo.rs:388-399`）；`evaluate_combo` 调 `evaluate` 匹配全部词条，不限制主/副原生组 | **部分对齐（语义不等价）** | 主词条条件可能被副词条满足；同一 stat 多条时任一满足即命中、不判 unknown（`eval.rs`；`affix_combo.rs:541-597`） |
| 主词条命中数量 | `primaryCount` 可小于勾选数（至少命中 n 类） | `main` `min_hits = main.len()` 硬编码全部命中（`affix_combo.rs:433`）；`sub_min_hits`/`pool_min_hits` 以 0 为关闭哨兵 | 部分对齐 | 无法表达“主词条勾选 6 类至少命中 2 类” |
| 随机词条池 | 仅仆从装备允许 `random` 组；random 与主/副组互斥；随机命中上限 3；`legacyGroups` 兼容旧仆从组合并可一键转换 | `pool` 任意部位可配；`pool_min_hits=0` 关闭；无 `legacyGroups`；旧仆从 groups 可能导致导入口校验 | 部分对齐/缺失兼容层 | `models.py:174-181`、`rules.py:158-167`、`web/app.js:106-113,595-597`；`affix_combo.rs:74-77,329-330,412-422` |
| 词条数值条件 | 支持 `exists,>=,<=,>,<,==`，数值比较强制 `unit`（flat/percent），`Decimal` 精确比较，同 stat 多读数判 `uncertain` | 仅 `gte/lte/between`，`f32` 舍入，`kind` 可省略，同 stat 多读数任一满足即命中 | 部分对齐 | `models.py:62-80`、`rules.py:86-115`；`rules.rs:166-228,391-405` |
| 职业候选池与基础属性排除 | 按生成职业 `HeroClass` 过滤主词条池，`headline_stats`（基础护甲/武器伤害/攻速）禁选；`class_pools` 下发前端 | 组合模型无 `class_pools`/`primary_exclusion_masks`/`headline_stats`；职业过滤只在通用规则的物品 `classes` | 缺失 | `affix_pools.py:1-30`、`web_service.py:577-582,615-627` vs `affix_combo.rs:38-43,55-78` |
| 组合管理入口 | 保存/删除（支持按装备作用域）/导入（v1/v2/v3 兼容、默认停用）/复制同部位（追加/替换、签名去重、`expected_target_ids` 乐观检查）；前端导入/管理/复制弹窗 | 保存/删除/复制/导入导出/预演等 7 个 `/affix-combos*` 路由（`routes.rs:75-81`），支持 append/replace/多分组；导入默认 enabled=true，不按内容去重，不兼容原版 v1/v2/v3 格式；`view-combos.js` 未挂载，组合 UI 在 `view-rules-studio.js` 子页 | 部分对齐 | `affix_combo_ops.rs:345-581`；`routes.rs:75-81,832-974` |
| 通用规则非词条扩展 | 原版规则只有词条条件；非词条筛选在背包 UI | `Rule.filter` 支持容器/类型/部位/品质/职业/等级/锁定/远古/归属，`/rules/save` 等 | 原版无 / Rust 新增 | 这是 Rust 扩展，不是原版对齐项 |
| 满词条“全中”标记 `primary_perfect` 与 `review` | 有独立 `primary_perfect_rules` 展示标记（不计入自动锁定）与锁定 `review` 状态，进入筛选/导出/详情 | Rust 组合预演有 `verdict` 与 `reasons`，但导出行没有 `primary_perfect` 字段，锁定侧无 `review` 概念（快照 `InstanceState` 用完整/不完整区分） | 部分对齐 | 原版 `rules.py:179-214`；Rust `parity.rs:306-324` |

### 3.2 背包、仓库、锁定与监控

| 子功能 | 原版 v2.0.2 | Rust | 判定 | 差异与证据 |
| --- | --- | --- | --- | --- |
| 背包/仓库实时只读视图与图标 | 槽位图标/品质色/远古/黑雾/词条明细/已穿戴 | 后端快照/预览/分类/图标接口齐全；前端 `bag` tab 有网格、详情栏、词条列表；图标运行时读取 | 等效 | 前端列表/详情更简；`view-bag-hub.js:586-659` |
| 筛选维度 | 容器多选、物品细分类型（含 `minion_equipment`、金条/开光石/鱼等）、可交易、锁状态、规则结果（matches/matches_only/perfect/miss）、职业、部位、多档品质（黑雾/远古/神圣、符文/宝石档）、孔数、最低强化、等级区间、名称、战力方向 | 仅 `outcome`/`rarity`（单值）/`category`/`text`/`locked`/`minLevel`/`maxLevel`/`minUpgrade` | **部分对齐（明显缩水）** | 缺近一半筛选维度；`view-bag-hub.js:39-53`、`logic.js:295-340` vs `web/inventory-tools.js:4-36` |
| 排序 | 位置、名称、等级、强化、孔数、数量、战力、百分比，无值置底 | 格号升降、等级升降、强化升降、数量、名称 | 部分对齐 | `logic.js:355-395` |
| 手动锁定/解锁 | 有 `lock_selected`，无网页 `unlock_selected`；单批最多 2048 件；不要求城镇；在线角色可写（同步忙时拒） | `/inventory/lock`、`/inventory/unlock`，单批上限 50；需要 `mode`、在线默认禁止、首次 apply 单格；无城镇限制（`writes.rs:108-118`） | 部分对齐/更严安全门禁 | `web_service.py:972,985-995`；`routes.rs:95-96,1178-1185`；`writes.rs:21`、`805-814` |
| 一键全部解锁 | 范围内全部锁定装备；**会自动关闭监控/自动整理**；无 50 件上限 | `/inventory/unlock-all` 异步执行；超过 50 截断 `truncated`；不改监控/整理设置 | 部分对齐 | `web_service.py:979-982,1076-1078`；`parity.rs:239-281`；`routes.rs:97,1205-1213` |
| 按规则锁定 | 逐件 fresh 词条重判；无 50 件上限；托管中禁止 | `/rules/apply`，`lock_plan_scoped`，上限 50；过滤已锁定槽；只使用 `inner.rules` | 部分对齐 | `writes.rs:714-768`、`parity.rs:170-236` |
| 范围选择（全部/背包/仓库） | `all`/`inventory`/`storage` 三值 | `Scope::{All,Inventory,Storage}` 一致 | 相同 | `parity.rs:21-52` |
| 写锁底层与回执 | 直接写内存锁字节并置存档脏标记；落盘靠游戏正常存档；无存档目录备份 | 执行器写入 + 读回 + 最长 90 秒持久化观察 + 操作前存档备份 + 结构化回执 | 等效/更严 | 机制不同，结果可核验；`app/writes.rs`、`docs/write-spec.md` |
| 持续监控开关/间隔 | 固定 2 秒；开启要求已连接、非忙、至少一条启用规则、已有完整快照；关网页/关窗继续 | `monitor.enabled` + `interval_secs`（2–60，默认 5）+ `auto_lock_new`（默认 false）；未校验“已有完整快照/规则”；独立 tokio 后台任务不依赖页面 | 部分对齐 | `settings.rs:443-450,508-515`；`app.rs:1063-1144`；`routes.rs:84,1063-1083` |
| 监控新增自动锁定 | `pending` 集合保留未命中装备，修改启用规则后可下轮补锁；已锁才移除 | `parity_after_refresh` 计算新 uid；**不生成写入计划或 `require_idle` 失败/`start_write` 失败时，`new_uids` 仍已在 `known_uids` 中且不回滚**（`parity.rs:520-575`），本会话不再处理；未命中规则当轮并入 known，改规则不补锁；无 uid 的装备跳过 | 部分对齐（有漏锁风险） | `loot_monitor.py:12-30`；`parity.rs:439-474,520-575` |
| 物品导出 JSON | 缓存快照原生容器树（槽位原始字段含 `item_uid/instance_id/transfer_key/upgrade/socket/mods...`）；写 `items_exported` 台账；前端下载 JSON | `/inventory/export` 扁平 17 字段（含 `verdict/rule_id/category`，缺 `instance_id/transfer_key/max_stack/sockets/socketed_gems/modifiers/matched_combinations/power` 等）；无导出台账；支持 `json` | 部分对齐 | `web_service.py:886-948`；`parity.rs:282-337` |
| 物品导出 CSV | v2.0.2 **无 CSV**（前端仅 JSON） | `format=csv` 17 列，支持 scope，无 UTF-8 BOM | Rust 新增 | `app.js:551-553`、`web_server.py:137-141`；`parity.rs:338-377` |
| 硬保护清单 | 4 类强制保护：神圣（`is_divine` 或装备 rarity/base_rarity=4）、黑雾（`is_black_mist is True`）、套装符文（`SetRune\d` 或符文 rarity 含 5）、宏伟符文（`LegendaryRune_` 前缀或符文 rarity 含 3/4）；字节码识别兜底；不因已锁定豁免属性保护；`town_rewards_clear` 入图前地面/马车/背包清场门禁 | 黑雾/神圣、符文 Legendary/Divine/RuneSet 硬保护；**额外**金条、传说/神圣缰绳、`issues` 非空、缺定义/实例、词条非有限、品质/类型未知；缺 `base_rarity` 神圣检查与符文资源名正则兜底 | 部分对齐 + 更严边界 | `item_protection.py:5-60`；`protection.rs:35-124,126-151` |

### 3.3 后台自动整理与物品台账

| 子功能 | 原版 v2.0.2 | Rust | 判定 | 差异与证据 |
| --- | --- | --- | --- | --- |
| 自动整理结构与开关 | 4 个独立子功能 `carriage`/`gems`/`runes`/`pressure` 各自 enabled（默认 false）；运行开关 `automation_running` 独立；开启要求已连接+完整快照+至少子项启用 | 单一 `storage.auto_organize`（默认 false）+ 固定同时处理宝石/符文/压力；托管活跃时跳过 | 部分对齐 | `automation.py:6-14`；`settings.rs:318-345`；`app/storage.rs:1594-1691` |
| 宝石/符文入库 | 不排除已锁定宝石/符文；支持指定多个仓库页（默认宝石 5、符文 4）；按 ItemData 合并堆叠；单轮预算 8 | 仅未锁定（`!locked`）的 Gem/Rune；无 `issues` 过滤；每类只有单一 0 基目标页（默认 0）；统一一次 `Deposit` 整批；无 8 件预算 | 部分对齐 | `web_service.py:1345-1391`；`storage.rs:1620-1691`；`transfer.rs:100-113` |
| 背包压力入库 | `threshold` 默认 4、`target_free` 默认 12、`equipment_filter`；`pressure_active` 跨轮迟滞；只移 `goal-free` 件；每移一件重算 | 只有 `equip_free_threshold`（默认 0 关闭，上限 80）与 `equip_scope`；**无 target_free、无迟滞、无件数上限**，达阈值一次扫入所有符合范围装备 | **部分对齐（有过量入库风险）** | `automation.py:10,56-59,73-89`；`settings.rs:318-369`；`app/storage.rs:1639-1668` |
| 马车按类型收取 | 5 类多选；无马车/正在收集下轮重试；防重复 uid 停机；冻结直写后最多 2 秒回读 | 自动整理无任何马车逻辑；只有托管 deep 状态机内 `carriage_collect` 布尔（按数量计，不按 5 类） | 部分对齐/自动整理缺失 | `carriage_transfer.py:14-85,157-212`；`app/storage.rs:1594-1691`；`deep/settings.rs:291,352` |
| 触发周期与失败策略 | 2 秒固定；异常会关闭 `automation_running` 并给出原因；场景性错误下轮重试；移动记入台账 | 默认 2 秒可配 2–60；失败只记 `auto_organize_failed` 日志、开关保持，可能每 2 秒无限重试 | 部分对齐 | `settings.rs:323-325`；`app.rs:2045-2087` |
| 物品流水台账 | SQLite `activity_journal`：6 分类、默认每 2 秒观察（即使监控/整理全关）、跨槽配对移动、`source/destination/count_before/count_after`、关键词/分页、`event_key` 幂等；另 `game_loot_ledger` 读游戏原生 WaveManager 累计品质计数与 100 条马车处置回执 | `item-ledger.jsonl` + 内存队列上限 2000；条目只有 `time/kind/item/count/source/target/result`；**监控/自动锁均关闭时没有调用路径**（`parity.rs` 由 `spawn_monitor` 触发）；按槽位 diff，移动会成为 remove+gain；`target` 恒 `null`；`total` 是内存长度；JSONL 只追加不轮转；无游戏原生 `loot_ledger` | **部分对齐（实质退化）** | `activity_journal.py:12-174,191-310`；`game_loot_ledger.py:1-105`；`parity.rs:17-165,386-392,581-678`；`app.rs:1095-1110` |

### 3.4 托管模式（深度自动化）

| 子功能 | 原版 v2.0.2 | Rust | 判定 | 差异与证据 |
| --- | --- | --- | --- | --- |
| 托管原生动作范围与在线角色 | 原生动作对在线与本地角色都开放（仅在线同步忙/待处理请求时退避）；断线重连仅在线 | 11 个原生动作完整；但 `online_gate_blocked` 在 `save.online && !writes.allow_online` 时直接暂停托管 | 刻意边界/部分对齐 | 原版 `game_actions.py:277-290`；Rust `deep/machine.rs:245-265,319-326` |
| 自动换装候选池 | 背包+仓库；仓库候选先取回背包再穿 | 只遍历 `Inventory`；`plan_equip_upgrades` 不接收仓库 | 部分对齐 | `managed_mode.py:1364-1384`；`deep/equip.rs:31-50` |
| 自动换装槽位三态/过渡装/资格 | 指定暗金/不限名称/不参与；指定暗金后默认允许普通/优秀/稀有过渡，穿上目标后只换同名；查等级、黑雾揭示、同种传说戒指、排除仆从槽；不排除已锁装备 | `unrestricted/legendary_only/skip`；`allow_transition` **默认 false**，开启后不限制过渡品质、也不看当前是否已穿目标暗金；不查等级/黑雾揭示/双戒限制；含 `Minion` 映射会处理仆从槽；跳过已锁装备 | **部分对齐（多处语义相反）** | `managed_mode.py:165-173,313-344`；`equipment_requirements.py:32-76`；`deep/settings.rs:161-192`；`deep/equip.rs:12-28,51-127` |
| 换装战力与门槛 | 固定单体 Boss 面板 `power.comparisons` 的 delta；含基础属性、装备特效、镶嵌宝石、强化重算、67 项面板公式；`minimum_delta>=1` | 只用词条加权分 `score_affixes`/`compare_affixes`；无基础面板/特效/宝石/强化重算；`min_power_gain` 允许 0；`require_counted_affixes` 仅检查词条可计分 | 部分对齐/缺失 | `character.py:20-200`、`equipment_effects.py:14-97`；`power.rs:106-162`；`deep/equip.rs:118-127` |
| 自动换装前端部位设置 | 12 角色部位 `Weapon…Back` 与后端 `name_key` 匹配 | `view-managed-hub.js:12-29` 使用 `Legs/Amulet/Bracers/Cloak`、缺 `Shoulder`；后端校验键必须在 `EquipSlotId` 常量表（`deep/settings.rs:604-612`），游戏真实常量为 `Pants/Necklace/Gloves/Back/Shoulder`（`character.rs:16-17`） | **缺陷/不可用** | 首次原生元数据载入后，前端保存 `slot_prefs` 将返回 400；`equip.rs:12-28` 使用正确名 |
| 单图/双图/推图/跨难度 | 单图可设难度与每图 `runs`；双图各带难度与 `runs` 1–10000，按通关计数轮换；推图启动选最高已解锁关卡、胜利下一关、**失败上一关**、按 prerequisite 链；换世界难度自然衔接 | `SingleMap` 沿用当前世界难度、无每图配額；`DualMap` 按 `map_cursor % 2` 单局交替、两图不能同 ID、无每图难度/局数；`PushMap` 默认 `primary_map_id` 为空取 `seq[0]`（最低敌人等级），按 `enemy_min_level` 排序而非 prerequisite 链，`choose_next_target` 无胜负入参、`current_map_id` 无减一赋值（失败不会退关） | **部分对齐（推图起点与败退偏离核心承诺）** | `managed_mode.py:176-200,989-991,2051-2080`；`deep/target.rs:46-130,189-194`；`deep/machine.rs:1004-1008,1196-1201` |
| 英雄图/神话裂隙 | 英雄图仅要求已解锁且 `can_enter`（含需材料）；神话层 1–100 需显式 Mythic 难度并切到入图世界难度，固定刷选定层 | 前端 `normalMaps` 仅列 `Normal/Heroic` 且排除 `requirements` 非空，即仅**零材料英雄图**；神话 `mythic_start_tier/max_tier` 1–100，支持自动跨层（增强），但 `MythicFirst` 只查 `mythic_min_diff_ok` 布尔不主动切世界难度，`SingleMap` 不查 | 部分对齐 | `quick.js:5`、`managed-start.js`；`managed_service.py:729-740`；`deep/target.rs:12-21,244-260`；`deep/machine.rs:1794-1841` |
| 世界首领 | 独立开关+难度；每日 100 次 09:00 UTC 重置、活动窗口、`unknown` 等待、`unavailable` 回退；用云端服务器时钟 | `FarmPriority::WorldBossFirst` + `world_boss_difficulty` 切难度；不重算每日次数/活动窗口，失败后 10 分钟冷却重试；空 ID 取首个 `WorldBoss` 图 | 部分对齐 | `world_boss.py:12-119`；`deep/target.rs:195-235`；`deep/settings.rs:50-60,250-251` |
| 观星 | **v2.0.2 已停用**：UI `hidden`、`normalizeStargazing` 强制 false、加载/保存强制 false；原设计是局内读取服务器 `loot_plan` 提前判定 keep/skip，14 类奖励（4 类固定必中），未命中优先局内切另一张图、回城重进等，跳过局不计轮次 | Rust 重新启用 `observe_stars`（默认 false）：打完整局后比较入图/结算背包高价值 uid 增量；9 类奖励、4 类固定不再强制；miss_action 仅 `reenter_same`/`switch_map` 且都需先回城；只排除神话，未排除推图/世界首领；`four_affix_legendary` 仅看词条数≥4 | 原版已停用 / Rust 新增且机制不同 | `index.html:213`、`managed-mode.js:55`、`managed_service.py:179-182,608-609`、`stargazing.py:12-28,161-211`；`deep/observe.rs:15-38,53-134`、`deep/settings.rs:283-289`、`deep/machine.rs:1847-1858` |
| 宝箱满 N 回城 | 固定常量 30 自动回城开箱，无独立开关；锁箱跳过；无每趟上限；满 30/包满遇全锁箱暂停 | `return_on_full_chests` 默认 0 关闭，且必须同时开 `auto_open_chests` 才在战斗内触发；`max_chests_per_trip` 默认 20；失败上限/锁箱暂停逻辑部分对齐 | 部分对齐 | `managed_mode.py:60,1688-1696,2218-2223`；`deep/settings.rs:292-301`；`deep/machine.rs:1668-1679` |
| 背包空格回城阈值 | 剩余空格 `< free_threshold`（默认 4）即回城，整理后仍不足则暂停 | `DeepSettings` 无 `free_threshold`；只有 `full_bag`（默认 `Ignore`） | 缺失 | `managed_mode.py:45,174,1129-1138`；`deep/settings.rs:24-32,274-275` |
| 回城整理分桶 | 5 档可配（远古传说独立、普通传说、稀有、优秀、普通）；默认全部 `store`、fallback `sell`；无启用规则也按品质处置；装备/仆从/符文/宝石/金条/缰绳各有指定仓库页（默认装备 1–3、符文 4、宝石/金条/缰绳 5）；符文宝石金条缰绳强制入库 | `DispositionSettings` 默认 `enabled=false`，五桶 `common/uncommon/rare/legendary/divine` 默认全 `Keep`（含 Divine 默认 Keep）；无 ancient 独立桶；无启用规则时直接拒绝规划；无任何 `*_pages` 字段；无每桶 fallback；靠“给非目标装备加锁再按批量按钮”实现 Sell/Salvage（keeper 上限 500） | **部分对齐（默认与能力均明显不同）** | `managed_mode.py:47-53,203-241,1708-1720,1772-1782`；`deep/settings.rs:113-158`；`deep/disposition.rs:43-89,130-189` |
| 仆从装备独立整理 | 独立 `minion_equipment` 行组（传说未命中/稀有默认 store，普通/优秀强制 store，无 fallback，独立页）；黑雾/神圣/已锁/命中规则保护 | `is_bucket_target` 只按 `ItemCategory::Equipment`+品质，不区分仆从；无独立策略/页 | 缺失 | `managed_mode.py:205-214,355-363`；`deep/disposition.rs:43-72`；`deep/settings.rs:113-158` |
| 死亡恢复 | 单纯死亡等游戏原生复活，不因死亡回城；死亡导致失败不退推图关卡 | 默认 `ReviveThenTown`（主动原地复活，`max_deaths_per_map=3` 后回城），另提供超时/卡波次回退 | 部分对齐/行为不同 | `managed_mode.py:2051-2056,2203-2209`；`deep/settings.rs:73-84,261-267`；`deep/machine.rs:775-785` |
| 断线重连 | `auto_reconnect` 默认 false；**仅在线角色**（`character_id` 以 `1:` 开头）；必须先观察“连接已断开。”弹窗；按确认弹窗→在线标签→选角色（校验槽位）→play 多步，30s/5s 节流，600s 总超时 | `auto_reconnect` 默认 false；`Local/Online` 均可重连；`slot_index` 0–15；只要进入 MainMenu 就触发（手动退菜单也会被强制登录）；单次 `ReconnectSlot` + 退避，默认最多 5 次、基准 5s；重连成功后重新选目标（不保留原局） | 部分对齐/范围更宽但触发更激进 | `reconnect.py:6-83`、`reconnect_runtime.py:100-130`；`deep/settings.rs:308-317`、`deep/machine.rs:825-888,2790-2935` |
| 回城传送中断重试 | 最多 3 次打断后暂停；重读状态重新规划；总窗口 120s；观星回城第三次中断放弃跳过保本局 | `RETURN_TOWN_MAX_RETRIES=3`；有 `retry_return_town`/`can_retry`；超时默认 30s，重试后回稳定等待或暂停；观星无专属“放弃跳过保本局”分支 | 部分对齐 | `managed_service.py:1312-1375`；`deep/machine.rs:37,621-664`；`deep/settings.rs:268-271` |
| 入图前 `town_rewards_clear` | 地面/马车完整且清空、背包无强制收纳残留，才允许进图/切难度 | `step_town_prep` 顺序拾取→马车→开箱→换装→分桶，卡住/达上限直接推进下一步，不阻塞入图；仅另查背包满 | 缺失 | `item_protection.py:52-60`；`deep/machine.rs:2145-2205` |
| 切场卡死受限恢复 | `town_cleanup_recovery` 提供“城镇稳定 10 秒+scene_changing 置位”的白名单受限整理，禁止取仓/换装/合成/上架 | 无对应 `StableTown`/白名单授权层 | 缺失 | `town_cleanup_recovery.py:5-57`；`deep/types.rs:40-104` |
| 托管累计掉落统计 | `ManagedMetrics`：金币（游戏 gold 拾取计数差值）、7 桶角色装备（含神圣/黑雾/远古）掉落/已售/已分解/已存、仆从独立、符文/宝石/其他明细；排除初始库存/合成；`HighValueDrops` 追踪高价值物品位置 | 托管页“本次托管累计掉落”实际读 `/farm/overview` 的 `DropTracker` 会话：按品质累计/当前持有、仆从/符文/宝石/宝箱计数、Top6；无金币（`gold_gained` 恒 0）、无已售/已分解/已存入分项、无原生 `loot_ledger`、无高价值位置追踪；与刷图统计耦合，清空统计会连刷图一起清 | 部分对齐/核心缺失 | `managed_mode.py:392-416,448-852`、`high_value_loot.py:19-88`；`view-managed-hub.js:1342-1441`；`farm_stats.rs:1-4,208-335` |

### 3.5 合成、成长、神秘商人、经验与推荐

| 子功能 | 原版 v2.0.2 | Rust | 判定 | 差异与证据 |
| --- | --- | --- | --- | --- |
| 自动合成是否接入托管回城 | 是：主城 `_cleanup` 自动依次执行宝石/符文/装备合成，有重规划与回执确认；不因合成打断刷图 | **否**：`m14_runtime_gates` 要求 `Playing`、`Town`、存档不忙、无传送、**托管不得 active**（`m14.rs:214-255`）；`deskrawl-managed` / `app/managed.rs` 无任何 M14/M16/cube/growth/merchant 调用；前端仅 `view-managed-hub.js:1298-1328` 的“魔盒批量合成”按钮手动触发 `/m14/cube/run` | **缺失（P0）** | `managed_mode.py:1786-1797,2318-2322`；`app/m14.rs:214-255`；`app/managed.rs`、`deep/*` 检索无引用 |
| 宝石 10 合 1 | 托管自动：`input_count==10 && output_count==1`，最高产出品质 1..7，金币不足跳过，可从仓库取料 | 两条路径：M14 通用 `cube_plan`（count 1..10）仅扫背包；M16 `plan_gem_recipe` 才硬约束 10→1，但仅在“托管模式”左栏 06 卡片手动执行且要求本地角色/城镇/非托管 | 部分对齐 | `synthesis.py:34,110,132-140`；`cube_plan.rs:41-42,227-235`；`m16_plan.rs:72-84`；`view-m16.js` |
| 符文 9 合 1 | 9 同名同品质→高一阶；有 `chance`/`available`/品质阶梯；支持跳过符文种类；锁定/已穿戴保护 | M14 通用配方按实时 `count`；支持 `cube_skip_rune_bases`、`worn_uids` 排除；未见显式 `chance`/`available` 建模，依赖实时配方/白名单 | 部分对齐 | `synthesis.py:159-200`；`cube_plan.rs:202-209,246-266` |
| 装备合成 | 固定 9/9/3 配方：远古传→黑雾、黑雾→神圣、同名神圣→远古神圣；同名按 `ancient_aliases()`；`include_matched` 默认 true；可自动解锁锁定材料；可从仓库取料 | 通用 `cube_plan` 按实时 `from/to/count` 分组（Divine 仅在 `recipe.from==base_item_key` 时允许同名近似）；`rule_matched_participate` 默认 false；含锁批次只返回 `needs_unlock` 不自动解锁；仅背包候选 | 部分对齐/默认相反 | `equipment_synthesis.py:9-16,14-15,90-118`；`cube_plan.rs:105-119,325-365`、`m14.rs:713-739,1104-1124` |
| 成长规划：战斗天赋 | 托管 tick 每点执行 `allocate_talent`；保存校验≤70 点、前置满点、互斥组、`point_requirement` 门槛、`selectable`；不要求城镇 | 后端 `plan_talent_alloc` 只做“只加不减+前置补齐+≤70 点”，不建模互斥/点数门槛，依赖执行期 `can_add`；`/m14/growth/run` 手动且要求城镇+非托管；前端无入口（`view-m14.js` 未挂载） | 部分对齐（且前端不可达） | `progression.py:12,57-80,107-132`；`growth.rs:76-151,180-213`；`app/m14.rs:1281-1468`；`view-m14.js:193` |
| 成长规划：生活技能 | 托管自动；优先列表+其余按金币成本排序；按每级 `gold_costs` 预算；允许 0 金币节点 | `plan_life_skill_learn` 优先路径+可选 `fill_rest`（按节点顺序非金币排序）；只读单 `next_cost`，`price<=0` 跳过；手动且要求城镇+非托管；前端不可达 | 部分对齐 | `progression.py:149-167`；`growth.rs:247-262,305-412` |
| 技能配置（4 槽） | **按等级阶段累计覆盖**（每职业最多 200 阶段，1..200），按解锁等级自动切换；不卸下技能；托管主循环中自动执行（含非主城空闲分支） | **离散预设列表 + `min_player_level` 降序取首个完整可执行预设**，任一技能未学/等级不足则整预设跳过；空串保留当前（不卸下）；`spawn_skill_preset_watcher` 每 15 秒，需 `skill_auto_preset_enabled && confirm_auto && skill_preset_enabled` 同开，且 `connected_session`、`require_idle()`、**托管不 active** 才运行；与“托管期间自动切换”相反 | 部分对齐/不接入托管 | `progression.py:81-147`；`m16_plan.rs:146-273`；`app/m16.rs:889-1003,1206-1270` |
| 神秘商人自动购买 | v2.0.2 **真实开放**：托管回城自动消费；只花 `SoulShard`，读 NPC 商店/存档回退；`trigger_percent` 默认 85 / `spend_to_percent` 默认 0，按部位权重轮转；批量≤10；含补货 `SaveSystem.egx`、开窗 `DialogueInteractable.clw`、购买 `MerchantUI.gzr`、未命中按品质处置；在线/本地均支持（在线须实时报价） | M14 `/m14/merchant/plan` 恒 `plan_only`（不调用原生购买），前端 `view-m14.js` 未挂载；M16 `/m16/merchant/run` 原生购买：报价优先读 NPC `MerchantStock`，回退 M14 `MerchantState`，但**组件 `check_write_gates` 强制本地角色/城镇/存档不忙**，拒绝在线；规划只按报价顺序取首个可负担（无部位权重/配额），且需手动执行 | **部分对齐（不自动 + 仅离线）** | `progression.py:14-216`；`progression_runtime.py:80-131,473-508`；`managed_mode.py:2229-2239,1872-1898`；`merchant_plan.rs:1-3,84-88`；`app/m16.rs:1546-1585`、`executor/m16.rs:331-350,816` |
| 商人触发/容量细节 | `current*100 >= maximum*trigger`；灵魂容量动态读取（含生活技能 2000→3000） | `shards > trigger_line` 严格大于；`soul_shard_capacity` 公式数组最大仅 2400（注释写 min 3000，实际上限 2400），不读实时容量/生活技能 | 部分对齐 | `progression_runtime.py:233-242`；`merchant_plan.rs:12-18,109-159` |
| 经验收益与刷图推荐 | **v2.0.2 已停用**：`REPORTING_ENABLED=False`，`/api/experience*`、`/api/recommendations*` 返回 410，UI 页签隐藏，后台线程不启动 | 有 `/farm/*`、`farm_stats.rs`、`view-farm.js`，挂 `plan` tab 子页“刷图经验效率推荐”；基于 `DropTracker` 基线与 `rank_maps`（经验/金币小时） | 原版已停用 / Rust 新增（不可算对齐） | `features.py:3-14`、`web_server.py:55-56,171-172`、`web_service.py:99-104`；`farm_stats.rs:1-4,208-335`；`app.js:484-488` |
| 掉落预览 | 在线角色 + 战斗关卡，读服务器 `wave_plan`：波次/类型/当前 completes 状态、每波金币/药水充能、`chest_gold`、总计、规则高亮；前端每 2 秒轮询 | `/plan/preview` 仅在线角色；显示波次/敌人/计划经验/金币/药水充能/规则高亮；`view-plan.js:17,355` 每 2 秒轮询（页面隐藏暂停）；**无 `current_wave`/波次状态、无 `chest_gold`、summary 无药水充能合计** | 部分对齐（核心对齐） | `loot_plan_reader.py:1,281-346`；`app.rs:1382-1653`；`view-plan.js:91-101,221-225,355` |

### 3.6 游戏拍卖行与 Steam 市场

| 子功能 | 原版 v2.0.2 | Rust | 判定 | 差异与证据 |
| --- | --- | --- | --- | --- |
| 自动上传/自动出售触发 | 托管 + `AuctionCoordinator` 常驻后台线程（1s 唤醒），自动恢复/上传/匹配/出售，无需点按钮 | `m14_auction_run` 唯一调用点是 `POST /api/v1/m14/auction/run` 按钮（前端固定 `max_items:1`）；`steam_auto_sell_enabled`/`auction_upload_enabled` 打开后没有后台 worker；`view-m14.js` 本身未挂载，玩家看不到按钮 | **缺失/断链（P0）** | `auction_service.py:412-570,595,685-699`；`routes.rs:149,1877`（handler）与 `app/m14b.rs:2025`；`view-m14.js:334`；`app.js` 无 import |
| 允许类别 | 8 类：`minion_equipment`、`divine_equipment`、`black_mist_equipment`、`set_rune`、`grand_rune`、`legendary_rein`、`consecration_stone`、`gold_bar` | 7 类：缺 `minion_equipment`；`rarity==4` 的符文也预分入宏伟符文（原版仅 `LegendaryRune_` 前缀），缰绳只认 rarity=3 | 部分对齐 | `auction.py:8-13,69-82`；`core/auction.rs:12-42,57-91` |
| 强制保留名单 | `excluded_keys` 为商品内部键，UI 勾选目录；每项≤256、总数≤4096；优先于类别 | `auction_force_keep` 匹配 `base_item_key`/恒空 `catalog_item_id`/`instance_id`；前端是**逗号分隔文本输入**，placeholder 写“物品名”但实际比对内部资源键；上限 512 | 部分对齐 | `auction.py:38-40,85-88`；`core/auction.rs:170-177`；`settings.rs:288,307`；`view-m14.js:286,298-302` |
| 金条/开光石堆叠商品 | v2.0.2 代码已实现 `auction_commodities.py`（无 uid/instance_id，按总库存-1+新增 listing 双核验） | 强制 `uid` 与 `instance_id` 非空（自动候选与三层日志均拒），类别虽有但永远跳过 | **缺失** | `auction.py:98-102`、`auction_commodities.py:16-31,141-205`；`core/auction.rs:164-166,184-186`；`app/m14b.rs:697-701,2363-2364` |
| 自动上传仓库取回 | 候选来自背包+仓库，仓库物品自动 `transfer` 取回后再上传；锁定不影响上传 | 自动候选只遍历 `Inventory`；手动手动取回 `auto_retrieve_storage` 默认 false，且仓库已锁定物品被判 `storage_locked` 排除 | 部分对齐 | `auction.py:101,147-162`；`core/auction.rs:97-100,161-163`；`app/m14b.rs:10-11,1759-1763,2281,2289-2294` |
| 上传 8 格名额/满额同步 | 8 格；满额/每次上传前调用 `SaveSystem.steam_sync` 清理已成交占用 | `MAX_AUCTION_OPEN_SLOTS=8`；宿主仅调 `AuctionListStart` 拉列表，无 `steam_sync` 宿主级调用（组件内部未展开核实） | 部分对齐 | `auction.py:121-146`；`auction_runtime.py:352-408`；`core/auction.rs:93-94`；`app/m14b.rs:783-867` |
| 第一层在途恢复 | 服务器新 listing 出现 + 原物品消失才成功；物品仍在时需≥10s 两次独立回执证明并仅 `AuctionUploadSlotUI.clear` 清 UI 选择，5 分钟冷却 | `server_list_seen`+`local_item_gone`；当服务器已见但背包仍在时调用 **`AuctionLocalRemove` 主动删背包物品**；`m14_fetch_server_listings` 超时会返回旧缓存 `Ok(val)`（未校验新鲜度） | **部分对齐（有误删/误判风险）** | `auction_runtime.py:472-511,657-749`；`app/m14b.rs:860-863,903-980` |
| 三层日志与断点恢复 | 三层 `auction-pending/upload-intents/steam-sale-journal` 原子落盘；重启中 intent 转 uncertain；只有正向 assetid/listingid 才转 listed/pending；基线 600s 严格过期不补造；支持 `game_instance_id` 恢复 | 同三文件、原子写、损坏冻结；但第一层 done 后才写第二层；**重启恢复走 `link_upload_to_steam_intent(&after, None)` → 基线时间=当前、集合为空**；只按 `market_hash_name` 匹配（不比游戏实例）；基线获取失败直接拒绝上传；`submitting` 恢复看到列表无正向即转 `stalled` | **部分对齐 + 高危错卖隐患** | `auction_service.py:67-69,214-240,288-317`；`steam_trading.py:456-475,675-805`；`app/m14b.rs:1279-1280,1368-1377,1437-1476,2008,2716-2728` |
| 自动出售定价 | `price_rule` 最低在售价或最高求购价；读 SSR 订单簿 `amtMinSellOrder`/`amtMaxBuyOrder`；核验钱包币种；无报价跳过不降价；`receive_for_total` 精确可表示，否则报错给相邻价 | `lowest_listing` 用 `priceoverview`；**`highest_buy_order` 生产网关硬编码 `return Ok(None)`**；`seller_price_with_policy` 二分取 ≤ 目标价的卖家实得，可能静默低于目标价挂出；无币种核对 | **部分对齐（最高求购价形同虚设）** | `steam_market.py:206-215`、`steam_trading.py:963-1028,110-141`；`app/m14b.rs:202-228,1518-1542`；`core/market.rs:164-181` |
| 钱包/费率 | 校验 `g_steamID`、已知币种表、`wallet_market_minimum`、`wallet_currency_increment`、`wallet_fee_percent`；费率优先级 物品 `market_fee` → app `market_pubfee_rate` → 钱包默认 | 只解析 `g_rgWalletInfo`；币种 1–255 不查表；`increment` 读的是 `wallet_market_minimum`（字段错位）；M14b `policy_for_item(None)` 只用钱包默认费率，忽略物品级/页面费率；前端手填 `steam_fee/publisher_fee` 不参与 `plan_sale` | 部分对齐 | `steam_session.py:127-173`、`steam_trading.py:69-107`；`deskrawl-steam/src/wallet.rs:31-43,140-189`；`app/m14b.rs:56-69,161-172`；`view-steam.js:588-619` |
| 手动多选上架 | 1–250 个选择 token；仅主城+非传送+无在线存档/请求+非死亡；可按 `lowest_sell`/`highest_buy`；预览 token 120s 一次性；逐件从仓库取回、锁定/身份核验；无“首次只能 1 件” | M14 手动 1–32 槽、预览 60s、可多次提交、价格规则只能全局设置；`auto_retrieve_storage` 默认 false 且一次批量预取回（中途取消会留下已取回物品），仓库锁定项排除；首次出售限 1 件；Steam 库存页另有 1–20 项直接出售（Rust 新增） | 部分对齐 | `manual_auction.py:37-86,124-175,163-164,272-345`；`app/m14b.rs:38,2155-2176,2260-2297,2363-2436` |
| 待交易物品统一面板 | 聚合背包/仓库候选（含未满足自动条件分组）+ 游戏原生在售 + 上传 intent + Steam 库存 + Steam 卖单/待确认（外部挂单标 manual_only）；按 uid/iid/assetid/proof 合并；托盘/背包/托管三处共享 | 无聚合接口：`/auction/state` 只回 `/market/mylistings?count=100` 单页，`/m14/auction/status` 只回计数与背包候选；托盘无入口 | **缺失** | `auction_tracking.py:15-44,48-220`、`pending_trades.py:179-323`；`app/steam.rs:1193-1212`；`deskrawl-steam/src/client.rs:331-355` |
| 成交记录/缺席判售出/下架退回 | 15s 查 `myhistory`（5 页×100，严格匹配 event_type==3/listing/数量/非本人/未失败，取 `received_amount`）；全来源均无且超 120s → `assumed_sold`；下架退回物品持续追踪；取消单消失后仅退休展示 | `SteamClient` 无 `myhistory`；无 `assumed_sold`；撤单只清空 listings/inventory 缓存，无下架退回跟踪；`SaleOrder` 中 `sold/cancelled/listed_gone` 无写入点 | **缺失** | `sale_tracking.py:92-116,317-447`、`pending_trades.py:108-164`；`app/steam.rs:1279-1325`；`app/m14b.rs:434-436,1921-1930` |
| 刷新节奏 | 后台常驻：卖单 5s、成交历史 15s、Steam 库存 30s、底价 60s（每轮 1 项）、报价展示 TTL 10min；前端每 2s 读本地投影 | 仅前端复选框“自动刷新挂单（每 5 秒）”，默认 false，且 `GET /auction/state` 每次实时请求 Steam（无后端缓存）；15s/30s/60s 只出现在文案；库存缓存实为 5 分钟；无后台 worker | 部分对齐（仅 5s 且默认关） | `sale_tracking.py:18-24,549-587`；`pending_trades.py:236-239`；`view-steam.js:29,170-183,525-561`；`app/steam.rs:24-26` |
| 改价重挂 | 后端 `/api/auction/reprice/preview` 发 120s token，`/api/auction/reprice/start` 启后台 `steam-reprice` 线程状态机：先落 `cancel_submitted`（完整退回库存/签名/历史锚点），再核验退回身份，再落 `sale_submitted` 发唯一一次 `sellitem`；关页不影响，失败/断网后台 5→60s 退避最长 10 分钟；单次 1 个，无批量 | 后端无改价路由；`view-steam.js:221-294` 前端 JS 串行：`POST /auction/cancel`（后端 spawn 后立即返回，前端不等完成）→2s 轮询库存 30 次找原 assetid→再弹第二次确认→`POST /auction/start`；**关页/刷新/取消第二次确认即中断**，无持久化栅栏/恢复/退回身份核验/资产 ID 变化处理 | **部分对齐/可靠性退化** | `auction_tracking.py:386-452`、`sale_tracking.py:120-240,629-841`；`view-steam.js:221-294`；`routes.rs:117-129` |
| Steam 登录方式 | 官方内嵌窗口 + **本机 Steam 客户端 CEF Cookie 提取**（只读映射 SQLite、DPAPI 解密钥、AES-GCM 解 v10，每 60s 发现）；Cookie 剩余 <600s/401 时通过 `steamclient64.dll` RequestWebAuthToken 试续期；不重放经济 POST | 只有 wry 独立窗口登录（`steam_login.rs:82-104`）；会话 DPAPI 落盘、重启加载一致；无本机客户端会话提取、无自动续期；401/重定向到 `login.steampowered.com/jwt/refresh` 直接报错（不分类为登录失效） | 部分对齐 | `steam_local_session.py:120-307`、`steam_local_renewal.py:1-137`、`steam_session.py:299-439`；`app/steam.rs:258-326`；`steam_login.rs:82-104`；`deskrawl-steam/src/http.rs:43-61` |
| 登录/钱包失效隔离 | 登录失效只关 `sell_enabled`，**不停止游戏内原生上传**；未登录时纯游戏上传仍可继续（跳过基线记原因） | `m14_auction_run` 开头若 `steam_auto_sell_enabled=true` 且钱包核验失败，直接 409 终止整轮（连游戏上传一起停）；`run_upload_with_link` 基线失败把记录标 `rejected` 不上传 | 部分对齐 | `auction_service.py:214-240,636-666`；`app/m14b.rs:1127-1153,2040-2046` |
| 行情缓存/范围/限流 | 公开行情按本地物品惰性查，成功缓存 5 分钟**落盘**，未匹配负缓存 30 分钟、失败 60s 保留旧报价标 stale；请求间隔 15s，403/429 至少退避 300s 并遵守 Retry-After（≤3600s） | `/market/quotes` 只接受“已在 Steam 库存中的 `market_hash_name`”，1–20 个，否则 400；行情 10 分钟纯内存 `QUOTE_TTL`，无负缓存；全局 3s 间隔，429 固定 60s 不读 Retry-After，匿名 403 不触发退避 | 部分对齐 | `steam_market.py:206-215,239-263,322-408`；`app/steam.rs:23-26,736-829`；`deskrawl-steam/src/http.rs:19-21,190-213` |
| 参考汇率换算 | Frankfurter v2 ECB 参考价，缓存 1h，失败退避 15 分钟，不改变订单币种 | 无 | 缺失 | `market_currency.py:20-208`；`routes.rs:1652-1691` |
| Steam 社区加速 | 应用内公开行情有 `CdnRoute`（直连 CDN IP、抑制 SNI，仍校验证书/SAN）；桌面宿主另有 hosts 改 `127.0.0.1 steamcommunity.com` + 自签非 CA 叶证书入 ROOT + 127.0.0.1:443 反代 + WinINet 代理例外；默认开启 | 无任何应用内或系统级加速路径；只使用系统根证书 + `https_only` | **刻意不对齐（D-007）** | `assistant_settings.py:10`、`steam_acceleration.py:159-247`、`steam_native_*.py`；`deskrawl-steam/src/http.rs:43-104` |
| 头像/登录诊断 | `/api/steam-client/avatar` 拉客户端头像；独立 `steam_login_diagnostics.py` 诊断模块 | 无头像接口/字段；只有 `session_error/login_error/wallet_error/account_match_detail` 文本回显 | 部分对齐/缺失 | `steam_client_profile.py`、`steam_login_diagnostics.py`；`view-steam.js:305-324` |

### 3.7 桌面外壳、设置、适配、更新、日志、多语言

| 子功能 | 原版 v2.0.2 | Rust | 判定 | 差异与证据 |
| --- | --- | --- | --- | --- |
| 窗口与单实例 | 固定端口互斥，已有实例则 `/api/session`+`window/activate`；1280×820，最小 980×680；`OPEN_EXTERNAL_LINKS_IN_BROWSER=True`；无窗口尺寸持久化 | 按数据目录命名事件+文件锁单实例；默认 1280×800，最小 960×600；新增几何持久化（`window.rs:186-213,280-284`）；无外链系统打开桥，`NewWindowResponse::Deny` 且导航仅本机 | 等效 + 边界差异 | `native_window.py:17-36,217-250`；`instance.rs:16-43,54-112`；`window.rs:186-213,260-269`；`app.rs:1960-1975` 外链无桥接 |
| 关闭窗口 | 永远隐藏到托盘并继续后台；托盘失败退回最小化；标题电源按钮/托盘退出才停服务 | `close_to_tray` 默认 **false**（`settings.rs:532`），为 false 时 `CloseRequested` 直接 `shutdown.trigger()` 退出进程（`window.rs:338-346`）；开启时为隐藏托盘（`save_window` 正确保留该值，`app.rs:1939-1953`）；无托盘时直接退出 | **部分对齐/默认行为相反** | `native_window.py:110-118,145-154`；`window.rs:338-346`；`settings.rs:484-485,532` |
| 托盘菜单/摘要 | 右键：当前副本摘要、**待交易物品子菜单（可点改价/定价预览、25 条分页）**、显示助手、退出助手；双击图标显示；后台每 2s 刷新 | 两行禁用摘要（游戏/托管）+ 显示/隐藏、连接游戏、断开、刷新快照、退出；左键单击切换显示/隐藏；无待交易入口 | 部分对齐 | `desktop_tray.py:52-122`、`tray_status.py:18-48,84-131`；`shell.rs:38-44,76-126,60-83` |
| 游戏启停 | 启动走 `steam://rungameid/4623570`；关闭前先 `service.stop()` 等 worker 10s，再对唯一可见窗口发 `WM_CLOSE`；启动/关闭有 pending/60s 超时与进程诊断门禁 | 启动走 `steam://rungameid/{app_id}`（动态查 appmanifest）；关闭要求已连接+存档不忙+`require_idle`，**托管 active 时直接 Busy 拒绝**（不先停），发 `WM_CLOSE`；前端确认+路由强制 `confirm:true` | 部分对齐 | `game_lifecycle.py:107-144,160-212`；`backend.rs:385-397`；`app.rs:894-952`；`routes.rs:566-582` |
| 停止/断开/退出分层 | `/api/stop` 只取消当前操作/停托管/关监控/停整理，保持连接与 HTTP 服务；`disconnect` 断连接；退出才停服务 | 无 `/api/v1/stop` 中间档；只有 `disconnect`（`/game/disconnect`）与全局 `/api/v1/shutdown`（停服务）；各模块有 `/managed/stop` 等局部控制 | 部分对齐 | `web_service.py:1256-1265`；`server.rs:20,114-130,303`；`routes.rs:52` |
| 设置与重置范围 | 设置弹窗仅 Steam 加速（默认 true）+ 老板键；重置三块：装备规则（清空规则）、托管与自动整理（两文件回默认）、浏览器缓存；无“重置全部”；重置前备份原文件 | 13 个 `settings` 子块（含 language/window/market/storage/m14/m16/all）；`reset_section` 只重置 `Settings` 文档字段（`settings.rs:610-635`），不触碰独立 `rules`/组合/托管文档；有“全部设置”无原版三块分类对应；重置备份/运行门禁未在 `routes.rs:1125-1140` 展开确认 | 部分对齐 | `assistant_settings.py:10`；`web_service.py:219-258`；`view-settings.js:13-24,335`；`settings.rs:610-635` |
| 清理浏览器缓存 | 原版已有：WebView2 `ClearBrowsingDataAsync(DiskCache|CacheStorage)`，保留 Cookie/LocalStorage | Rust 已有：只删主窗口 `EBWebView/Default/{Cache,Code Cache,GPUCache,Service Worker/CacheStorage}` 四目录，保留 Cookies 与独立 Steam 登录 profile；无窗口模式返回 410 | 等效 | `desktop_tray.py:164-183`、`native_window.py:198-200`；`app.rs:955-968`；`lib.rs:126-155` |
| 老板键 | 默认空；Ctrl/Alt+字母数字/F1–F11，不支持 Win，`Alt+F4` 禁止；注册主+小键盘数字双 VK；换键先注册新→原子保存→释放旧；冲突旧键保留 | 默认 None；允许 Win/F1–F24/Space/方向/编辑键/`Shift+F5`/`Alt+F4`；只注册主键，无小键盘；`Hotkeys::apply` 先注销旧再注册新，失败 `registered=None`（旧键丢失）；捕获用 15ms 全局轮询 | 部分对齐（限制放宽、事务退化） | `assistant_settings.py:13-29`；`window_hotkey.py:13-32,104-130`；`hotkey.rs:24-118,239-261`；`shell.rs:128-219` |
| 适配来源与信任 | 固定官方 `https://deskrawl.hhyan.me/v1/adaptations`；请求头携带**助手 EXE 自身 SHA-256** 作官方客户端准入门禁；内置公钥 Ed25519 验签；下载前复核目录、seal/一次性票据；无本地导入/生成入口 | 可配 `sources`（默认空；`file:`/`dir:`/`https://`），强制 https、禁重定向、16 MiB 上限；信任库内置公钥+文件 Ed25519，校验包内文件 SHA-256、工具版本、游戏文件 SHA-256、运行时 layout offset/token/static（`verify.rs`、`runtime.rs:43-96`）；本地生成 actions.json 为默认模式 | 机制重写/安全模型不同 | `adaptation_client.py:26,33-89,175-178,330-500`；`adaptation_identity.py`；`source.rs:30-65`；`verify.rs:213-308`；`runtime.rs:43-96` |
| 适配自动检查/切换/回退 | 启动自动检查官方列表并应用推荐/偏好包；之后每 5 分钟只 check 不自动替换；切换前 `_adaptation_idle()` 确保无 busy/托管/监控/整理/未决回执，**断开当前连接**并清快照/角色/能力缓存；`previous` 仅本次运行内存；连接核验失败自动回退 `previous` 或停用 | `spawn_adapt_checker` 仅 `auto_check=true` 且 `network.enabled=true` 且有源时 30s 后/每 5 分钟校验并**加载最新包**（原版新包不自动替换）；`start_adapt` 只占 `begin` 操作槽，不断开连接、不清快照、不检查托管是否 active；`rollback_adapt` 内存互换、重启消失；失败保留旧包不回退 `previous`；连接后 check_runtime 失败会清 `package=None` 回退本机生成 | 部分对齐（多个安全闭环退化） | `adaptation_service.py:14,53-70,72-151,203-265`；`app.rs:2023-2042,2093-2120,2146-2164,2250-2289`；`app.rs:810-829` |
| 适配小版本兼容 | 游戏文件哈希不符时进入兼容检测：接口字段布局/类型/偏移/静态/枚举契约/作用域机器码哈希/RVA 重定位；写入 `game-compatibility.json` 诊断 | 游戏文件 SHA-256 不一致直接拒；无布局漂移容忍/机器码重定位/枚举运行期核对；运行时校验只查 `layouts` | 缺失（设计不同） | `adaptation_compatibility.py`、`game_compatibility.py`、`adaptation_client.py:92-106`；`verify.rs:415-432`、`runtime.rs:43-96` |
| 功能诊断项 | 连接后 `adaptation_diagnostics.py` 提供 13 项能力 passed/pending/unavailable/blocked 状态 | 有 `view-adapt.js` 适配状态页，未读 13 项等价诊断 | 未核实/可能部分 | `adaptation_diagnostics.py:9-86`；`view-adapt.js` |
| 自动更新 | 固定 GitHub 官方仓库，默认开启（启动 3s 后、每 1h），失败 60/180/300s 退避；校验 API digest + PE x64 + ProductVersion（无 Ed25519）；替换单个 exe；PowerShell 等新窗口 ready 回执失败即恢复旧 exe | 可配 repository（默认空）与 `auto_check=false`（默认关），开启后 30s 首查、24h 一次；**内置 Ed25519 验签 `SHA256SUMS.sig` + SHA-256**，zip 白名单 11 文件整组替换（exe/adapt.exe/executor.dll/文档）；安装步骤失败回滚，无“新版启动失败自动回滚”；成功退出同参数重启 | 部分对齐（验签更强，默认与回滚弱） | `updater.py:29-202,205-302`、`update_replace.ps1:25-127`；`app/update.rs:18-21,94-100,336-365`；`updater/lib.rs:244-280`；`install.rs:63-181`；`archive.rs:17-29` |
| 匿名社区统计 | v2.0.2 **强制开启、不可关闭**，每 30s 向 `https://hhyan.me:46293` 上报职业/等级/游玩秒数/神圣数/符文套装数 + 持久 `client_id`；与 `features.REPORTING_ENABLED=False`（经验/推荐上报停用）是两套 | 完全无社区统计 worker/设置 | 刻意不对齐（D-010） | `community_stats.py:17-230`、`web_service.py:162-165,1492`；`main.rs:207-218` |
| 游戏内日志/操作日志 | SQLite `activity.sqlite3`，6 类 `loot/lock/transfer/settings/system/error`，游标分页/搜索，前端每 2s 自动刷新；无日志导出 | `logs/actions-<YYYYMMDD>.jsonl` 按天分文件、**不裁剪/不轮转**；`/logs` 支持 category/query/before/limit，前端 50 条分页；无自动刷新/无导出；`/ledger` 另表；`view-logs.js` 展示“物品流转台账”+“运行日志” | 部分对齐 | `activity_journal.py:12-174`；`action_log.rs:14-18,37-38,149,178-233,293-300`；`view-logs.js:62,93,103,130-133` |
| 交流与反馈 | 独立 tab：QQ 群 1062040183 二维码 + 微信赞赏码图片；顶栏 GitHub/官网链接 | 无任何反馈页/二维码/群号/官网链接；前端无外链 | 缺失 | `index.html:33,43,110,412-432`；`index.html` footer；`web/assets` 无图片 |
| 多语言物品名称 | **原版无**：物品名固定简中优先英文兜底，设置只有 2 键 | 后端 `settings.language` + `effective_language` + `catalog.item_name` 消费点（`app.rs:597-600`、`steam.rs:670-678`、`writes.rs:890-897`）；设置页有语言下拉（`view-settings.js:139-156,284`）；状态下发 `languages` | **Rust 新增（真实实现）** | `view-settings.js:139-156,284`；`settings.rs:32-39,53-54,492` |
| 硬编码角色/战力展示 | 已穿戴装备有独立弹窗、67 项属性、词条分组、宝石、换装候选 `comparisons` | 后端 `character_json` 返回已穿戴槽、power、候选对比（`app.rs:1166-1290+`）；但 `view-character.js` 未挂载，背包页折叠区只展示基础信息且 `view-bag-hub.js:179` 读 `s.power?.score`（后端 `PowerScore` 无 `score` 字段，只有 `total`），战力数字显示不出来 | **部分对齐 + UI 缺陷** | `character.py:16-200`；`view-bag-hub.js:157-189`；`core/power.rs:18-28`；`app.js:1-18`（无 view-character import） |

## 4. 高优先级问题清单（按建议修复顺序）

### P0：功能断链 / 有误卖误用风险

1. **组合规则接入主锁定链路（规则统一或桥接）**
   - 将 `AffixComboDoc` 编译产物纳入 `preview` / `lock_plan_scoped` / `auto_lock_new` / `export_items`，或在 `update_affix_combos` 时生成等价 `inner.rules` 并同步 `rule_id`/verdict；使组合命中与通用规则一样驱动监控自动锁定、按规则锁定、导出与筛选。
   - 组合求值需按原生词条 `group`（主/副/随机）过滤；`main` 用 `main_min_hits` 替代全中硬编码；补 `primary_perfect` 与 `review` 输出（或明确产品上取消该展示并记录决策）。
   - 修复 `view-rules-studio.js` 与 `view-combos.js` 重复实现，明确唯一入口。

2. **挂载/补齐缺失的 M14 页面与前端入口**
   - `view-m14.js` 的成长规划（天赋/生活技能）、拍卖自动上传、手动上架、拍卖规则、商人规划卡片必须接入主 tab（建议放到 `managed` hub 左栏/模态与 `bag` 的手动上架入口，或单独 `邮件/市场` 子页）；否则后端路由存在但玩家完全不可达，也导致 Node 测试无法从真实 UI 触发。
   - `view-character.js` 已穿戴详情与换装对比应挂到背包/角色面板；修 `s.power?.total` 字段名。

3. **恢复托管自动闭环（或明确降级声明）**
   - 原版核心价值是“托管回城自动合成/成长/商人/技能/拍卖”。若 Rust 有意把自动写操作改为手动，README/路线图/发布说明必须明确降级，不应标记为“对齐已完成”。
   - 若要补齐：在 `DeepMachine` 的 `step_town_prep` 或宿主 `managed` 泵中接入 `m14_cube_run`、`m14_growth_run`、`m16` 制作/技能、`m16_merchant_run`、`m14_auction_run` 的状态机化调用（需先解除 `m14_runtime_gates` 的 `managed_active` 硬拒，或提供 internal `allow_during_managed` 通道与串行门），并加后台 auction worker（替代仅手动 `/run`）。

4. **Steam 安全与可卖性修复**
   - `link_upload_to_steam_intent(&after, None)` 禁止生成空/当前时间基线：重启后无法确认基线时应将记录转 `uncertain`/`stalled` 只读等待，绝不默认空集合认领库存。加 `baseline_ts_ms`/`base_asset_ids` 非空校验与 `market_hash_name + 游戏实例属性` 匹配。
   - `highest_buy_order` 要么实现订单簿/最高求购价读取（原版 SSR `amtMaxBuyOrder`），要么从设置与 UI 删除，避免“选项可选但永远 skip”。
   - `run_cancel`/`run_sell` 改为等待真实终态再 report；改价重挂迁到后端持久化状态机或明确标注“关闭页面可能中断，已撤单物品需手动重新上架”，并记录 `cancel_submitted` 栅栏；对 `AuctionLocalRemove` 增加新鲜列表时间校验，删除前不得使用旧缓存。
   - 支持无 UID 堆叠商品上传，或从 UI 移除金条/开光石类别并明确不支持；补 `minion_equipment` 第 8 类；自动上传支持仓库取回；M14b 改用物品级 `market_fee` 与实际 `wallet_currency_increment`。

5. **推图/回城/宝箱/观星等托管策略回归语义**
   - `PushMap` 默认选最高已解锁（按 `prerequisite` 链而非敌人等级）；`choose_next_target` 接受上局胜负，失败回退一关；双图支持每图难度与 `runs` 配额；补齐 `free_threshold`（默认 4）；宝箱阈值默认 30 且自动回城，若保留双开关必须在 UI 明确。
   - 回城整理补 `ancient` 独立桶/仆从装备排除、目标仓库页配置与每桶 fallback；无启用规则时不要全拒（或明确安全决策）。
   - 观星 UI 与 README 不能宣称为“对齐原版 v2.0.2”，应标“Rust 重新启用（原版 v2.0.2 已停用）”；若保留，需按原设计改用服务器掉落计划（提前跳过）或明确说明当前实现需要打完结算。

6. **自动换装修复**
   - `EQUIP_PREF_SLOTS` 键名改为 `Pants/Necklace/Shoulder/Gloves/Back`（或仅用后端枚举动态渲染），补 Shoulder，加 Node 测试覆盖保存 payload 通过 `validate_with_catalog`。
   - 候选包含仓库并自动取回；`allow_transition` 默认 true 且仅允许普通/优秀/稀有过渡，当前槽为目标暗金后关闭过渡；排除 Minion 槽（或显式单独开关）；查询等级需求、黑雾 finalized、同种传说戒指；换装评分至少补基础面板/强化/镶嵌宝石，或明确文档说明只做词条分。
   - `view-bag-hub.js:179` 改读 `power.total`。

7. **监控/自动整理/台账正确性**
   - `auto_lock_new`：只在写入成功后把 processed 并入 known，失败/跳过的 `new_uids` 保留在 pending（不并入 known）；未命中规则装备保留在 pending 供改规则后补锁；无 uid 装备不要静默跳过（按 instance_id 或明确原因）。
   - 自动整理：补 `target_free` 与 `pressure_active` 迟滞、单轮 8 件预算、每件后重算；增马车收取与 5 类设置；锁定宝石/符文纳入；每个子项独立开关或至少声明合并；失败连续 N 次自动停并提示原因。
   - 台账：不只依赖 monitor 开关，连接后按固定间隔观察；跨槽配对避免移动报成 remove+gain；填真实 `target`；JSONL 可轮转或压缩，查询支持 before 与关键字；补 `equipment_locked`/`rule_saved`/`items_transferred` 业务事件；如需要，补读游戏原生 WaveManager 计数与马车处置回执。

### P1：中高影响差异

8. **M16 在线角色门禁与文案冲突**：组件 `check_write_gates` 对 `M16CraftRecipe`/`M16EquipSkill`/`M16MerchantBuy` 一律拒绝 online；若产品宣称支持在线，需要把 `character_mode_online` 检查改为可配置并在宿主层做 `allow_online`+`confirm_allow_online` 双门；否则前端/README 文案改为仅本地角色，并在按钮禁用时显示原因。注意原版 `iae` 对在线购买本身可能拒绝（D-053 记录），但技能/制作/读取的在线范围需与文档对齐。
9. **热键事务与格式**：按原版限制收紧（或明确文档放宽）；先注册新键成功再保存/释放旧键；数字键注册主+小键盘；冲突时保留旧键。
10. **关闭窗口/托盘**：将 `close_to_tray` 默认改为 true；按原版托盘双击显示/左键不切换；补“待交易物品”子菜单/摘要或明示缺失；无托盘时最小化而非退出。
11. **适配切换安全闭环**：切换前 `require_idle` + 停/拒托管/监控/整理/未决回执，或至少阻止已连接+托管中切换；切换后断开连接、清快照/会话，强制重新连接核验；启动时保存首选包 ID 并在 auto_check 开启时自动恢复。
12. **筛选/排序补齐**：按原版维度补容器多选、可交易、规则结果、职业/部位、细分品质档（黑雾/远古/神圣、符文/宝石）、孔数、战力方向；否则在文档标注筛选缩水。

### P2：体验与完整性

13. 日志页自动刷新、日志导出（可选）、字段 `level` 展示；自动整理与监控状态在首页/托盘可观察。
14. `view-steam.js` 的 `highest_buy_order`/费率说明与实际计算保持一致；移除不可用的手填费率控件或接入 `plan_sale`。
15. 补全 `initialize`/存量配置迁移：旧 `close_to_tray`、`slot_prefs` 错误键值自动修正，避免用户升级后打开托管保存直接 400；`EQUIP_PREF_SLOTS` 是首次升级就会踩到的迁移问题。
16. 更新/适配默认可发现性：`update.repository` 默认空且 `auto_check=false`，新用户无法一键检查更新；给默认官方仓库或设置页预填；`adapt.sources` 默认空，可给官方源默认值（但仍应遵守离线开关）。

## 5. 原版已停用 / Rust 新增 / 刻意不对齐速查

| 项 | 分类 | 说明 |
| --- | --- | --- |
| 刷图经验与刷图推荐（M12b `/farm/*`） | 原版已停用 / Rust 新增 | 原版 `features.REPORTING_ENABLED=False`，接口 410、UI 隐藏；Rust 提供 `DropTracker` 会话统计与效率排序，非 v2.0.2 对齐项 |
| 观星 | 原版已停用 / Rust 重新实现且机制不同 | 原版 v2.0.2 隐藏且强制 `enabled=false`；Rust 9 类背包差值，结算后判定，都需先回城 |
| 多语言物品名称切换 | Rust 新增 | 后端 `settings.language` 与设置页语言下拉真实存在；原版固定简中 |
| CSV 物品导出 | Rust 新增 | 原版只有 JSON 下载 |
| 手动解锁所选 | Rust 新增 | 原版网页只有 `lock_selected`，无 `unlock_selected` |
| 首次 apply 单格 / 首次出售 1 件 / 在线写入默认禁止 | Rust 安全加固（更严） | 不是原版行为，开启在线与批量前有明确门禁 |
| 金条/传说缰绳/读取异常纳入硬保护 | Rust 安全加固（更严） | 原版硬保护仅 4 类；Rust 扩展保护但漏 `base_rarity` 与名称兜底 |
| Steam 社区加速（hosts/证书/443 代理）；原版应用内 CDN 后备也无 | 刻意不对齐（D-007） | 原版默认开启；Rust 无任何加速通道 |
| 匿名社区统计（30s 上报） | 刻意不对齐（D-010） | 原版 v2.0.2 强制开启不可关；Rust 零遥测 |
| “交流&反馈” QQ 群/赞赏码 | 缺失（无对应社区） | 原版有二维码图片；Rust 无任何反馈页 |
| 搬运绕过拖拽/后台写内存 | 刻意不对齐（更严） | Rust 要求执行器拖拽动作、D-023 确认、鼠标左键未按下、存档备份、回执；原版冻结进程直接写 |
| 适配包小版本接口重定位/官方客户端准入 | 机制重写 | 原版依赖官方服务器+助手 EXE SHA-256+机器码/布局重定位；Rust 本地生成+Ed25519 信任库+严格 SHA-256 匹配 |

## 6. 修复与验证建议（可执行清单）

1. **先修“断链”而不是先加功能**：
   - 组合规则接入 `lock_plan_scoped`/`auto_lock_new`/`export`；挂载 `view-m14.js` 或把其卡片迁入 `view-managed-hub.js`；将自动整理/台账恢复为连接后默认观察。
2. **加“真实入口”端到端测试**：
   - 用 Node 渲染 `app.js`，断言每个后端核心路由至少被一个已挂载视图调用（用 grep 或 node 测试扫描 `web/assets/*.js`），防止“页面未 import”再次发生；
   - 为 `view-managed-hub.js` 的保存 payload 加测试：用真实 `EquipSlotId` 枚举表跑 `validate_with_catalog`，覆盖 `slot_prefs` 的 12+1 槽位；
   - 为 `link_upload_to_steam_intent` 加“None 基线恢复时不得生成空基线”的测试；`highest_buy_order` 加非空报价或明确禁用测试。
3. **把关键差异写入用户文档**：
   - README 当前“核心功能”表把托管、自动合成、成长、商人、拍卖自动、多语言等描述得近乎全部可用；需注明当前离线/本地限制、手动与自动边界、哪些功能是“Rust 新增/原版已停用”，以及首次使用时 shim/拖拽确认/在线开关门槛。
4. **回归门禁建议**：
   - 保留现有 `fmt`、`clippy -D warnings`、`cargo test`、Node tests；历史报告中的“1378+145 全绿”只能作为回归基线，修复上述缺口时新增针对真实用户路径的集成测试（原测试多验证函数级或模拟后端）。

## 7. 审查边界与声明

- 本次只读核对，未连接真实游戏运行写入路径，未在 Steam 真实账号上验证；所有“坏/好”判定均来自源码和已有测试。
- 原版参考为 v2.0.2 干净导出版本；原版工作区未提交改动已排除，应用附件与 tag 的模块/字节码一致性已核对。
- 少数原版/ Rust 细小点未逐行展开：`farm_sample` 的角色模式门禁细节、`view-adapt.js` 13 项诊断展示、Rust 适配回退对已执行执行器状态的处理内部细节、Steam 客户端头像/诊断等价物；这些在对应表中已注明“未核实”，不作为确定性结论。
- `docs/roadmap.md` 的 M15/M16 “进行中/代码完成”不改变本报告结论：本报告以当前 HEAD 真实代码为准，而不是以路线图声明为准。
