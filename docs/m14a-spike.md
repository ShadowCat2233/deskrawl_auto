# M14a 只读预研记录：宝石/符文/装备合成、神秘商人与成长预设

> 洁净室声明（D-003）：本文只依据本机游戏 `GameAssembly.dll` 与 IL2CPP metadata 的只读反汇编、元数据检查，以及外部公开说明文档（`1.2.6开发说明.md`、`神秘商人接口分析.md`）撰写；未阅读任何外部助手项目的 `.py` / `rust` 源码。文中 VA/token 仅作当次实机版本证据，代码生成规则不硬编码它们。

## 1. 共享内存与执行环境约束

- 进程内组件经 `WH_GETMESSAGE` 钩子在游戏主线程执行（D-022、D-023）。钩子内**严禁阻塞等待网络或协程**，合成采用「发起立即返回 + 宿主非阻塞轮询结果槽」模型。
- 协议 v3 的 32 KiB 共享内存不足以容纳 M13 与 M14 合并后的白名单 JSON；非 `Arm` 命令还要求 `OFF_PAYLOAD` 区恒为 0，不能直接把大查询结果写进载荷区。因此协议升 v4：
  - `SHM_SIZE = 65536`（64 KiB），`PROTOCOL_VERSION = 4`，钩子消息名后缀升 `.v4`。
  - 结果区独立放在共享内存末尾（`OFF_RESULT_LEN` 起共 16 KiB），`PAYLOAD_CAPACITY` 自动收缩为结果区之前的区域（约 47 KiB），两者不重叠。
- `ArmM14` 使用**独立的白名单段 `M14Actions` 与独立组件槽**，不修改 M13 `ManagedActions` 固定的 33 方法 / 9 单例 / 29 字段 / 13 常量布局，保证 M13 离线测试与运行时行为零回归。

## 2. 原生委托桥 ABI（反汇编证据）

反汇编核对以下三个调用点：

1. `SaveSystem::ewo`（`0x180868370`）回调 `Action<Boolean, CubeResult, String>`：
   - `0x18086855e..0x18086857b`：
     `rax=[del+0x28]`；`xor r8d,r8d`；`r10=[del+0x18]`；`xor edx,edx`（或 `dl=1` 表成功）；`r9=String*`；`rcx=[del+0x40]`；`mov [rsp+0x20], rax`（隐藏 `MethodInfo*` 由调用方压栈）；`call r10`。
   - 离线立即成功/失败与在线回调均汇入同一回调约定；`rdi`（委托引用）为 null 时 `ewo` 跳过调用（原生空回调安全）。
2. `CloudClient::bzd`（`0x1806a7120`）回调 `Action<Boolean, AuctionActionResponse, AuctionErrorResponse>`：
   - `0x1806a7548..0x1806a755d`：同样 `r10=[rbx+0x18]`、`rcx=[rbx+0x40]`、`dl`=arg1 bool、`r8`/`r9`=两个对象引用、`[rsp+0x20]` 隐藏参数。
3. `SaveSystem::euu`（`0x18085fae0`）谓词 `Func<String, Boolean>`：
   - `0x18085fcb0..0x18085fcda`：遍历 `Inventory` 单例 `InventorySlot[]`（`[inv+0x38]`），取 `slot.ItemUid`（`[slot+0x20]`）放入 `rdx`，`r8=[del+0x28]`，`rax=[del+0x18]`，`rcx=[del+0x40]`，`call rax`，检查 `al`（`test al,al`）。
   - 谓词为 true 时：`gw::dyl(slot.ItemUid)`（`0x18085fcfc`）与 `InventorySlot::ftr(slot, 0)`（`0x18085fd06`）执行精确格位移除并计数；`euu` 尾部只触发事件委托，**不直接调用 `SaveSystem::eua`**。

由此确认原生委托对象字段偏移：`invoke_impl` = `+0x18`，`method`（隐藏 `MethodInfo*` 来源）= `+0x28`，`method_code`（作为 `rcx` 传给 `invoke_impl`）= `+0x40`。

### 2.1 我们自建委托的字段写入

- 委托 `Il2CppClass*`：从对应宿主方法的回调参数 `Il2CppType*` 经 `il2cpp_method_get_param` + `il2cpp_class_from_type` 取得精确闭合泛型类（无需知道混淆泛型类型名）。`il2cpp_object_new(cls)` 分配对象。
- 写入字段：
  - `method_ptr`（`+0x10`）与 `invoke_impl`（`+0x18`）：写我们的 `extern "C"` 跳板函数地址；
  - `method`（`+0x28`）：写 0（原生 `Action` 直调路径不读它，只把它转发到栈槽）；
  - `method_code`（`+0x40`）：写通道索引编码值（作为 `rcx` 原样传给跳板）。
