# 游戏读取规范（deskrawl-game）

Deskrawl 是 Unity IL2CPP 构建的 Windows x64 游戏。本 crate 负责解析游戏文件与读取游戏进程。所有知识必须来自用户本机的游戏文件、运行中的进程，以及公开的 Unity/IL2CPP 资料（例如 Unity 官方文档、公开的 IL2CPP 运行时头文件说明、开源的 metadata 研究工具文档）。

本规范分两个阶段：**M3a**（只解析文件，不需要游戏运行）与 **M3b**（连接运行中的游戏只读读取）。

## 1. 游戏安装定位

- 调用方可显式传入游戏目录。
- 未传入时：从注册表 `HKCU\Software\Valve\Steam` 的 `SteamPath` 找到 Steam，读取 `steamapps/libraryfolders.vdf` 列出的库，在各库的 `steamapps/common/` 下寻找同时包含 `Deskrawl.exe` 与 `GameAssembly.dll` 的目录。恰好找到一个才返回，否则报错要求用户指定。
- 关键文件：`GameAssembly.dll`、`UnityPlayer.dll`、`Deskrawl_Data/il2cpp_data/Metadata/global-metadata.dat`。

## 2. M3a：文件解析

### 2.1 PE 解析

解析 `GameAssembly.dll`（PE32+）：DOS/NT 头、节表、RVA 与文件偏移互转、导出表、导入表、`.pdata` 异常目录（函数起止范围）。所有越界访问返回错误，不 panic。

### 2.2 IL2CPP metadata 解析

解析 `global-metadata.dat`：

- 校验魔数 `0xFAB11BAF`，读取版本号。只支持经测试验证的版本；遇到未知版本返回 `UnsupportedMetadataVersion`，不猜测结构。当前游戏的 Unity 版本为 6000.3.x，实现者需从文件本身确认版本并实现该版本的结构。
- 解析：字符串表、镜像（assembly image）、类型定义、字段定义、方法定义、参数、字段默认值（用于读取枚举常量值）、类型引用。
- 提供查询：按命名空间+名称找类型；列出类型的字段（名称、类型、是否静态、是否常量、token）与方法（名称、返回类型、参数、token）；读取枚举类型的全部常量。

### 2.3 字段偏移

字段在对象中的实例偏移不在 metadata 文件中。实现者须通过公开已知的方法从 `GameAssembly.dll` 中定位 IL2CPP 的代码/元数据注册结构，取得每个类型的字段偏移表，并对结果自检（例如：偏移单调、在对象大小范围内、值类型与引用类型对齐合理）。无法唯一确认注册结构时返回错误，不回退到猜测。

### 2.4 类型转储

提供示例程序 `crates/deskrawl-game/examples/dump.rs`：

```
cargo run -p deskrawl-game --example dump -- --game <游戏目录> [--filter <子串>] [--json]
```

输出 metadata 版本、类型总数，以及匹配过滤条件的类型的字段（名称、类型、偏移、token）与枚举常量。

### 2.5 逻辑类型识别

实现者通过检查转储结果，找出承担下列职责的游戏类型，并在 `docs/game-types.md` 中记录：每个逻辑键对应的类型名、判断依据（字段构成、方法名等）。**只记录类型名与判断依据，不写偏移数值**（偏移每个版本都可能变化，必须运行时从文件计算）。

| 逻辑键 | 职责 |
| --- | --- |
| `inventory` | 角色背包容器（持有格子集合的单例） |
| `storage` | 仓库容器 |
| `slot` | 容器中的一个格子（物品引用、数量、唯一 ID、锁定标志等） |
| `item_definition` | 物品的静态定义（资源名、类型、部位、基础品质、职业等） |
| `item_instance` | 掉落时随机生成的装备实例（等级、品质、词条列表、锁定、强化等） |
| `affix` | 单条词条（属性枚举、数值类型、数值） |
| `item_registry` | 由物品唯一 ID 映射到装备实例的全局表 |
| `stat_type` | 词条属性枚举 |

