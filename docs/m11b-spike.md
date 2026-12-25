# M11b 只读技术预研：仓库页与容量、原生单件搬运入口

本记录基于本机游戏安装目录的 metadata、对 `GameAssembly.dll` 的反汇编，以及运行中游戏的只读内存访问（不写游戏内存、不注入、不调用游戏函数、不模拟输入）；实机复核使用单人测试角色的存档夹具（仅用于预研，复核后存档保持可还原状态）。遵循 D-009、D-015 与 `clean-room.md`：本文不包含任何真实游戏文本、物品名称、uid 原文、地址、偏移数值、token 或代码摘要。

配套读取：`deskrawl-game` 的 `storage` 模块（`GameConnection::storage_state`）与只读示例 `storage_live`：

```
cargo run -p deskrawl-game --example storage_live
```

## 1. 范围与结论摘要

| 项目 | 结论 |
| --- | --- |
| 仓库容器 | `Storage` 单例（`MonoBehaviour`）。静态自身类型字段保存单例；实例字段：一个 `Int32`（当前选中页，0 起）、一个 `InventorySlot[]`（全部格位，固定长度 400）与一个 `Action`（变化回调）。`Storage` 的静态常量给出总容量 400、页数 8，以及 DLC 页起始页号（4）等分页信息 |
| 分页 | 每页固定 50 格：`gkd(slotIndex)` 返回 `slotIndex / 50`（页号），`gke(page)` 返回 `page * 50`（该页首格下标）。页号 0–7 共 8 页，总格数 400（`gjv()` 直接返回常量 400） |
| 页解锁判定 | `Storage.gkc(page)`：第 0 页恒为真；第 1–3 页要求 `page <= Player` 对象上的“已解锁额外仓库页数”（`Int32`，位于 `Player` 的 `HashSet<LifeSkillFeature>` 字段之后）；第 4 页需要第一项 DLC 权益；第 5–7 页需要第二项 DLC 权益；大于 7 恒为假。单人（本地）角色读 `SaveSystem` 上两个 `LocalDlcEntitlement` 类型字段（按偏移排序的第一个、第二个）的 `SharedRewardsClaimed`；在线角色（`CharacterMode = 1`）改读云端客户端的 DLC 状态（本阶段不读取，按未解锁处理） |
| 解锁页数来源 | `LifeSkillEffect_UnlockStoragePage`（字段 `Pages`）的效果方法对一个 `Player` 参数加上/减去 `Pages`（两个方法分别加减），操作的就是上述 `Int32` 字段。该字段为 0 时只有第 0 页可用 |
| 原生单件入口 | 背包→仓库：`Storage.gkn(inventoryIndex)`（按游戏默认：先并入已解锁页同定义堆叠，再放选中页空格，最后任意已解锁页空格）；背包→指定页：`Storage.gkr(inventoryIndex, page)`；仓库→指定页：`Storage.gks(storageIndex, page)`；仓库→背包：`Storage.gkt(storageIndex)` |
| 原生按数量入口 | `Storage.gku(inventoryIndex, storageIndex, count)`（背包格 → 仓库格）、`Storage.gkv(storageIndex, inventoryIndex, count)`（仓库格 → 背包格）、`Storage.gkm(fromStorageIndex, toStorageIndex, count)`（仓库格 → 仓库格），均经 `InventorySlot.fts(source, target, count)` 完成合并/移动 |
| 原生批量入口 | `Storage.gko()`：全部存入（背包 → 仓库，跳过空格与锁定/受保护物品，返回两个 `Int32` 的元组）；`Storage.gkp()`：取出当前选中页的全部物品到背包（同样跳过锁定/受保护物品，返回元组） |
| 底层转移核心 | `Storage.gkx(InventorySlot source, InventorySlot[] targetSlots, Func<int, bool> filter)`（静态）：对可堆叠物品先按目标数组顺序并入同定义堆叠，再放入第一个满足 `filter` 的空格；对不可堆叠物品直接放入第一个满足 `filter` 的空格。`filter` 为 `null` 时不限制下标。目标页限制由 `gkr`/`gks` 构造的谓词（页号等于目标页）实现 |
| 锁定/受保护 | `er.dcp(slot)`：无 uid 的格子读 `InventorySlot.Locked`；有 uid 的格子经物品注册表查 `GeneratedItemData` 的 `Locked`。批量入口 `gko`/`gkp` 跳过它为真的格子；单件入口不检查它（与手动拖拽一致） |
| 保存忙检查与副作用 | `gkx` 与批量入口在开始前读存档系统的“保存忙/禁止物品操作”标志，为真直接失败；`gkn`/`gkr`/`gkt` 等成功后调用 `Storage.gki()`（触发背包与仓库变化回调、把存档标记为待保存、播放音效）；`gks`/`gkm` 调用 `Storage.gkh()`（仓库变化回调 + 标记待保存）。移动本身不改变物品注册表 |
| 实机复核 | 单人测试角色夹具：仓库 6 格分布在第 0、1、4、5、7 页，逐页非空格数与读取一致；只领取第一项 DLC 权益时第 4 页解锁、第 5–7 页锁定；两项都领取时第 4–7 页全部解锁；未领取时仅第 0 页解锁。生活技能解锁页（1–3）的实机夹具留待规范实施阶段 |