- GC 保活与卸载安全：
  - 用 `il2cpp_gchandle_new(obj, false)` 创建强引用句柄防 GC 回收；`AsyncClear` / `Unload` / panic 清理时 `il2cpp_gchandle_free` 释放。
  - **DLL 钉住（关键）**：宿主 `ExecSession::close` 在 `Unload` 后会移除钩子并等待组件模块消失。若游戏协程/HTTP 客户端仍持有我们的委托引用，DLL 被 `FreeLibrary` 卸载后迟到回调会跳到已释放代码页。因此在首次创建原生委托时调用 `GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_PIN, 跳板地址, &hmod)` 将本模块钉在进程内，永不因 `Unload` 卸载。跳板首行检查全局 `BRIDGE_ENABLED`（`Unload`/清空时置 false），已失效槽位上的迟到回调立即安全返回（`Action` 直接返回，`Func` 返回 0）。
- 跳板内部**只做纯内存读取与有界拷贝**（不调用任何 IL2CPP 或游戏函数），字段偏移由组件在发起前通过 `il2cpp_field_get_offset` 从 `ArmM14` 已核对字段句柄算出并写入静态槽配置。

## 3. 合成（Cube）原生链路与 DTO

### 3.1 方法（`SaveSystem`，token/VA 为实机证据）

| 方法 | 签名（metadata） | token | VA | 用途 |
| --- | --- | --- | --- | --- |
| `ewf` | `() -> CubeRecipe[]`（实例） | `0x6000f14` | `0x1808672e0` | 返回当前全部实时合成配方 |
| `ewo` | `(String[], Action<Boolean,CubeResult,String>) -> Void`（实例） | `0x6000f1d` | `0x180868370` | 合成统一入口：先 `ewn()` 可用性、`ewp` 输入核验、`ewm` 难度解锁，再按模式离线调 `ewq` 或在线协程 `/cube/transmute`；失败/拒绝通过回调 `(false, null, 错误码)` 返回且不消耗材料 |
| `ewp` | `(String[], CubeRecipe&) -> Boolean` | `0x6000f1e` | `0x180868740` | 输入核验（含 byref，组件不直接调用，由 `ewo` 内部调用） |
| `ewm` | `(CubeRecipe) -> Boolean`（静态） | `0x6000f1b` | — | 难度解锁纯检查（`ewo` 内部调用） |
| `ewa` | `(String) -> Boolean`（静态） | `0x6000f0f` | — | UI 配方可用检查 |
| `euu` | `(Func<String,Boolean>) -> Int32`（实例） | `0x6000eec` | `0x18085fae0` | 按 `slot.ItemUid` 谓词精确移除背包物品（M14b 复用） |
| `eua` | `(Boolean) -> Void`（实例） | `0x6000ed8` | `0x180853120` | 保存存档；传 `false` 时若 `[this+0xca]==0` 立即走保存链，否则置 `[this+0x5c]=1` 延后 |

### 3.2 `String[]` 元素口径确证

`ewp` 遍历 `inputs`（长度 `[arr+0x18]`，首元素 `[arr+0x20]`），闭包对 `Inventory` 背包 `InventorySlot[]` 逐项检查 `slot.ItemUid`（`[slot+0x20]`，`String`）与 `inputs[i]` 相等（`epp` 在 VA `0x180500500`，并排除空槽 `ftp`）。因此 **`ewo` 的 `String[]` 参数就是背包 `InventorySlot.ItemUid` 列表，恰好 9 个放置槽**（原生字符串字面量 `"Cube requires exactly nine placement slots."`）。

### 3.3 DTO 字段（metadata 偏移，字段名未混淆）

`CubeRecipe`：
- `from` String@16、`to` String@24（配方输入/输出稀有度或类别文本标识，供匹配与展示）
- `chance` Single@32（升级概率）、`count` Int32@36（材料数量）、`goldCost` Int32@40（金币花费）
- `refundItem` String@48、`refundFromLevel` Int32@56、`refundStack` Int32@60
- `minItemLevel` Int32@64、`outputAncientItemLevel` Int32@68

`CubeResult`：
- `sequence` Int32@16、`upgraded` Boolean@20、`goldCost` Int32@24
- `inputRarity` String@32、`outputRarity` String@40、`outputInstanceId` String@48、`outputItem` String@56、`refundItem` String@64
- `refundCount` Int32@72、`OutputItemUid` String@80（产出物品的 `ItemUid`）