若某类型名被混淆（短小无意义的名称），判断依据必须基于字段结构与引用关系，并说明唯一性如何确认。

### 2.6 布局生成

`generate_layouts(game_dir) -> Result<Layouts, GameError>`：对上述逻辑键输出 `gap-spec.md` 第 8 节 `layouts.json`、`enums.json` 所需的数据结构（类型名、字段名、偏移、类型、token；枚举常量）。同时计算并返回 `GameAssembly.dll` 与 `global-metadata.dat` 的 SHA-256（流式计算，计算前后文件大小与修改时间一致，否则报错）。

## 3. M3b：进程只读读取

### 3.1 进程

- 按可执行文件名 `Deskrawl.exe`（不区分大小写）枚举进程；多于一个时要求调用方指定 PID。
- 只申请 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`（若取模块列表必须，可加 `PROCESS_QUERY_INFORMATION`）。拒绝访问时给出可操作的中文提示（例如权限级别不一致）。
- 核对进程镜像路径所在目录与 M3a 使用的游戏目录相同；核对进程中 `GameAssembly.dll` 的模块路径也在该目录下。
- 读取接口：地址必须位于用户态范围，单次长度有上限（64 MiB）；读取不完整即报错。

### 3.2 运行时类型定位

- 从 M3a 的结果出发定位每个逻辑类型在进程中的运行时类对象，以及访问单例所需的静态字段数据。定位方法由实现者依据公开的 IL2CPP 运行时结构与本机文件确定。
- **必须交叉核对**：运行时类对象中的类型名、命名空间与 metadata 一致；运行时字段表中的字段名与偏移与 M3a 的布局逐项一致。任何不一致都中止读取并报告具体类型，不得继续用可能错误的偏移读数据。
- 定位只在连接时做一次并缓存；游戏进程退出、`GameAssembly.dll` 基址变化时失效。

### 3.3 快照

`snapshot() -> Result<Snapshot, GameError>`，结构（serde，字段名固定）：

```json
{
  "schema": 1,
  "pid": 1234,
  "captured_at": "2026-12-24T07:29:16.882Z",
  "complete": true,
  "issues": [],
  "containers": {
    "inventory": { "available": true, "slot_count": 60, "slots": [] },
    "storage":   { "available": true, "slot_count": 400, "slots": [
      {
        "index": 0, "count": 1, "uid": "…", "slot_locked": false,
        "item": { "asset": "…", "item_type": 0, "equip_slot": 0, "base_rarity": 0, "class_mask": 0, "max_stack": 1 },
        "instance": { "item_level": 841, "rarity": 3, "locked": true,
                      "affixes": [ { "stat": 21, "kind": 0, "value": 1.0499999523162842 } ] }
      }
    ] }
  }
}
```

- `slots` 只列出非空格子，按 `index` 升序。`instance` 仅当格子 `uid` 能在 `item_registry` 中找到对应装备实例时出现，否则为 `null`。游戏中 uid 为空字符串时与 null 等价，快照的 `uid` 为 `null`（M7）。
- `item` 中某字段在该版本中不存在时省略该字段，并在 `docs/game-types.md` 说明。可增加其他经核实的字段（例如强化等级、黑雾/远古标志、镶嵌），名称用英文蛇形命名并在文档中说明含义。
- 单个格子读取失败时记入该格子的 `issues` 并把 `complete` 置为 `false`，不中断整个快照；结构性错误（类型核对失败、容器对象不可读）使对应容器 `available: false`。

### 3.4 一致性

读取期间游戏可能正在移动物品。实现者必须检测读取过程中被读对象是否变化（例如读取结束后重新比对容器数组、格子对象、注册表与词条数组的原始字节），发现变化时整体重试，最多 3 次，仍不一致则返回 `SnapshotChanged` 错误。不得返回混合了新旧状态的快照。

### 3.5 词条数值

词条数值字段被游戏的防篡改包装类型保护。解码算法必须由实现者**独立**从游戏代码（反汇编 `GameAssembly.dll` 中该包装类型的取值方法，可使用 iced-x86 等 MIT 许可库）与运行时数据得出，并在 `docs/game-types.md` 中描述推导过程与依据。包装类型若带完整性校验值，解码时必须校验，校验失败作为该格子的 issue。

### 3.6 参考数据

维护者授权从一个外部来源采集了当时游戏状态的中性观察数据，存放在仓库外 `C:\Users\Administrator\Desktop\pro\deskrawl_auto-oracle\reference-snapshot.json`（字段：`index`、`count`、`uid`、`slot_locked`、`asset`、`item_level`、`rarity`、`locked`、`affixes: [[stat, kind, value]]`）。它只能用于核对读取结果，不得据此硬编码任何数值。游戏状态可能在采集后发生变化，比对时以 `uid` 关联，差异需能解释（物品被移动、新增或删除）。

### 3.7 M3b 验收

- 单元测试：用模拟内存（实现一个内存读取 trait 的测试替身）覆盖类型核对失败、读取期间变化重试、单格失败不影响其他格、完整性校验失败。
- 集成测试（仅当 `DESKRAWL_GAME_LIVE=1` 且游戏运行时执行，否则跳过并打印原因）：连接、核对、取得快照；`complete == true`。
- 示例程序 `examples/snapshot.rs` 输出快照 JSON；与参考数据按 `uid` 比对：两边都存在的物品，其 `index`、`count`、`item_level`、`rarity`、`locked`、全部词条的 `stat`/`kind`/`value`（按位相等或差值 ≤ 1e-6）一致的比例须为 100%，任何不一致都要解释。

## 4. 错误与安全

- 错误类型使用 thiserror，信息为简体中文。
- `unsafe` 只允许出现在少量 Win32 调用模块，每个 unsafe 块带 `// SAFETY:` 说明。
- M3 阶段不得申请任何写入或远程执行权限。读取连接始终只读；M7 的写入另开句柄，见第 6 节。