## 2. 仓库容器与分页

### 2.1 `Storage` 结构

| 字段/成员 | 说明 |
| --- | --- |
| 静态自身类型字段 | 单例（场景对象）；未进入角色时为空 |
| `Int32` 实例字段（`pts` 后备字段） | 当前选中页，0 起（访问器 `gjw` 读、`gjx` 写；`gjx` 只改字段，供界面刷新用） |
| `InventorySlot[]` 实例字段（`ptu` 后备字段） | 全部格位，长度固定为 400（访问器 `gka`/`gkb`） |
| `Action` 实例字段（`ptt`） | 变化回调（`gjy`/`gjz` 增删，`gkg` 调用） |
| 静态常量 | `Capacity = 400`、`PageCount = 8`；`DlcPage`、`StorageDlcFirstPage`、`StorageDlcPageCount` 描述 DLC 页范围 |
| `InventorySlot` | 与背包同一套格子结构：`Item`（物品定义引用）、`Count`、`ItemUid`、`Locked` |

### 2.2 分页

- `gkd(slotIndex)`：`slotIndex / 50`（编译为乘以倒数取高位的整数除法）。
- `gke(page)`：`page * 50`。
- `gkf(slotIndex)`：`gkc(slotIndex / 50)`，即按格子下标判断其所在页是否解锁。
- `gjv()`：返回常量 400（总格数），与格位数组长度一致。

### 2.3 页解锁

`Storage.gkc(page)` 的顺序：

1. `page <= 0`：真（第 0 页始终解锁）；
2. `page` 为 1–3：取“当前玩家对象”的解锁页数字段，判断 `page <= 该值`。玩家对象沿 `GameManager` 的三个玩家控制器字段（战斗/城镇/钓鱼）中非空者的 `Player` 字段取得；解锁页数字段为 `Player` 上紧跟 `HashSet<LifeSkillFeature>` 字段之后的 `Int32` 实例字段（`Player` 的字段在 `docs/m11a-spike.md` 已列出，该集合与解锁页数相邻）；
3. `page == 4`：`SaveSystem` 的第一项 DLC 权益。本地角色为偏移较小的 `LocalDlcEntitlement` 类型字段非空且 `SharedRewardsClaimed` 为真；在线角色读 `CloudClient` 的 DLC 状态（`sharedRewards`）；
4. `page` 为 5–7：第二项 DLC 权益（本地同上，取偏移较大的字段；在线读 `storagePages`）；
5. 其它：假。

`LifeSkillEffect_UnlockStoragePage` 的两个效果方法分别对 `Player` 的该字段加、减 `Pages`，确认第 1–3 页的来源是生活技能节点效果。

### 2.4 实机复核

单人测试角色（等级 1，仓库为空）上：

- 无 DLC 权益：读取结果 `capacity=400`、`page_size=50`、`page_count=8`、`selected_page=0`，仅第 0 页解锁；无问题项。
- 写入 6 个仓库格子（第 0 页 2 格、第 1 页 1 格、第 4 页 1 格、第 5 页 1 格、第 7 页 1 格，覆盖未锁定与锁定格子），并只打开第一项 DLC 权益：第 0 页与第 4 页解锁，第 1–3、5–7 页锁定；逐页 `used` 与夹具一致（锁定页也如实统计占用，`free` 为 0）。
- 再打开第二项 DLC 权益：第 4、5、6、7 页均解锁，第 1–3 页仍锁定（解锁页数字段为 0）。
- 全部复核后仓库夹具仍保留在单人存档中，可随时还原或继续用于 M11b-2 的实机单件搬运。