### 3.4 原生拒绝码字符串

二进制字符串字面量确认：`cube_difficulty_locked`、`cube_input_equipped`、`cube_input_locked`、`cube_input_not_in_inventory`、`cube_insufficient_gold`、`cube_invalid_input(s)`、`cube_item_level_low`、`cube_mixed_rarity`、`cube_no_eligible_output`、`cube_rarity_unsupported`、`cube_rules_changed`、`cube_save_failed`、`cube_unavailable`，以及 `"Cube requires exactly nine placement slots."`、`"Cube profile changed; reload this character"`。

外部文档装备三配方示例：9 远古传说 → 黑雾传说（`minItemLevel` 800 档）、9 黑雾传说 → 神圣、3 同名神圣 → 远古神圣（装备合成以实际 `ewf()` 返回的 `count` / `chance` / `goldCost` / `from` / `to` 为准，不在代码写死 3 或 9 的固定假设——`ewo` 原生要求放置槽位数组，若配方 `count` 非 9 由原生 `ewp` 规则判定；预研确认 `ewo` 字符串含 9 槽要求，装备 3 合 1 配方如同样走 9 槽或独立槽数，运行期由配方 `count` 与原生返回码如实呈现）。后续离线核验若发现 `ewp` 对非 9 槽配方的具体槽数要求，以原生 `ewp` 判定为准并在回执记录。

## 4. 成长预设原生链路

### 4.1 天赋（只加不减）

- `PlayerTalentBook`：自类型静态单例字段 `<ptd>k__BackingField`（静态偏移 0），静态方法 `ghu() -> PlayerTalentBook`（token `0x60013fa`）。
- 剩余天赋点字段：`<pte>k__BackingField` Int32@32（`ghw` 反汇编 `mov eax,[rcx+0x20]; ret` 确证为简单 getter），是 `PlayerTalentBook` 偏移最小的 Int32 实例字段。
- `gib()` / `ptf` 是按方案索引的 `Dictionary<TalentData,Int32>[]`，而**全部天赋节点的权威字典**在 `SaveSystem`：
  - `oyz` `Dictionary<String, TalentData>` @128（`esp(String)` 查询它，`0x18084fba0` 反汇编确认 `TryGetValue([this+0x80], key)`，key 非空检查 + `Dictionary::TryGetValue`）。
- 方法（类 `PlayerTalentBook`）：
  - `gig(TalentData)->Int32`（token `0x6001409`）：类内唯一 `(TalentData)->Int32` 实例方法，查已投入点数。
  - `gij(TalentData)->Boolean`（token `0x600140c`）：可加点纯检查，唯一组合特征为同一 `(TalentData)->Boolean` 实例方法直接调用 `gii`、`gin`（类内唯一静态 `(TalentData, Dictionary<TalentData,Int32>)->Boolean`）、`gim` 与 `gig`。检查剩余点数、等级需求（`[node+0x24]`）、`MaxPoints`（`[node+0x20]`）、前置与互斥组。
  - `gis(TalentData)->Void`（token `0x6001415`）：类内唯一直接调用 `gij` 的 `(TalentData)->Void` 实例方法（`xref` 证实 `gix` 减点/洗点方法不调用 `gij`）。内部先查 `gij` 再字典 +1、剩余点 -1、触发事件。
  - **严禁把 `gix`（减点/洗点）放进任何白名单**。组件额外强制已投入总点数/方案点数上限 70（`gij` 自身已检查剩余点，组件在调用 `gis` 前后读 `gig` 与剩余点字段做回执核验）。
- `TalentData` 字段（字段名未混淆）：`MaxPoints`@32、`LevelRequirement`@36、`Prerequisite` TalentData@40、`ExclusiveGroup` String@48、`IsLockedInDemo` bool@56。组件遍历 `oyz` 时用「对象指针 → key 字符串」映射把 `Prerequisite` 指针对象转成对应 key 一并回传，宿主规划前置链无需混淆名称。

### 4.2 生活技能