## 5. M3a 验收

- 单元测试：PE 与 metadata 解析器对构造的最小样本、截断文件、越界偏移、错误魔数、未知版本的处理。
- 集成测试（仅当环境变量 `DESKRAWL_GAME_DIR` 指向游戏目录时运行，否则跳过并打印原因）：能解析真实文件；第 2.5 节每个逻辑键都能唯一识别；`stat_type` 枚举常量数大于 0；生成的布局中每个字段偏移都通过自检。
- `dump` 示例在真实游戏目录上运行成功。

## 6. M7：锁定写入

写入的流程、模式与安全要求见 `docs/write-spec.md`；本节只规定 deskrawl-game 提供的窄接口。编排（模式、批次、备份、回执、持久化观察）在 deskrawl-app。

### 6.1 接口（`GameConnection`）

| 方法 | 作用 |
| --- | --- |
| `write_support() -> Result<(), String>` | 写入所需结构是否已识别；不可用时为中文原因，不影响读取 |
| `save_state()` | 角色模式、是否在线、是否“游戏中”、存档系统“忙”标志、待保存标志（未核对时为 `None`） |
| `lock_slot(container, index)` | 格子的锁定字段（实例或格子）、当前值、uid 摘要、资源名与身份摘要；只读 |
| `write_lock(container, index, &intent, value, restore)` | 重新定位并核对身份，另开写句柄比较并写入、读回；读回不一致时回滚。`restore` 为测试模式：读回后写回原值 |
| `mark_save_dirty()` | 待保存标志置 1；已是 1 时不写。标志未通过代码核对时拒绝 |
| `save_directories()` | 按结构推出的存档目录（首次调用较慢，结果缓存） |