## 3. 原生搬运入口

### 3.1 入口一览

| 入口 | 签名 | 行为要点 |
| --- | --- | --- |
| `Storage.gkn` | `bool gkn(int inventoryIndex)` | 背包 → 仓库单件（游戏默认选页）。转调 `gkq(invSlot)`：三轮 `gkx`——(1) 谓词“页已解锁且格子非空”尝试合并同定义堆叠；(2) 谓词“页为当前选中页且已解锁”放该页空格；(3) 谓词“页已解锁”放任意已解锁页空格。成功后 `gki()` |
| `Storage.gkr` | `bool gkr(int inventoryIndex, int page)` | 背包 → 指定页单件。先检查 `gkc(page)`，再以“页号等于 `page`”的谓词调用 `gkx`（同页内先并堆叠再放空格）；成功后 `gki()` |
| `Storage.gks` | `bool gks(int storageIndex, int page)` | 仓库格 → 指定页。检查目标页与源格所在页均已解锁；谓词“下标不等于源格且页号等于 `page`”；成功后 `gkh()` 与音效（不调用 `gki`） |
| `Storage.gkt` | `bool gkt(int storageIndex)` | 仓库格 → 背包单件。以 `gkx(storageSlot, inventorySlots, null)` 完成；成功后 `gki()` |
| `Storage.gku` | `bool gku(int inventoryIndex, int storageIndex, int count)` | 背包格 → 指定仓库格，`InventorySlot.fts(source, target, count)`；检查目标格所在页已解锁；成功后 `gki()` |
| `Storage.gkv` | `bool gkv(int storageIndex, int inventoryIndex, int count)` | 仓库格 → 指定背包格，`fts(source, target, count)`；成功后 `gki()` |
| `Storage.gkm` | `void gkm(int fromStorageIndex, int toStorageIndex, int count)` | 仓库格 → 仓库格，`fts(source, target, count)`；检查两格所在页都已解锁；成功后 `gkh()` |
| `Storage.gko` | `(int, int) gko()` | 全部存入：遍历背包全部格子，跳过空格与 `er.dcp` 为真的格子，逐个 `gkq`；有成功移动才调用一次 `gki()`；返回两个整数组成的元组 |
| `Storage.gkp()` | `(int, int) gkp()` | 取出当前选中页：遍历选中页的 50 个格子，跳过空格与 `er.dcp` 为真的格子，`gkx(slot, inventorySlots, null)`；有成功移动才调用一次 `gki()`；返回两个整数组成的元组 |
| `Storage.gkx` | `static bool gkx(InventorySlot source, InventorySlot[] targetSlots, Func<int, bool> filter)` | 底层转移核心：读存档系统保存忙/禁止物品操作标志；源为空或目标数组为空直接失败；可堆叠物品（物品定义最大堆叠数大于 1 且源格 `ItemUid` 为空）先遍历目标数组并入同定义且未满的堆叠（`filter` 通过的下标），剩余部分放入第一个满足 `filter` 的空格；不可堆叠物品直接放第一个满足 `filter` 的空格；完成后清空或减少源格 |
| `Storage.gky` | `static int gky(InventorySlot[] slots, Func<int, bool> filter)` | 在目标数组中找第一个满足 `filter` 的空格下标（辅助） |
| `Storage.gkj` | `void gkj(int page)` | 整理一页（取该页 50 格、调用排序、写回并 `gkh()`）；不在 M11b 范围 |
| `Storage.gkw` | `void gkw()` | 清空全部仓库格并回调（危险入口，不使用） |
| `InventorySlot.ftp` | `bool ftp()` | 空格判定：物品定义为空或数量不大于 0 |
| `InventorySlot.ftq` | `bool ftq()` | 可堆叠判定：非空、数量大于 1、物品定义最大堆叠数大于 1、`ItemUid` 为空 |
| `InventorySlot.ftr` | `void ftr()` | 清空格子（物品定义、数量、uid、锁定全部清零） |
| `InventorySlot.fts` | `static bool fts(InventorySlot source, InventorySlot target, int count)` | 按数量搬运/合并：`count` 被夹取到源数量；目标为空则放入，目标同定义可堆叠则合并到上限；源数量变为 0 时清空格子（`docs/m11b-spec.md` 3.3 节列出待复核点） |

