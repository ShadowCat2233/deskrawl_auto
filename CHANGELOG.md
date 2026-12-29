# 更新日志 / Changelog

本文件记录项目的所有重要变更，格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.1] - 2026-12-30

### Added

- **玩家友好新版界面与快速挂机流程**：新增首页工作台（`view-home.js`）、快速挂机向导（`view-quick.js` / `quick.js`）、托管总控中心（`view-managed-hub.js` / `managed-start.js`）、背包与规则工坊（`view-bag-hub.js` / `view-rules-studio.js`）、快捷授权记忆（`consent.js`）、开箱即用规则预设（`presets.js`）、`docs/玩家快速上手.txt` 及本地预览打包脚本 `scripts/package-player.ps1`，并补齐对应前端单元测试。
- **自动挂机支持英雄地图（`Heroic`）**：快速挂机与托管地图列表纳入当前可用且无需入场材料的英雄地图（例如 `DesertHeroic` 塔赞荒漠·英雄），观星切图同步支持英雄地图；不可用或未解锁的英雄地图继续过滤。

### Fixed

- **深度托管回城传送中断自动重试**：修复战斗区发起主动回城后若传送读条被打断（`area == Combat` 且 `portal_casting == false`）会干等 30 秒直接暂停的问题；现改为 6 秒检测到未读条即自动重试回城（最多自动重试 3 次，连续失败才安全暂停），并补充 `interrupted_return_town_retries_automatically_and_caps_at_three` 单元测试。
- **回城整理与切场稳定节拍提速**：将托管驱动在回城整理与逐格加解锁阶段（`TownNativePrep` / `UnlockingBatch` / `Executing` / `RollingBack`）的轮询间隔由 `2000ms` 优化为 `120ms`，切场稳定确认（`Stabilizing`）优化为 `500ms`（对齐 500ms 采样门槛），战斗与观察中保持 `2000ms` 低占用轮询。
- **M16b 神秘商人自动购买离线实机链路与内存安全修正（D-053）**：离线报价改从场景 NPC `DialogueInteractable.MerchantStock`（10 部位盲盒）读取并经 `M16QueryKind::MerchantShops` 返回原生 `hzw` 单价，货币 `SoulShard` 预算改由外部只读 `Inventory` 材料字典（`pmt`）精确读取；`qtx` 不符时原生 `MerchantUI.Show` 自动同步货币上下文并复核；盲盒闭环核验改按“扣款减少 + 背包占格增加/物品增加”（模板资源名不在背包也能正确闭环）。修复 `dict_ref_entries` 因 `_buckets` 数组干扰和 `FieldInfo.offset` 含 16 字节对象头导致的空表/错位读取；组件扫描新增 `safe_ref_handle` 纯内存类头校验、`instances_of_class` 原生 vtable 过滤与条目 `VirtualQuery` 保护读取，彻底消除堆扫描误命中导致的 IL2CPP 崩溃。已通过本地离线角色真机验收（P-013）：`SoulShard` 盲盒连续 2 件购买闭环与金币单件购买闭环均成功、游戏无崩溃。

### Added

- **神秘商人自动购买（M16b，`docs/m16-spec.md` 第 8 节，D-052 撤销 D-041 只读限制）**：扩充独立 `M16Actions` 至 9 方法 / 4 单例 / 15 字段（后于 D-053 扩至 11/5/18），新增 `CommandKind::M16MerchantBuy=31`、原生单价计算 `hzw` 与原生购买核心 `iae(item,1)`（固定单件，禁 `hzy` 十连与 `iak` 随机赌博入白名单，只买物品字典可解析的确定性商品）。组件强制本地离线角色与 `qtx` 货币上下文精确匹配门禁（防退而错扣金币）及单价上限门禁；宿主新增 `merchant_buy_enabled` 开关（默认关闭）、`plan_merchant_buy_steps` 保留线预算规划、逐件备份与 `m16-merchant-pending.json` 外部数量核验闭环（不重发、不确定冻结），3 个 `/api/v1/m16/merchant/*` 接口与“合成与拍卖”页第三张卡片。在线角色因原生 `iae` 拒绝而不开放；后续已通过本地离线角色真机验收（见上方 P-013 修复项）。
- **M16 宝石 10 合 1 原生制作与战斗技能预设切换（`docs/m16-spec.md` 第 7 节，D-051）**：新增 `actions.json` 独立 `m16` 白名单段（7 方法 / 3 单例 / 14 字段，`m16_entries.rs` 按结构特征自动识别并写入适配包 `actions.json`）与组件独立状态槽 `ArmM16`、`M16Query`、`M16CraftRecipe`、`M16EquipSkill` 命令（`CommandKind` 27–30，协议 v4 布局不变，零裸指针载荷，只传资源名/技能 key/整数）。组件层对宝石制作做本地角色、城镇、存忙、`craft_can_craft` 与内容签名唯一 `RecipeData` 定位门禁；对技能装配在原生 `bgx` 前强制 `bfi` 已学习 + `LevelRequirement<=player_level` 双门禁并同回调 `bgs` 回读。宿主侧 7 个 `/api/v1/m16/*` 接口、首次备份先于装钩子、逐件 `count=1` 备份与 `m16-craft-pending.json` 闭环核验（异常/超时绝不重发、不确定保留 pending 冻结叠加）、技能逐步备份与回读核验即停、可选后台按等级自动切换（默认关闭，需 `skill_auto_preset_enabled && confirm_auto && skill_preset_enabled`）。“合成与拍卖”页新增两个卡片（`view-m16.js` / `m16-logic.js`）。真机验收待维护者 P-012。
- **词条组合规则体系（`docs/affix-combo-spec.md`，D-049）**：新增独立文档 `DocumentKind::AffixCombos`（`config/affix-combos.json`，schema 1，原子写与备份、损坏/版本过新保护与状态横幅）。按 `(equip_slot, asset?)` 装备分组组织多个命名组合，每组合独立配置主词条池（全中）、副词条池（`sub_min_hits` 默认全中）与随机词条池（`pool_min_hits` 默认 0 不约束）三池条件与 `lock`/`mark` 动作、品质过滤。判定复用核心三值判定（三池独立求值合并，支持 `Unknown` 传播与 `NoMatch` 优先、`asset` 未解析为 `Unknown`）。提供 7 个 `/api/v1/affix-combos*` 接口（列表、保存、批量删除组合/分组并清理空组、同部位复制追加或替换（支持按快照自动收集同部位其它装备资源名目标）、导入导出、纯只读预演与草稿预演）与乐观锁 `expected_revision`。命中项写锁定复用既有 `/inventory/lock` 预演→确认→备份→应用流程，不新增后端写原语。前端新增“词条组合”标签页与 `combos-logic.js`/`view-combos.js`，配 core、app 集成与 Node 测试。
- **M16 只读预研与规范定稿（`docs/m16-native-spike.md`、`docs/m16-spec.md`，D-050）**：新增纯外部只读探针 `recipe_skill_seed_probe`（仅 `ReadProcessMemory`/`VirtualQueryEx`，零钩子零写入）与只读内存区域查询接口 `GameProcess::readable_regions`；扩充静态预研工具 `m14_probe`（`method-at`、`find-lit`、`hex` 子命令及正确的字符串字面量 usage 解码）。实机证实宝石 10 合 1 属于独立 `RecipeData` 制作系统（36 个配方，静态入口 `fb::dij`），技能 4 槽原生装配 `bgx` 不校验等级与已学状态；本轮只落盘证据与实现规范，未接入新写原语。

- **观星（高价值奖励判定，`docs/api.md` 第 19 节）**：`deep.observe_stars`、9 类 `observe_categories`、`observe_miss_action`（重进/切图）、结算前地面拾取与入图基线差分；未命中跳过局不计轮次并累计 `observe_missed_runs`。
- **手动上架自动取回仓库物品**：`POST /m14/manual-auction/preview` 支持 `auto_retrieve_storage`，`submit` 上传前经搬运链路（预演/备份/回执）取回仓库物品再核验上传，前端默认勾选。