- 只写单个布尔字节：uid 非空时写实例的 `Locked`，否则写格子的 `Locked`；以及存档系统的待保存标志。不写任何引用、字符串或其他字段。
- 写句柄只申请 `PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_VM_OPERATION | PROCESS_QUERY_LIMITED_INFORMATION`，每次写入时打开、用完即关；读取连接仍是只读句柄。
- uid 摘要为 uid 的 SHA-256 前 16 个十六进制字符；身份摘要同时覆盖物品定义地址与 uid，用于发现格子内容在意图与写入之间被替换。
- 返回给上层的错误不含进程地址（读取失败、地址无效、对象无效统一改写为 `WriteTarget`）。

### 6.2 结构识别（不写死名称以外的偏移）

- **待保存标志**：存档系统中紧跟 `TownAutosaveInterval`（单精度）之后、其后又是单精度字段的布尔字段。只有在存档系统有方法写 0、仓库有方法写 1 时才视为已核对；未核对时不写待保存标志，持久化状态为 `unknown`。
- **“忙”标志**：存档系统中把待保存标志写 1 的方法里，第一条 `cmp byte [reg+disp], 0` 的位移，且必须是布尔字段。多于一个候选时，只保留存档系统自己会写 1 的字段；仍不唯一则写入不可用。
- **角色模式**：存档系统中唯一一个常量含 `Online` 的实例枚举字段。
- **游戏状态**：唯一一个有自身类型单例静态字段、且恰好一个枚举字段含常量 `MainMenu` 与 `Playing` 的类型。
- **存档目录**：调用 `Application.get_dataPath` 的方法，以及调用这些方法和 `Path.Combine` 的方法所引用的字符串字面量中，安装目录下确实存在的单级子目录。字符串字面量表支持 4 字节（只有起点）与 8 字节（长度与起点）两种记录。
- 方法代码地址取自代码生成模块（镜像名 C 字符串指针，`+8` 为方法数，`+16` 为方法指针数组，按 `token & 0xFFFFFF - 1` 索引）；反汇编使用 iced-x86。

### 6.3 测试

- 单元测试用模拟内存覆盖：比较并写入、前值不符中止、读回不符回滚、回滚失败、测试模式写回与写回失败、身份核对、标志识别规则、合成映像的代码特征与代码生成模块。
- 只读集成测试 `identifies_write_support_without_writing`（`DESKRAWL_GAME_LIVE=1`）：识别写入结构、读取前置状态、定位一个格子的锁定字节并与快照一致、推出存档目录。不打开写句柄。

## 7. M8：只读游戏状态

托管模式（`docs/managed-spec.md`）需要的状态读取，按 `docs/managed-spike.md` 第 2.3 节。只用只读句柄，不写内存。

- **接口**：`GameConnection::game_state() -> Result<GameStatus, GameError>`。各部分独立读取，读不到的部分为 `None`，原因记入 `issues`；只有进程退出或重新定位失败时整体返回错误。
- **内容**：游戏状态与当前区域（枚举常量名）、是否有当前地图与本局计划、本局波次数、场上敌人与地面掉落物数、玩家状态、马车容量与车上掉落物数、马车自动化（按键枚举分组的处理方式与开关）、地图完成界面是否显示。不含面板状态与波次进度。
- **定位**：
  - 类按类名在 metadata 中唯一取得，连接时一并取得类型信息引用槽；
  - 单例经引用槽取得运行时类，子对象（玩家战斗控制器、马车、本局计划）经对象的类指针取得；两者都核对类名、命名空间、token 与所用字段的运行时偏移；
  - 枚举字段按枚举常量名识别：游戏状态含 `MainMenu`、`Playing`，区域含 `Combat`、`Town`、`Fishing`，玩家状态含 `Running`、`Attacking`、`Dead`；
  - 字典条目按运行时条目类的 `next`、`key`、`value` 字段读取，对象头大小为装箱大小减去数组元素大小。
- **测试**：单元测试覆盖枚举名回退与字段偏移核对；实机只读核对见 `managed-spec.md` 第 3 节。