### 3.2 页内谓词与委托

`gkx` 的目标页限制靠 `Func<int, bool>` 委托：`gkr` 使用编译器生成的闭包类（字段为 `Storage` 与目标页号，谓词为 `index / 50 == page`）；`gks` 使用另一个闭包类（字段为源格下标与目标页号，谓词为 `index != 源格 && index / 50 == page`）。这两个闭包只能由游戏自身构造，外部不能传入自定义谓词，因此执行器应调用已封装的 `gkr`/`gks`/`gku`/`gkv`，而不要尝试构造 `Func<int, bool>`。

`gkn` 的第 2 轮谓词检查“下标所在页等于当前选中页且已解锁”，所以“按页分区”既可以通过选择页实现（`gkr` 直接指定页更明确），也可以直接使用 `gkr(inventoryIndex, page)` 把单件投递到指定页。

### 3.3 锁定与受保护

- `er.dcp(slot)`：非空格子；若 `ItemUid` 为非空字符串，经物品注册表（`gw` 的静态字典）查到 `GeneratedItemData` 后返回其 `Locked`；否则返回 `InventorySlot.Locked`。
- `gko`/`gkp` 用它跳过锁定/受保护物品；单件入口（`gkn`/`gkr`/`gks`/`gkt`/`gku`/`gkv`/`gkm`）与拖拽一致，不检查锁定。
- `gkx` 合并堆叠时保留源格的锁定语义由 `fts`/`kx` 内部处理；计划层面不改变锁定值。

### 3.4 约束与副作用

- 所有入口都必须在游戏主线程调用（沿用 `docs/executor-spec.md` 的主线程钩子与截止时间机制）。
- `gkx`、`gko`、`gkp` 在入口处读存档系统的保存忙/禁止物品操作标志；`gkr`/`gks`/`gku`/`gkv` 的检查由内部的 `gkx`/`fts` 完成。宿主侧仍须按既有流程在投递前后做只读核对。
- 成功移动会触发容器变化回调、把存档标记为待保存（`gkh` 的数据字段），单件入口还播放音效；不写物品注册表。
- 批量入口返回的元组在反汇编中先计“成功移动的件数”、再计“未移动的非空格数”，但本项目的计划与回执一律以搬运前后的只读快照核对为准，不依赖返回值。

## 4. 推荐方案与开放问题

- 计划在宿主侧完成：`deskrawl-core::transfer::plan_transfer` 读取 `Snapshot` 的背包/仓库格子与 `StorageState` 的页布局，按类别分区与已解锁页生成“格到格、带数量”的步骤（同定义堆叠优先合并，满页不借页，剩余如实回报）。
- 执行走进程内主线程调用：M11b-2 为执行器增加单件搬运命令，按方向调用 `gku`（背包 → 仓库格）、`gkv`（仓库 → 背包格）或 `gkm`（仓库 → 仓库格），每次调用前由组件读保存忙标志，宿主在前后只读核对并落回执；首次启用沿用“先单件、再批量”的既有流程。
- 备份、确认、读回核验与回执沿用 `docs/write-spec.md` 与 `docs/managed-spec.md` 的闭环。

开放问题（留待 M11b-2 实机单件验收时确认）：

1. ~~`gku(gkv)` 的 `count` 参数语义~~：M11b-2b 实机单件验收已确认「`count` 为搬移件数」——源堆叠按数量减少，目标为空时新建该数量的堆叠，目标为同定义堆叠时按数量合并（`gkv`/`gku` 返回 true，`gkm` 无返回但快照读回一致，见 `docs/m11b-spec.md` 4.4 节）。超过源数量时的夹取未单独实测。
2. `fts` 是否允许把不可堆叠装备放进已有同定义装备的格子（反汇编显示目标为空或同定义可合并时才成功，需实机确认）。
3. `gks` 不调用 `gki`（只 `gkh`），背包侧是否因此不刷新界面与材料计数；若需要，宿主在批末自行触发或接受游戏下一帧刷新。
4. 生活技能解锁页 1–3 的实机夹具（本次只验证了可读路径与 0 值；非零写入由生活技能效果方法反汇编确认）。
5. 在线角色的 DLC 页权益来自云端客户端；本阶段按未解锁处理并在 `issues` 说明。