- **M15 对照补齐（v2.0.2 对齐第二/三批）**：
  - 合成高级选项：跳过符文基础资源键、允许解锁并消耗锁定物品（`needs_unlock` 逐件解锁交接）、命中规则装备参与、最高产出品质过滤；`CubeTransmute` 支持 1–10 槽按实时配方 `count` 规划。
  - 深度托管：背包宝箱满 N 回城开箱（`return_on_full_chests`）、世界首领难度（`world_boss_difficulty`）、按部位换装偏好（指定暗金/任意暗金/不参与/过渡装）。
  - 适配包：自动检查（默认关闭，30 秒后 + 每 5 分钟）与回退上一套（`POST /adapt` `action: "rollback"`）。
  - 仓库：后台自动整理（默认关闭，定时将未锁定宝石/符文及背包空格达阈值时的装备存入分区页，复用搬运预检/备份/回执）；分区与品质处置快捷预设。
  - Steam：改价重挂（撤单 → 等待库存 → 新价预览 → 上架）与可选的挂单 5 秒自动刷新。

- **M14a / M14b 合成、成长预设、神秘商人只读规划与拍卖行/Steam 联动（规范 `docs/m14a-spec.md`、`docs/m14b-spec.md`，D-037 至 D-048）**：
  - 协议 v4（`deskrawl-exec-proto`）：`SHM_SIZE` 65536（16 KiB 结果区 `result`），钩子消息 `deskrawl_auto.executor.v4`；新增 `ArmM14`、`M14Query`（kind 1–8，含只读 `InventoryInstances` 实例编号/强化/孔数/`gpc` 预检与 `AsyncPoll`/`AsyncClear`）、`CubeTransmute`（固定 9 个互异背包格 uid）、`AuctionUploadStart`、`AuctionLocalRemove`、`TalentAddPoint`、`LifeSkillLearn`，全部 `deny_unknown_fields` 强类型 JSON 参数与规范字一致性校验。
  - `M14Actions` 白名单与组件（`deskrawl-game`、`deskrawl-executor`）：19 方法、8 单例、51 字段、3 常量独立槽（不影响 M13）；`ArmM14` 进程内 token/RVA/代码摘要/参数引用属性/字段偏移类型全核对且失败保持旧槽。原生异步回调采用白名单闭合委托桥（`Action3` 跳板与 `Func<String,Boolean>` 谓词跳板纯内存读取有界拷贝、模块 PIN 防迟到回调崩溃、GC 句柄释放、超时后忽略迟到写入）；所有写命令仅主城 `Playing` 且校验 `save_busy`/云请求/切图忙与 uid/instance_id 精确匹配；天赋白名单明确排除 `gix` 减点。
  - 纯规划器（`deskrawl-core`）：`cube_plan`（只跑 `count==9` 配方绝不凑数，跳过穿戴/锁定/强制保留/硬保护与已投资装备，神圣仅同名配方）、`growth`（天赋前置拓扑只加不减 ≤70 点预算、生活技能前置链与 `gold >= cost + reserve_gold` 预算门）、`merchant_plan`（`plan_only`，动态容量 2000–3000、触发/保留比例、10 部位轮换单批 ≤10、满包 `NeedTidy`、非正价格与 30 秒在线报价过期拒绝）与 `auction`（七类互斥分类，黑雾优先于神圣，强制保留优先于类别，默认空名单零候选）。
  - 宿主闭环与三层日志（`deskrawl-app`）：`settings.m14` 全写开关默认 `false` 且 `deny_unknown_fields`，false→true 强制 `confirm_risk`；`steam_auto_sell_enabled` 依赖上传开启（关上传联动关出售），开启时核验 Steam 会话/账号一致并先落基线。每次写前**先完整备份存档再装钩子**；`m14-cube-pending.json` 原子落盘防重，超时/Unknown 只核验不重发，损坏返回 409 冻结。拍卖三层日志（`runtime/auction/`）统一原子替换，损坏即冻结，`local_remove_attempted` 上限一次，600 秒基线精确唯一资产认领（多重 `ambiguous`、过期 `abandoned` 不猜测），`submitting` 恢复只核验转 `stalled` 不重发 `sell`；公开 `priceoverview` 无求购价时 `highest_buy_order` 跳过不降价。新增 `/api/v1/m14/*` 路由与可注入 `M14SteamApi` 测试网关。
  - 前端与测试：新增“合成与拍卖”页签（`view-m14.js` + 纯逻辑 `m14-logic.js`），覆盖开关风险确认、三类合成与成长单次执行、商人 `plan_only` 查询、拍卖状态/冻结告警与手动多选预览（60 秒、仓库提示先取回、可选同时挂 Steam 不静默降级）/提交/取消。恢复归档提交中的只读示例 `m13_probe.rs`。新增 core/proto/executor/app 大量离线模拟与 API 集成测试、`tests/m14b.rs` 三层断点恢复测试及 Node `m14.test.mjs`；实机写入与真实 Steam 挂牌验收留维护者 `P-011`。
- **M13 深度托管自动化与原生动作扩展（规范 `docs/m13-spec.md`，D-025 至 D-036）**：
  - 协议 v3（`deskrawl-exec-proto`）：魔数 `DKEXEC02`、共享块 32 KiB，新增 `ArmManaged` 与原生动作命令（拾取、马车收取、开箱、回城、入图、切难度、换装、神话推进、死亡恢复、槽位重连、自动推进模式）及 `ManagedActions` 强类型白名单（33 方法 / 9 单例 / 29 字段 / 13 常量）；`deskrawl-executor` 组件新增托管槽与全部原语，`ReturnTown`/`DeepMachine` 主动把 `AutoRunMode` 压为 `Off` 以免原生自动推进打断回城读条（D-036）。
  - 本地生成器与只读采集（`deskrawl-game`）：`managed_entries` 结构识别规则在真实 metadata v39 全量唯一识别；`GameStatus` 新增难度上下限、神话目标层数、传送/切场忙、云请求未决等只读字段，`carriage_items` 修正为只统计真实载货列表，新增 `map_candidates`。
  - 深度托管（`deskrawl-managed`）：`DeepSettings`（默认全部关闭，嵌套配置 serde 默认兼容 schema 1）、`DeepMachine` 状态机（自动换装评分与单件严格顺序链、5 档品质分桶处置、单图/双图/推图/世界首领/神话与跨难度推进、回城整理后停止、可选断线重连与指数退避）、`SimGame` 模拟后端与大量失败注入测试。
  - 宿主与前端（`deskrawl-app`、`deskrawl-http`）：`NativeReceipt`（`kind=executor_native`、`source=executor`）、长驻原生会话缓存与串行化、每次原生写入前 D-016 完整存档备份并留回执、`/managed` 原生命令与深度设置风险确认、深度托管前端面板（状态摘要、桶进度、停止/回城停止、换装与开箱开关）。
  - 测试与验收：新增 Rust 测试覆盖协议/组件/生成器/状态机/宿主集成与 Node 前端逻辑测试；本地 `Local` 角色按 D-016 完成单步实机验收（拾取、马车、换装双链、切难度、入图回城、神话门槛拒绝、重连、深度托管短时运行），并在 2026-12-27 补验神话入图正向、切难度正向、真实宝箱双锁过滤与死亡复活/回城恢复两条正路径（详见 `docs/m13-spec.md` 10.4 与 10.4.1 节）。