- `PlayerLifeSkillBook`：自类型静态字段 `<psr>k__BackingField`（静态偏移 0），静态方法 `ggf()`；`ggh() -> LifeSkillNodeData[]` 静态缓存数组。
- `SaveSystem.ozb` `Dictionary<String, LifeSkillNodeData>` @144（`esn(String)` 查询它，`0x18084fa90`）。
- 方法（类 `PlayerLifeSkillBook`）：
  - `(LifeSkillNodeData)->Int32` 实例方法恰好两个：`ggj`（当前等级）与 `ggo`（下一点金币花费）。结构区分：`ggo` 内部调用 `ggj` 并尾跳 `LifeSkillNodeData::cly(Int32)->Int32`（金币数组取值）；`ggj` 为另一个。
  - `ggq(LifeSkillNodeData)->Boolean`（token `0x60013d7`）：类内唯一直接调用 `PlayerData` 的 `(Int32)->Void` 金币扣除方法（`PlayerData::ggc`）并同时调用 `ggo` 的 `(node)->Boolean` 实例方法。原生扣金币并学习，返回布尔。
  - `ggp(LifeSkillNodeData)->Boolean`（token `0x60013d6`）：非 `ggq` 且调用 `ggo` 的 `(node)->Boolean` 实例方法（纯条件/费用检查，不扣费）。
- `LifeSkillNodeData` 字段：`MaxLevel` Int32@32（类上唯一非静态 Int32 字段）、`GoldCosts` Int32[]@40、`Prerequisite` LifeSkillNodeData@48（类上唯一 `LifeSkillNodeData` 类型字段）、`IsLockedInDemo` bool@56。key 字符串同样由字典枚举回传，写命令经 `esn(key)` 解析目标节点。

## 5. 神秘商人预研结论与边界

- `MerchantUI`（单例静态字段 `<qts>`，`hzp()`）：`qtx` ItemData@192（当前货币物品）。`MerchantUI::Show(String, ItemData[], ItemData)`（`0x18064f1b0`）仅由 `DialogueInteractable::ctl()`（`0x1807d3360`）调用（需商人对话交互上下文与 `GameManager::dty` 前置）。点击购买 `hzy(ItemData)` 转 `iae(ItemData, Int32)`（`0x180650de0`），内部存在本地随机装备赌博分支（`RandomEquipment::com/con`、`iah`）与在线云购买分支。
- 在线赌博槽库存缓存：`SaveSystem.oyh` `GambleSlotStock[]` @80（在线地图加载/同步协程 `GameManager+gg` 经 `CloudClient::byr` 写入 `SaveSystem::euf`）。`GambleSlotStock`：`slot` String@16、`level` Int32@24、`difficulty` String@32、`items` GambleStockItem[]@40。`GambleStockItem`：`instanceId` String@16、`baseItemId` String@24、`slot` String@32、`rarity` String@40、`itemLevel`@48、`ancient`@52、`blackMist`@53、`price` Int32@68。
- 外部文档说明：
  - 神秘商人解锁条件为区域 `MysteriousMerchantArea`（原生 20 级、2000 金、3 恶魔头骨），工具不代解锁，未解锁禁止购买。
  - 灵魂碎片基础容量 2000，生活技能「灵魂圣匣 I–IV」分别 +100/+200/+300/+400（满 3000）。
  - 回城比例默认 85%、保留比例默认 0%、10 个部位件数默认全 0；按菜单顺序循环，同部位同价每批最多 10 次原生单件购买；核新 UID/部位/精确扣款；满包先整理；在线只用实时报价。
  - **外部文档自身注明「站街无窗口购买」流程尚未切换完成**，预研也未找到可脱离面板/库存报价上下文独立验证的无窗口单件购买白名单方法。
- 因此 M14a 神秘商人的稳妥交付边界为：
  1. 只读商人库存快照查询（`SaveSystem.oyh` `GambleSlotStock[]` → 各槽位/部位/等级/难度/单价列表 JSON）；
  2. `deskrawl-core` 完整纯函数消费规划器（解锁门、动态容量、回城触发比例与保留比例、预算截断、10 部位轮换队列、单批 ≤10 上限、单价非正/异常拒绝，全离线单测）；
  3. 原生自动购买命令不进入默认能力面：规划结果如实展示，执行入口在配置关闭或窗口/报价上下文未通过验证时明确返回拒绝，绝不调用未完全确证的赌博分支。

## 6. 字典只读遍历（运行时元数据，不写死偏移）

`Dictionary` 泛型字段在 metadata 中为标准 BCL 名称 `_buckets`（`Int32[]`）、`_entries`（`Entry[]`）、`_count`（`Int32`），`Entry` 字段为 `hashCode`、`next`、`key`、`value`。组件 `ProcessRuntime` 通过字段类型找到唯一非 `Int32[]` 的数组实例字段作为 `entries`，通过 `_count`（或 Int32 实例字段最小偏移者）取有效计数，通过 `il2cpp_class_get_element_class` 与 `il2cpp_class_get_fields` 解析 `Entry` 上 `key`/`value` 字段的运行时偏移与步长，仅收集 `key != null` 的有效槽位（上限 4096 条）。仅用于 `String -> 节点对象` 两个只读字典。