- **M12b 累计掉落统计与刷图经验/效率推荐（纯只读，规范 `docs/m12b-spec.md`）**：
  - `deskrawl-game`：新增私有 `farm` 模块与 `GameConnection::farm_sample()`（`FarmTypes::identify` / `FarmRuntime`），全程仅经常驻只读句柄读取、不调用游戏函数、不写内存/存档。等级与经验经 `ObscuredInt`/`ObscuredLong` 哈希完整性校验后解码（校验失败置 `None` 并记中文提示）；当前难度从含两个相邻 `WorldDifficulty` 静态字段与紧邻 `Nullable<WorldDifficulty>` 的普通静态类识别；`completed_set` 与难度/神话键分隔标记通过磁盘 PE 机器码指令窗口数据流（静态区追踪 + 字符串字面量引用）定位，不引用混淆类/字段名；完成集合兼容新旧 `HashSet` 布局并过滤空闲槽位。全容器观测区分材料字典精确余额、背包/仓库非材料格子按定义合并数量、穿戴字典槽位配对 `uid`（配对缺失回退数量差分口径）；地图输出当前难度精确前置/任意难度前置、`IsUnavailable`、试玩锁定、神话最低难度门槛、入场材料按 `WorldDifficultyMask` 过滤后的精确余额与足额判定、非计划经验（优先遭遇池权重加权 `PlannedXP` 与首领经验，缺失时回退等级公式估算）及可选 `RunPlan` 物化经验/金币摘要。处置通知缓冲仅读 `List` 长度与类别枚举计数，绝不读取文本字段；进程退出向上返回 `ProcessExited`。
  - `deskrawl-core`：新增 `farm_stats` 纯函数模块：`XpConfig` 升级经验与 `non_plan_mob_xp`（严格保持 f32/f64 混合精度与银行家舍入顺序）、`DropTracker`（基线无 `uid` 总量差分净留存 + 基线 `uid` 首见去重累计与当前仍持有统计，暂停保留结果）、`RunTimer`（`run_active` 触发计时、完成/离开/清计划结束、5 秒–2 小时样本过滤、切图重置与完成去抖）、`CalibrationFile`（FIFO 30 样本中位数/均值）与 `rank_maps`（效率/固定时长两模式 × 经验/金币两指标，`eligible` 优先、同分按 `map_key` 稳定排序）。
  - `deskrawl-app`：`GameBackend` 增加 `farm_sample()` 与 `localization_table()`；`App` 新增独立 `farm` 锁状态（不进 `Inner`、不改 `snapshot_at`、不发快照 SSE）与独立 2 秒后台采样任务（未连接跳过、`GameLost` 走统一断连清理、`layout_ok=false` 不污染基线）；新增 `GET /farm/overview`（含名称/图标/品质色/经验口径富化与 60 秒本地化表缓存）与 `POST /farm/session/start`、`/farm/session/stop`、`/farm/session/reset`、`/farm/calibration/reset` 5 个接口（挂于 `/api/v1`）。校准持久化到 `<数据目录>/runtime/map_efficiency.json`，仅含 `schema`、`metadata_sha256`、`game_build`、地图资产键/难度枚举名/神话层与毫秒样本，原子写盘并按 30 秒节流，指纹不匹配时丢弃旧样本；手动清空立即写空文件。
  - 前端：新增“刷图统计”页签（`view-farm.js`，位于“掉落预览”之后），含口径横幅、等级经验条、会话控制（开始/原生 `confirm` 重置基线/暂停）、分类汇总表与品质 chips、物品明细筛选（最多渲染 300 条，输入框常驻不丢焦点）、处置通知类别参考卡、推荐参数栏（常驻 `controlsHost`，300ms 防抖）、实测 vs 默认耗时徽标、材料缺口提示与校准清空确认；`logic.js` 增加纯展示辅助函数并补 `web-tests/farm.test.mjs`。
  - 测试：`core` 纯函数单测、`game` 模拟内存 5 项 + 真实 metadata `FarmTypes::identify` 门控回归 1 项、`app` 4 项接口/后台循环/校准指纹集成测试、前端 node 新增 6 项纯函数测试；本机运行中游戏（`Town`/`Playing`/`Local`）只读实测 `farm_sample()` 成功（`layout_ok = true`、`issues` 为空、81 张地图与库存/日志计数可读）。
- **M12a 在线掉落计划预览（纯只读，规范 `docs/m12a-spec.md`）**：
  - `deskrawl-game`：新增 `wave_plan` 模块与 `GameConnection::wave_plan_preview()`。类型与字段偏移按未混淆名与运行时 `TypeInfo` 槽识别；`WaveManager` 计划有效布尔字段通过装载方法指令级写入分析（从方法 VA 直接反汇编到下一展开项起点或连续 `int3`，核对 1 字节写位移集合与计划引用 8 字节写位移；兼容无 `.pdata` 展开项的短 setter）离线定位；物品字典按 `Dictionary<string, ItemData>` 条目布局派生读取（兼容派生 `ItemData` 子类父链字段核对）；`MapData` 原生名称用 `m_Name` 内联 SSO 缓冲自洽偏移定位（不调用 `Object.GetName`）。严格门禁（战斗区、`Playing`、`Online`、GM/WM 同对象且有效、`ActiveMap` 在 WM 的 `MapData` 字段值集合内、`mapId` 等于当前地图原生名、`waves` 非空），`Recorder` 记录读取区间并在出口重读比对 + 结构复核（最多 3 轮，撕裂返回 `changing` 且不输出半截计划）。所有读取仅经常驻 `0x1010` 只读句柄，不调用游戏函数、不写内存/注册表/存档。
  - `deskrawl-core`：新增 `plan_preview` 模块（`evaluate_plan_item`）：按 C# `Enum.TryParse`（大小写敏感、`i32` 范围数字字符串）语义解析品质/部位/词条枚举，失败回退数值 0；品质与词条回退给前端警示，非有限词条数值输出 `value: null, value_valid: false`；仅 `def` 可解析时构造合成 `Slot` 复用 `evaluate` + `combine` 计算进入背包时的规则 `outcome`/`decider`/`active_names`，不可解析物品恒为 `no_match` 不高亮。
  - `deskrawl-app`：新增 `GameBackend::wave_plan_preview` 与 `GET /api/v1/plan/preview`。返回 `status/reason/reason_code/area/game_state/character_mode/summary/waves/issues` 及本地化名称、`icon_asset`（经 `is_valid_icon_asset` 过滤）、品质色（黑雾优先 `BlackMist` 色键）、词条本地化标签与 `warning`、规则高亮；不写 `inner` 缓存、不改 `snapshot_at` 与规则 `revision`、不发 SSE、不写任何本地文件（有集成测试断言数据目录逐字节不变）。
  - 前端：新增“掉落预览”页（`view-plan.js`，2 秒 `setInterval` 轮询，仅在本页激活且页面可见且已连接时请求；固定顶部“尚未结算计划，以实际获得为准”横幅；波次 `<details>` 折叠卡（前 10 波展开）、物品图标与品质色徽标、远古/黑雾标签、词条数值与警示、规则命中/待确认高亮边框与规则名悬停提示、不可解析物品置灰标“将跳过”）。切页 `hide()`、窗口 `pagehide`、断连均立即清空定时器、闭包内计划数据与 DOM；迟到响应按 `generation` 丢弃。`selectTab` 现对切走的旧页调用可选 `hide?.()`。
  - 测试：`core` 5 项、`game` 模拟内存 5 项（含门禁、派生类字典、撕裂重试、脏布尔字节与名称偏移缓存失效恢复）+ 真实 metadata 识别回归 1 项（按 `DESKRAWL_GAME_DIR` 环境变量门控，未设置时跳过）、`app` 6 项集成测试（含不落盘/不改快照时间戳断言）、前端 node 4 项纯函数测试（node 累计 74 项）。本机运行中游戏（`Town`/`Playing`/`Local`）只读实测：类型/单例槽/字段偏移/有效布尔识别全部通过，运行时正确读出区域、游戏状态与角色模式并按门禁 1 返回 `unavailable`/`not_in_combat`；在线非空 `RunPlan` 的首次在线实机验收留待在线角色进入战斗关卡时执行。
- **M12a / M12b 只读预研（结论入库，M12a 已实现生产功能，M12b 待实现）**：
  - `docs/m12a-spike.md`：在线掉落预览的严格门禁（战斗区 `Combat` + `Playing` + `Online` + GM/WM 计划同对象且有效 + `ActiveMap` 一致 + 复制前后一致性重读，城镇残留直接忽略）、`RunPlan`/`RunWave`/`WaveLoot`/`PlanItem`/`PlanModifier`/`PlanEnemy` 未混淆字段模型、单件转换结算链（`baseItemId` 解析失败跳过、`rarity` 大小写敏感解析失败回退 `Common`、词条 `stat`/`type` 失败回退数值 0 枚举值并给警示、`qty` 为固定数量而非掉落件数）、`ItemCatalog` 与 `{baseItemId}.png` 图标缓存复用（路径先经 `is_valid_icon_asset` 校验）、复用 `CompiledRuleSet::active` + `evaluate` + `combine` 的纯显示规则高亮、2 秒定时刷新与不留本地存档约束。本地角色多轮实测确认 `Local` 模式战斗区不产生服务器 `RunPlan`；在线非空 `RunPlan` 实机字段列为首采补验项并内置核对统计。
  - `docs/m12b-spike.md`：角色等级与 `CurrentXP`（`ObscuredInt`/`ObscuredLong`）解码与 `cit`/`gek` 等价升级经验公式重算、计划怪 `PlannedXP` 直接入账与非计划怪 float32 连乘公式（`XPGain` 汇总外部只读限制）、前置完成键集合的签名/调用关系识别与难度键格式、地图原生资产名免 `Object.GetName` 的 SSO 只读提取与自洽定位（81/81 实机命中）、入场材料字典 vs 格子求和口径与 `WorldDifficultyMask` 过滤、可选游戏处置日志结构与 1000 条上限/纯文本限制、全容器基线 + `uid` 首见集合的累计掉落去重建模与 `<数据目录>\runtime\map_efficiency.json` 校准存储口径。
  - 新增纯只读示例 `crates/deskrawl-game/examples/m12_probe.rs`：只以 `0x1010`（`PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`）打开进程并核对游戏路径，不写内存、不调用游戏函数、不模拟输入、不修改存档、不联网。

- **M11b-3 剩余步骤（分区配置、预演/批量执行、备份回执与“仓库”页）**：
  - settings 文档（schema 1）新增 `storage.zones`（六类物品 → 目标页，默认全为第 0 页），支持乐观并发 `expected_revision` 与区块重置 `storage`。
  - 新接口：`GET /api/v1/storage`、`PUT /api/v1/storage/zones`、`POST /api/v1/storage/transfer/preview`（调用 `plan_transfer`，含 `plan_hash`）、`POST /api/v1/storage/transfer/execute`（确认与哈希门禁 → 首次单步限制 `first_transfer_single` → 完整存档目录备份（失败即 `cancelled`）→ 单任务内逐条复用单步 `MoveSlot` 与读回核对 → 任一步异常立即停止 → 写 `storage_transfer` 回执与 `receipt` 事件；满页剩余返回 `paused` 并提示暂停等待）与 `GET /api/v1/storage/receipts`；错误码新增 `first_transfer_single`（400）。`GameBackend` 新增只读 `storage_state()`。
  - 前端新增“仓库”页（页卡片、分区下拉、拖拽确认、源格选择与锁定过滤、预演对比、确认执行与回执详情/列表），全局回执页支持展示 `storage_transfer` 回执；`api.js` 新增 `put`。
  - 边界保护：不可堆叠源格若格内 `count > 1`（如实机符文静态 `max_stack=1` 而格内 `count=2`），在计划阶段直接返回 `400 invalid_request`（避免整格计划与单步每次 1 件限制冲突导致中途 `partial`），仅检查所选源格不影响目标容器已有此类格子。
  - 测试：新增 `tests/storage_transfer.rs` 11 项与 `web-tests/storage.test.mjs` 7 项（node 测试累计 70 项通过）。单人角色 `M11aProbe` 实机批量验收通过：首次多步 `400 first_transfer_single` 未搬运、首次单步批量成功并落完整备份与回执、成功后两步取出（含合并）与两步按分区存入均 `ok` 且逐步读回一致、未解锁分区运行期 400 拒绝；验收后夹具精确复原，游戏进程正常响应（详见 `docs/m11b-spec.md` 第 5.3 节）。
- **M11b-3 第一步（宿主接入 `MoveSlot`）**：
  - `deskrawl-app`：新模块 `app/storage.rs`（`StorageMoveSpec`、`App::storage_move`）经执行器客户端投递 `Arm`（携带 `moves`）与 `MoveSlot`：前置检查（存档状态、在线角色、执行器就绪、`moves`、拖拽确认、鼠标左键、执行前快照与单步校验）→ `Arm` 后只读复核 → 投递 `MoveSlot`（`expected_signature = 0`）→ 始终 `Unload` → 读回快照核对（变化格按物品/数量/实例比较、其余格完全一致；`no_op` 要求未变化；不一致报告 `mismatch`）并刷新缓存快照；日志类别 `storage`、事件 `move`。新接口 `POST /api/v1/storage/move`（`docs/api.md` 第 15 节）；集成测试 `tests/storage.rs` 15 项与 `FakeBackend` 槽位覆盖/搬运模拟。
  - 实机验证（单人角色 `M11aProbe`，真实执行器组件 0.2.0）：`storage-to-inventory 6→0 ×1`、`inventory-to-storage 0→6 ×1`、`storage-to-storage 6→7 ×1` 与 `7→6 ×1` 全部 `outcome = ok` 且读回 `verified.state = ok`，夹具复原；撤销拖拽确认后返回 `refused` 且未打开会话。
- **M11b-2b（执行器单件搬运命令）**：
  - `deskrawl-exec-proto`：协议版本 2；新增 `MoveSlot` 命令（方向编码 1–3 与源格/目标格/数量参数，数量 0 与非法方向拒绝，非搬运命令的参数区必须为 0）；导出 `MoveDirection` 与搬运参数区布局常量；编解码测试补齐。
  - `deskrawl-executor`：`Arm` 逐条核对可选 `moves`（`MoveCheckError` / `ArmCheckError::Move`），`Probe` 重新核对；新增 `ReturnKind::Bool` / `Value::Bool`（`sys` 拆箱 1 字节布尔）；`MoveSlot` 处理沿用保存忙、游戏状态、线程与摘要检查，按方向调用 `gku`/`gkv`/`gkm` 并映射结果（`Boolean` true→Ok、false→NoOp，`Void`→Ok，托管异常→Failed）；钩子消息名升至 `deskrawl_auto.executor.v2`；新增 `tests/move_slot.rs`（7 项）。
  - 真实游戏 `write_probe entries` 识别出的 `actions.json`（含 `moves`）通过协议校验。
  - 实机单件验收（`crates/deskrawl-app/examples/move_acceptance.rs` + 单人存档夹具）：三个方向各一步（`gkv` 仓库→背包 5 件、`gku` 背包→仓库合并 5 件、`gkm` 仓库→仓库拆分 3 件）全部 `Arm`/`MoveSlot` 成功，快照差分与预期一致；`Unload` 后模块移除、游戏正常。验收同时发现应用侧钩子消息名仍为 `v1`（与协议 v2 组件不匹配导致首次 `NotClaimed`），已将 `deskrawl-app/src/sys.rs` 的 `EXECUTOR_HOOK_MESSAGE` 同步为 `v2`。
- **M11b-2a（搬运条目模型与识别）**：
  - `deskrawl-exec-proto`：`actions.json`（`schema` 仍为 1）新增可选 `moves` 数组（`MoveKey`：`move_inventory_to_storage` / `move_storage_to_inventory` / `move_storage_to_storage`，前两个返回 `System.Boolean`、仓库内搬运返回 `System.Void`），`validate_moves` 校验条目（3 个 `System.Int32` 参数、实例方法、接收对象必填），`ActionsFile::move_entry` 查询，`ArmPayload` 原样携带可选 `moves`；旧文件不含 `moves` 仍合法；6 项集成测试。
  - `deskrawl-game`：执行器条目生成新增三条搬运入口的结构识别（`Storage` 上三参数实例方法且调用 `InventorySlot.fts` 与仓库变化通知；按通知是否转调同类方法区分仓库内搬运，按是否调用页解锁判定区分背包↔仓库方向），输出到 `actions.json` 的 `moves`；真实游戏文件复核 `write_probe entries` 识别出三条入口。
- **M11b（第 1 轮：仓库页只读与搬运计划）**：预研 `docs/m11b-spike.md`、规范 `docs/m11b-spec.md`：
  - `deskrawl-game`：新增 `storage` 模块与 `GameConnection::storage_state`：读取 `Storage` 选中页与 400 个格位（按 50 格分 8 页）并统计逐页占用；页解锁按第 0 页恒开、第 1–3 页读玩家对象上的解锁页数、第 4 页与第 5–7 页读存档系统两项 `LocalDlcEntitlement` 权益（在线角色或读取失败按未解锁并记 `issues`）；新增只读示例 `storage_live`。预研同时反汇编确认了仓库原生单件/按数量/批量搬运入口（`gkn`/`gkr`/`gks`/`gkt`/`gku`/`gkv`/`gkm`/`gko`/`gkp`/`gkx`）与锁定跳过规则，并用单人存档夹具复核分页占用与 DLC 页解锁。
  - `deskrawl-core`：新增 `transfer` 模块（`SlotCategory` 按物品类型分类、`SlotItem`、`PageInfo`、`PlanRequest`、`plan_transfer`）：背包→仓库（按类别分区）、仓库→背包、仓库→仓库重分区的格到格搬运计划；同定义堆叠优先合并到目标页已有堆叠再放空格，只使用已解锁的分区页，满页剩余写回 `leftovers` 不借用其它页，重分区不使用已选源格作目标；14 项集成测试。
- **M11a**：角色已穿戴装备只读与换装参考战力、仆从装备归属与规则复制（`docs/m11a-spec.md`，依据 `docs/m11a-spike.md`）：
  - `deskrawl-game`：`ObscuredInt` / `ObscuredLong` / `ObscuredDouble` 解码与完整性校验；`character` 模块读取 `EquipmentManager` 13 槽（`AllSlots` 与两个 `EquipSlotId` 键字典、uid → 物品注册表实例与词条）、当前 `HeroData` 的 `Class`/`PrimaryStat` 与 `PlayerData` 的 `Level`/生命/法力；新增 `GameConnection::character_equipment` 与只读示例 `character_live`。
  - `deskrawl-core`：规则筛选新增可选 `filter.equip_owner`（`character` / `minion` / 省略不限；按物品部位 `Minion` 判定，编译要求目录含 `Minion`，判定为 `Subject::EquipOwner`）；新增 `power` 模块（按属性常量名权重的换装参考战力 `score_affixes` / `compare_affixes`，百分比按百分点折算，未列出属性计入 `uncounted`，仅为参考、不模拟特殊装备效果）。
  - `deskrawl-app`：`GET /api/v1/character`（角色基础信息、13 槽已穿戴装备、背包/仓库候选装备的参考战力对比，双戒指槽分别比较，附仅供参考说明）；`POST /api/v1/rules/copy`（按装备复制规则：新 id `-copy` 递增、限定部位与归属、校验可达性、日志 `rule_copied`）。
  - 前端：新增“角色”页（槽位卡片、详情、词条、候选装备参考分与一键复制规则）；规则编辑器新增“装备归属”筛选并显示在规则摘要；前端逻辑测试补充装备归属与参考分格式化。
- M11a 只读预研（`docs/m11a-spike.md`）：从 metadata 与只读内存确认角色已穿戴槽位（`EquipmentManager` 的 13 槽与两个 `EquipSlotId` 键字典、uid→物品注册表实例）、当前英雄职业与基础属性（`GameManager`/`HeroData`/`PlayerData`/`Player`/`Character`）、仆从定义与进度（`SlaveManager`，`pcs` 的 `Rein_*` 为解锁消耗品而非装备）以及仆从装备标识（`EquipSlotType.Minion`）与 `StatModifier` 词条结构；补充 `ObscuredInt`/`ObscuredLong`/`ObscuredDouble` 的解码与校验（反汇编确认）；新增只读探针 `crates/deskrawl-game/examples/character_probe.rs`（`--items <EquipSlotType>` 可列出某部位的全部物品定义）；并用单人测试角色夹具复核了双戒指槽（Ring1/Ring2）与 Minion 槽真装备实例的读取与词条解码（见 `m11a-spike.md` 2.4 节）。

## [0.2.0] - 2026-12-25

### Added

- **M10a**：预研记录 `docs/m10a-spike.md` 与 `docs/game-types.md`；`deskrawl-core` 新增 `ItemCategory` 非装备细分类、`rarity_colors` 与 `item_categories`；`deskrawl-game` 支持 Unity 6000.3 `Sprite`/`Texture2D`（RGBA32、DXT1、DXT5）运行时提取为 PNG（≤128×128，按来源指纹缓存在 `<数据目录>\runtime\item-icons\`）、`GraphicsConfig` 品质配色读取与目录缓存 schema 5；新增 `GET /api/v1/catalog/icon/{asset}`（严格校验资源名、拒绝路径穿越、令牌校验）；前端支持网格/详情图标（`data:` URL + 占位回退）、品类筛选与 Constructable Stylesheets 运行时配色。
- **M10b**：`deskrawl-managed` 新增不可关闭的高阶物品硬保护（神圣/黑雾装备、宏伟/套装符文、金条、传说缰绳与读取不完整物品在出售/分解时强制保留且不阻碍存入）与 `ExecutingBulk` 前复核；支持托管运行中热更新设置与规则（原子落盘、不打断在途动作、核验完成后无缝切换并保留轮次与统计）；前端托管页展示硬保护数量并解除运行中禁用编辑。
- **M10c**：`deskrawl-steam` 新增 `g_rgWalletInfo` 真实钱包币种、动态发行商费率/最低手续费/货币步长核验（未核验或非法费率拒绝出售）及可选游戏账号一致性核对；`deskrawl-app` 新增 `POST /api/v1/game/launch`、`POST /api/v1/game/close`（`WM_CLOSE`，保存中拒绝）、`POST /api/v1/settings/clear-cache`（仅清内置 WebView2 磁盘缓存，不动凭证与用户数据）与每 2 秒内存缓存刷新的托盘状态摘要；前端顶部栏增加游戏启停按钮、设置页增加清理缓存按钮、Steam 页展示真实钱包与账号一致性提示。
- M0 规范：架构、本机 API、GAP、隐私、洁净室流程与决策记录。
- Cargo workspace（Rust 2024、resolver 3）、工具链固定、rustfmt/clippy 配置与禁止 `unwrap`/`expect`/`panic` 的 lint。
- 社区文件：双许可证（MIT OR Apache-2.0）、README、贡献指南（DCO、Conventional Commits）、行为准则、安全策略、NOTICE、issue 与 PR 模板。
- GitHub Actions：格式、clippy、测试、release 构建、`cargo deny` 与 DCO 检查；`deny.toml`。
- `deskrawl-http`：只绑定 `127.0.0.1` 的本机 HTTP 服务；按顺序执行的 Host、Origin、令牌、请求体大小与 JSON 校验；统一安全响应头与错误格式；内嵌首页与静态资源；`GET /api/v1/ping`、`POST /api/v1/shutdown`；单实例探测函数 `probe`。
- 覆盖 `docs/api.md` 第 3–8 节每条规则的单元与集成测试；手动验收用的 `serve` 示例。
- `deskrawl-store`（M2）：数据目录按命令行参数、`DESKRAWL_AUTO_DATA_DIR`、`FOLDERID_LocalAppData` 顺序解析并创建目录结构；以共享模式 0 持有 `.lock` 的单写者锁。
- `deskrawl-store`：固定文档 `settings`/`rules`/`managed`（JSON）与 `trust`（TOML）的读取与原子写（同目录临时文件、`sync_all`、`MoveFileExW` 替换）；损坏文件原样保留并报告可用备份；`schema` 过新时拒绝写入。
- `deskrawl-store`：替换前逐字节备份、与最新备份去重、从不自动删除；备份列表、占用统计与带 ID 校验的恢复；可注入的逐版本迁移表。
- `deskrawl-store`：按 UTC 日期分文件的 JSONL 操作日志，敏感字段递归脱敏，支持按分类、文本、时间上界与条数查询并跳过损坏行。
- `deskrawl-game`（M3a，只读文件、不打开游戏进程）：经注册表与 `libraryfolders.vdf` 定位 Steam 游戏安装；带边界检查的 PE32+ 解析（节、RVA/VA 换算、导出、导入、`.pdata`）。
- `deskrawl-game`：IL2CPP metadata v39 解析（变长索引宽度、各节记录长度校验、常量解码），在 `GameAssembly.dll` 中唯一定位 `Il2CppMetadataRegistration` 取得字段偏移与类型大小，并对全部类型做偏移自检。
- `deskrawl-game`：按字段结构与引用关系识别 8 个逻辑类型（`docs/game-types.md`）；`generate_layouts` 输出 `layouts.json`/`enums.json` 所需数据，并对两个游戏文件流式计算 SHA-256（前后核对大小与修改时间）。
- `deskrawl-game` 的 `dump` 示例，以及仅在设置 `DESKRAWL_GAME_DIR` 时运行的真实文件集成测试。
- `deskrawl-game`（M3b，只读读取运行中的游戏）：按映像名查找游戏进程，只以 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION` 打开；经 PEB 加载器链表列出模块；核对进程与 `GameAssembly.dll` 位于安装目录内，且内存中的 PE 头与磁盘文件一致；`MemoryReader` trait 及 Win32 实现。
- `deskrawl-game`：用 iced-x86 反汇编 IL2CPP 导出函数推导运行时结构偏移；由类型信息引用槽或对象类指针定位逻辑类型的运行时类，并与 M3a 逐项核对（类名、token、实例大小、字段名、所属类与偏移），不一致时中止。
- `deskrawl-game`：`ObscuredFloat` 词条数值的解码与完整性校验（推导过程见 `docs/game-types.md`）。
- `deskrawl-game`：第 3.3 节结构的背包与仓库快照：读后逐段比对原始字节，变化时最多重试 3 次，否则报 `SnapshotChanged`；单格失败只记入该格子。
- `deskrawl-game` 的 `snapshot`、`compare_reference`、`obscured_analysis` 示例；模拟内存单元测试，以及仅在 `DESKRAWL_GAME_LIVE=1` 时运行的实机集成测试。
- `deskrawl-game`：`steam_build_id` 从 Steam 应用清单（`appmanifest_*.acf`）读取游戏的 build ID。
- `deskrawl-adapt`（M4）：GAP v1 容器检查（条目名、目录与符号链接、`..` 路径、重复条目、压缩方式、声明与实际大小、各项上限），zip 与包目录两种形式校验完全相同；确定性打包（固定条目顺序、1980-01-01 时间戳与权限）。
- `deskrawl-adapt`：检测重复键的严格 JSON 解析、RFC 8785（JCS）规范化（含 ECMAScript 数字格式）、manifest 字段约束与未知字段拒绝；Ed25519 签名（域前缀、strict 验签、拒绝弱公钥）、base64 种子私钥文件（拒绝覆盖）与 TOML 信任库（内置默认信任项为空列表）。
- `deskrawl-adapt`：第 6 节第 1–6 步加载校验，逐步记录通过/跳过/失败，失败时错误指明步骤；第 7 步以 `check_runtime` 接口供连接游戏的调用方使用；数据只保存在内存中。
- `deskrawl-adapt`：`file:`、`dir:`、`https://` 来源；HTTPS 使用 reqwest + rustls（ring 与系统证书验证），只接受 HTTPS、禁止跳转、响应不超过 16 MiB、超时 30 秒、仅发送 `deskrawl_auto/<版本>` User-Agent，只在调用方显式请求时联网。
- `deskrawl-adapt`：调用 `deskrawl-game` 布局生成并推导 `statics.json` 的本机生成（未签名目录，或只在内存中使用的本机适配数据）。
- `deskrawl-adapt-cli`：`deskrawl-adapt` 命令行工具，提供 `keygen`、`generate`、`pack`、`sign`、`verify`、`inspect`、`diff`、`trust list|add|remove`，退出码 0/1/2/3；默认信任库位于数据目录，经 `deskrawl-store` 加锁、备份并原子写入。
- GAP 全流程、确定性打包、第 10.4 节逐项篡改、随机字节与随机变异（各数千次）测试；设置 `DESKRAWL_GAME_DIR` 时从真实游戏目录生成，否则使用合成夹具。
- `deskrawl-core`（M5a，纯计算、无 I/O）：物品与快照模型；按常量名查询的枚举目录 `EnumCatalog`（职业按位标志解析）。
- `deskrawl-core`：规则文档（schema 1）逐字段解析与校验，错误为简体中文并带 JSON 路径，一次返回全部错误，拒绝未知字段，数值按 `f32` 舍入；精确的可达性校验 `max_hits`（与暴力枚举一致）与 `observed_capacity`。
- `deskrawl-core`：规则编译（名称无法解析的规则标记为无效，任一已启用规则无效时 `write_allowed()` 为 `false`）；带逐项解释的三值判定（数据缺失只会得到 `Unknown`）；按文档顺序的规则组合；预览计算与附常量名的 JSON 序列化。
- `deskrawl-core` 的规则文档正反例、可达性暴力枚举对比、三值判定与组合的属性测试（各数千组），以及虚构夹具的完整预览输出测试。
- `deskrawl-game`：从 metadata 按快照字段的声明类型构建 6 个枚举的目录（`GameConnection::catalog`）；快照到 `deskrawl_core::Snapshot` 的转换（快照 JSON 格式不变）；`snapshot` 示例新增 `--rules` 预览摘要与 `--preview-out`。
- M5b 物品目录预研（`docs/catalog-spike.md`）：`deskrawl-game` 新增 Unity SerializedFile（格式 22）只读解析 `assets`，以及从资源文件构建物品资源名与本地化文本目录的原型 `item_catalog`（运行时构建，不入库）；`catalog_probe` 示例统计文件路线与内存路线的覆盖情况。
- `deskrawl-core`（M5b）：物品目录 `ItemCatalog`（各语言的物品显示名与属性名、来源指纹；默认语言依次为简体中文、`English`、第一列）与 `LocalizedText`；`ItemDef.asset`；纯函数 `label_preview` 为预览附加格子 `name` 与词条 `stat_label`。不附加时输出与 M5a 完全相同，判定从不读取名称。
- `deskrawl-game`（M5b，`docs/catalog-spec.md`）：由 metadata 推导已裁剪类型树的脚本序列化布局（`script_layout`）；从资源文件建立物品目录，按反汇编确认的游戏规则组合解锁物品与远古物品的显示名（规则与证据见 `docs/game-types.md`）。
- `deskrawl-game`：物品目录缓存（JSON，`"schema": 1`，调用方给出路径，同目录临时文件后替换）；来源指纹为参与文件的相对路径、大小与修改时间，`global-metadata.dat` 的 SHA-256 与 Steam build ID；缓存损坏、版本不符或指纹不符时静默重建。
- `deskrawl-game`：按结构识别辅助类型存档系统与本地化管理器（不属于 GAP 逻辑键，失败不影响连接）；快照的物品定义新增 `asset`，由存档系统字典在一致性比对的同一遍中反查，字典为空时记一条快照级问题并省略全部 `asset`；`GameConnection::item_catalog`（资源文件缺少本地化表时回退到内存中的本地化管理器）与 `read_localization`。
- `snapshot` 示例的 `--rules` 摘要显示默认语言的物品名与词条名，新增 `--catalog-cache`；`display_name_analysis` 示例；`catalog_probe` 的内存路线改用 `GameConnection`。实机测试核对每个有物品的格子都有目录中的资源名，并与内存本地化表逐语言比对。
- `deskrawl-adapt-cli`（M6a）：`release-sign` 与 `release-verify`，为发布包的 `SHA256SUMS` 生成与校验 Ed25519 签名。
- `deskrawl-http`：`BoundServer::with_api` 挂载业务路由，复用同一套安全检查；`error_response` 与 `json_value_response` 供业务端点构造统一格式的响应。
- `deskrawl-game`：`GameConnection::layouts`，供适配包第 7 步核对运行时布局。
- `deskrawl-app`（M6a）：应用状态与 `app-spec.md` 第 3 节全部接口：状态与 SSE 事件、连接/断开/刷新/快照、枚举与物品目录、规则的保存/删除/排序/导入/导出/预览（`expected_revision` 防覆盖）、适配包校验与加载、信任库、定时刷新、settings、操作日志查询、窗口激活。游戏访问经 `GameBackend` trait，测试使用虚构数据的替身。
- `deskrawl_auto` 可执行文件：`--port`、`--data-dir`、`--game-dir`、`--no-window`、`--offline`；以数据目录锁与命名事件实现单实例（第二个实例激活窗口后以 0 退出）；端口被占用时给出中文说明；tao + wry（WebView2）窗口只允许导航到本机服务，记住位置与大小，缺少 WebView2 运行时时提示官方下载页；原创窗口图标。
- 错误码 `rule_invalid`、`conflict`、`not_connected`，以及错误响应的 `detail`、`errors` 字段（`docs/api.md` 第 5 节）。
- 物品目录新增品质、物品类型与装备部位的显示名（`ItemCatalog.enum_labels`，本地化键前缀由数据推导，缓存 schema 升为 2）；标注后的预览为这三类枚举附加 `label`，`GET /api/v1/catalog` 同步提供。
- `POST /api/v1/rules/capacity`：整体替换词条容量并对现有规则重新校验可达性，操作日志记为“修改词条容量”。
- 原创前端（M6b，原生 JS 与 CSS，无构建链与 npm 依赖，内嵌进二进制）：背包与仓库网格（品质颜色与文字、等级、锁定、判定徽标、方向键导航、按判定/品质/名称筛选）与物品详情（词条与逐条规则解释）；规则列表（排序、启用开关、有效性）与编辑器（枚举选项来自物品目录、`≥`/`≤`/区间条件、命中数量步进器、逐条显示带路径的校验错误、草稿预览、导入导出）与词条容量编辑；适配来源、校验步骤与信任库管理（添加需二次确认）；日志分类、搜索与分页；设置、打开数据目录与按区块重置。事件经带令牌的 `fetch` 流读取，断线后指数退避重连（最长 30 秒）；会话失效时整页提示；浅色与深色主题；严格 CSP 下不使用内联脚本、内联样式或 `innerHTML`。
- 前端纯函数的 `node:test` 测试（虚构数据），CI 新增对应任务。
- 发布脚本 `scripts/package-release.ps1`（PowerShell 5 兼容）：要求干净工作区，运行全部质量门槛后构建、组装 `dist/deskrawl_auto-<版本>-windows-x64/`，由 `cargo metadata` 生成 `THIRD_PARTY_LICENSES.md`（依赖列表与许可证全文），打成条目顺序与时间固定的 zip 并写出 `SHA256SUMS`；不签名。发布与校验流程见 `docs/release.md`。
- M7 写操作预研（`docs/write-spike.md`）：`Missing` 格子的成因与快照规范修改建议、锁定字段与两种写入方案的比较、存档位置与保存时机、移动机制，以及 M7 设计建议；只读探针示例 `write_probe`（静态反汇编检索与实机只读观察）。
- M7 锁定与解锁（`docs/write-spec.md`）：
  - `deskrawl-store`：写入前的游戏存档备份（先复制到临时目录并逐文件计算 SHA-256，完成后改名；失败不留半成品），以及 `logs/receipts/<id>.json` 回执文件的写入、分页列表与读取（`store-spec.md` 第 9、10 节）。
  - `deskrawl-game`：锁定写入的窄接口（`game-spec.md` 第 6 节）：存档系统状态（角色模式、是否在游戏中、是否正在保存、待保存标志）、格子锁定字节与身份、写前比对后写入单个字节并读回（不符时写回原值）、置待保存标志、推出存档目录。写入只临时打开写句柄，用完即关；常驻连接保持只读。
  - `deskrawl-app`：`dry_run`、`test`、`apply` 三种模式；每批最多 50 项、第一次 `apply` 只允许一项、中途失败其余项跳过；逐项前置检查、写入前备份、回执与 `writes` 分类日志；最多 90 秒的持久化观察。新接口 `POST /api/v1/inventory/lock`、`/inventory/unlock`、`/rules/apply`，`GET /api/v1/receipts`、`/receipts/{id}`；新错误码 `online_character`、`stale_snapshot`、`write_failed`、`first_apply_single`；state 的 `write_allowed` 改为实际值并附 `write_blockers`；SSE `receipt` 事件；快照格子附 `uid_digest`（`api.md` 第 10 节）。
  - 设置 `writes.allow_online`（默认关闭，开启需请求中确认并记日志）。
  - 前端：背包页顶部的写入阻止原因与格子详情中的锁定/解锁按钮，规则页的“执行锁定计划”，新的回执页，设置页的在线写入开关（风险说明与二次确认）；均为先预演、确认后再应用。
- M9a 更新、托盘与老板键（`docs/m9-spec.md` 第 1、2 节）：
  - `deskrawl-updater`：检查 GitHub 最新正式版本（语义化版本比较，忽略草稿与预发布版，三个资产缺一即不可安装）；只用 HTTPS，下载与重定向只允许 GitHub 发布资产主机（最多 5 次），单个资产不超过 64 MiB，总超时 120 秒；以内置发布公钥验证 `SHA256SUMS.sig`、核对 zip 的 SHA-256、逐条目检查后解压；逐文件改名安装（`.old-<版本>`），失败时按相反顺序恢复；以相同参数重新启动，下次启动时清理遗留文件。离线或未配置仓库时不发出任何请求。校验流程见 `docs/release.md` 第 5 节。
  - 发布签名的实现从 `deskrawl-adapt` 移到 `deskrawl-updater`，`release-sign`/`release-verify` 与应用内更新共用。
  - `deskrawl-app`：`GET /api/v1/update`、`POST /api/v1/update/check`、`POST /api/v1/update/install`（需 `{saved:true}`）与 `POST /api/v1/window/hotkey-capture`；新错误码 `no_update`；SSE `update` 事件；state 新增 `update` 与 `shell`（托盘与老板键的状态）；设置 `update.repository`（默认空）、`update.auto_check`（默认关闭）、`window.close_to_tray`（默认关闭）、`hotkeys.toggle_window`（默认不注册）。
  - 窗口模式：托盘图标与菜单（显示/隐藏窗口、连接游戏、断开、刷新快照、退出），关闭窗口时可隐藏到托盘，老板键切换窗口显示（被占用时在状态中报告，不影响启动）。`--no-window` 模式不创建托盘、不注册热键。
  - 前端：设置页的更新卡片（状态、检查、确认后安装并重新启动）、窗口与托盘选项（关闭到托盘、老板键录制与清除、托盘与热键状态）与更新设置；日志新增“更新”“托盘与热键”分类。
- M9b Steam 公开行情预研（`docs/steam-spike.md`）：规范指定的物品定义映射接口需要密钥，社区市场接口在本机持续限流，因此只交付预研结论与游戏侧的编号读取，行情功能待维护者决定路线（P-008）：
  - `deskrawl-game`：`steam_app_id` 从应用清单读取 AppID（`installdir` 与目录名一致、`appid` 与文件名一致，否则不猜测）；物品目录新增 `steam_item_defs`（`SteamItemDefId`、`BlackMistSteamItemDefId`、`SteamRetired`，缓存 schema 升为 3）；序列化布局新增“不透明数组”（元素形状无法推导、元素数为 0 时可越过）；`steam_probe` 探针（文件路线与内存路线逐项核对）。
  - `deskrawl-core`：`SteamItemDefs` 与 `ItemCatalog::steam_item_def`（黑雾物品只取黑雾编号，不回退）。
- M8 托管模式预研（`docs/managed-spike.md`）：游戏自带自动重跑与马车自动处理，批量分解、出售、存入都跳过锁定物品；推荐“原生循环 + 规则锁定 + 人工批量步骤”，执行器推迟（P-009、P-010）。`write_probe` 新增 `disasm`、`calls` 子命令；新增只读探针 `state_probe`。
- M8 托管模式（`docs/managed-spec.md`）：读取状态、用规则判定背包、锁定要保留的物品，再提示用户在游戏中亲自按一次批量按钮（全部分解、全部出售或全部存入），随后读回核验；不模拟输入、不调用游戏函数、不改注册表或游戏设置：
  - `deskrawl-game`：只读的游戏状态接口（`GameStatus`：游戏状态、区域、保存中、自动处理设置等）。
  - `deskrawl-store`：`managed-<轮次 ID>` 轮次回执的写入、列表与读取（与 M7 回执分开列出）；托管状态的保存不生成文档备份（`save_managed_as`）。
  - `deskrawl-managed`（新 crate）：设置与 `managed` 文档（schema 1）、计划（规则命中或未知的物品视为保留，只锁定会被批量操作触及的物品）、状态机（检查、等待时机、计划、锁定、等待用户、核验、暂停、回滚、停止）、轮次回执、`ManagedBackend` trait 与模拟后端；每轮最多锁定 50 件、本数据目录第一次锁定只锁 1 件、等待用户超时（默认 10 分钟，1–60）后暂停、任何一件托管锁定的物品丢失即严重停止、轮数与运行时间上限；重启后运行中或暂停的状态恢复为暂停。模拟后端覆盖每个步骤 × 16 种故障的注入测试。
  - `deskrawl-app`：后台驱动任务；锁定沿用 M7 写入流程（每件一份 `source: managed` 的回执，同一轮共用一次存档备份），在线角色未允许或写入不可用时不写入并暂停，计划摘要以“若允许，将锁定 N 件”开头。新接口 `GET/POST /api/v1/managed`、`POST /api/v1/managed/run|pause|stop|reset`（`stop` 可带 `rollback`，只在提交点之前解锁托管加的锁）；state 新增 `managed`；SSE `managed` 事件；日志类别 `managed`（`api.md` 第 12 节）。
  - 前端：新的“托管”页（状态与控制、设置、只读预览、最近的轮次）；日志新增“托管”分类。
- M9c Steam 会话功能（`docs/steam-spec.md`，解决 P-008；真实验收见 P-002）：
  - `deskrawl-core`：`market` 模块，社区市场费用换算（每项费用 `max(1, floor(卖家实得 × 费率))`，由买家价反推最大卖家实得），带属性测试。
  - `deskrawl-store`：DPAPI 加密文档 `SecretDocument::SteamSession`（`config\steam-session.bin`，固定附加熵，原子写、不备份）；`runtime\steam-webview\` 的清理；日志脱敏新增 `steamLoginSecure`、`sessionid`、`steamid`、`steam_id`。
  - `deskrawl-steam`（新 crate）：会话与 SteamID 解析、库存（最多 10 页）、行情（不带 Cookie）、上架、挂单与撤单；只访问 `steamcommunity.com`，拒绝跨主机或非 HTTPS 重定向，请求间隔至少 3 秒，429 后退避 60 秒；本机 HTTPS 模拟服务器测试。
  - `deskrawl-app`：`GET /api/v1/steam/state`、`POST /steam/login|logout`、`GET /steam/inventory`、`POST /market/quotes`、`GET/POST /market/settings`、`POST /auction/preview|start|cancel`、`GET /auction/state`（`api.md` 第 13 节）；出售与撤单回执（`source: steam`）、首次出售只允许 1 件；新错误码 `steam_login_required`、`steam_not_ready`、`stale_preview`、`steam_failed`、`steam_rate_limited`；SSE `steam` 事件；设置 `market`（货币 23、Steam 手续费 0.05、游戏手续费 0.10）。离线或关闭网络时不发任何 Steam 请求。
  - 窗口模式：独立的 Steam 登录窗口（官方登录页、独立 WebView2 数据目录、导航白名单、禁止新窗口），登录后自动读取两个会话 Cookie 并关闭。
  - 前端：新的“Steam”页（账号状态、库存筛选、行情、出售预览与二次确认、“最低价减 1”、挂单与撤单、市场设置）；背包详情新增“在 Steam 中查看行情”；回执页显示出售与撤单回执。
- M8c-1 `deskrawl-exec-proto`（新 crate，`docs/executor-spec.md` 第 3 节）：进程内执行器的 4096 字节共享内存布局编解码（解码对任意输入不 panic）、命令与带原因的响应、宿主与组件的纯函数状态转换（序号只增不回绕、撤销与重复投递不执行）、背包摘要、`actions.json` 模型与校验、`Arm` 载荷。
- M8c-5 `deskrawl-managed` 自动执行（`docs/executor-spec.md` 第 6 节、`docs/managed-spec.md` 第 4 节）：设置 `auto_execute`（默认关闭，旧文档按关闭读入）；`ManagedBackend` 新增带默认实现的 `executor_status`、`perform`、`drag_confirmed`、`writes_allow_online`、`bulk_applied_before`；提交点之后条件全部满足时进入新状态 `ExecutingBulk`，否则留在 `AwaitingUser` 并写明原因；首次成功前只允许全部存入；`not_started` 暂停（连续 3 次停止），`failed`、`refused`、`unknown` 与调用出错停止，`unknown` 的回执要求用户检查游戏；核验对照执行器返回的件数，不一致只记警告；轮次回执记录每次执行与执行回执编号；模拟后端按批量方法的逐件规则建模，并对每一步 × 每类失败穷举注入。
- M8c-3 执行器入口识别（`docs/executor-spec.md` 第 5 节）：`deskrawl-game` 新增库模块 `executor_entries`（由 `write_probe entries` 的结构规则迁移而来，规则不变；每条规则必须恰好一个候选，否则报带规则名的错误；代码摘要取磁盘上 GameAssembly.dll 方法入口的固定窗口，窗口内有基址重定位时拒绝）；`deskrawl-adapt generate` 同时输出 `data/actions.json`，识别失败时不输出并在输出中说明原因，退出码仍为 0；`pack`/`verify`/`inspect`/`diff` 把它作为可选 data 文件，`verify` 对其执行完整的 `actions.json` 校验。
- M8c-2 `deskrawl-executor`（新 crate，cdylib + rlib，`docs/executor-spec.md` 第 4 节）：`WH_GETMESSAGE` 钩子回调（只处理 `PM_REMOVE` 取出的注册消息 `deskrawl_auto.executor.v1`，改为 `WM_NULL` 后处理）、按宿主进程编号打开并缓存共享内存、原子领取与发布、模块级重入保护；`handle_request` 按 proto 状态转换处理 `Arm`（`GameAssembly.dll` 大小与修改时间、类、token、静态性、参数、返回类型、基址加 RVA、入口代码摘要、接收对象静态字段逐项核对）、`Probe`（线程核对：回调线程 = 窗口线程 = 第一次记录的线程，且 `il2cpp_is_vm_thread`、`il2cpp_thread_current` 为真）、三个批量命令（未启用、线程、存档忙、接收对象、背包摘要逐项拒绝，只调用一次、不重试）与 `Unload`；panic 在 FFI 边界被捕获并转成 `Failed/Internal`；IL2CPP 经 trait 抽象，生产实现只用公开导出；宿主侧实机验收示例 `hook_probe`（只有 `probe` 与 `install-uninstall`）。
- M8c-4a 组件自读存档忙标志（`docs/executor-spec.md` 第 7 节、`docs/gap-spec.md` 第 8 节）：
  - `deskrawl-exec-proto`：`actions.json` 与 `Arm` 载荷新增可选的 `reads.save_busy`（类、单例静态字段、布尔字段偏移），未知键、缺键、重复键与越界偏移都拒绝，`schema` 不变。
  - `deskrawl-game`：`generate` 用锁定写入的同一条结构规则输出 `reads.save_busy`，候选不是恰好一个时不输出并说明原因；`actions.json` 的方法签名改用 `il2cpp_type_get_name` 写法（嵌套用 `.`、泛型实参用 `,` 分隔），新增约定夹具测试。
  - `deskrawl-adapt`：`generate` 输出 reads 的生成状态，`verify` 说明是否含 reads，夹具与测试覆盖 reads 的校验。
  - `deskrawl-executor`：`Arm` 核对 reads（类存在、单例静态字段类型是声明类型自身、偏移处是唯一的布尔实例字段、单例非空时可读），缺 reads 拒绝启用；`Probe` 复核时同步刷新；生产实现经 IL2CPP 公开导出读取“忙”字节，单例为空或读取失败都按忙拒绝；`expected_signature` 为 0 时跳过背包摘要比较（D-024，由宿主核对）。
  - `hook_probe` 新增 `arm --actions <actions.json> --adapter-id <包 ID>`：只发送 `Probe` 与 `Arm`，随后卸载并确认模块消失；仍没有发送批量命令的入口。

### Changed

- 工作区发布配置的 `panic` 由 `abort` 改为 `unwind`：进程内执行器必须在 FFI 边界捕获 panic，不能终止游戏（理由见 `docs/architecture.md`）。
- 空字符串 uid 与没有 uid 等价（`InstanceState::None`）；`Missing` 只用于 uid 非空但注册表中查不到的格子（`core-spec.md` 按预研结论修正）。
- 页面不再标注“只读预览”。
