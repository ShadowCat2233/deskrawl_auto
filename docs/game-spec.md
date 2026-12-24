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

（M3b 开始前补充细则。）要求概要：

- 进程枚举按可执行文件名 `Deskrawl.exe`（不区分大小写）；打开进程只申请读取与查询权限；核对进程镜像路径与游戏目录一致；枚举模块取得 `GameAssembly.dll` 基址。
- 读取有地址范围与长度上限；所有读取失败返回错误。
- 使用 M3a 生成并经核对的布局，读取背包、仓库与装备实例，输出快照；读取期间对象变化时检测并重试，不返回半新半旧的数据。
- 词条数值若被游戏的防篡改包装类型保护，解码方法须从游戏代码与运行时行为中独立得出，并以游戏界面显示值核对。

## 4. 错误与安全

- 错误类型使用 thiserror，信息为简体中文。
- `unsafe` 只允许出现在少量 Win32 调用模块，每个 unsafe 块带 `// SAFETY:` 说明。
- M3 阶段不得申请任何写入或远程执行权限。

## 5. M3a 验收

- 单元测试：PE 与 metadata 解析器对构造的最小样本、截断文件、越界偏移、错误魔数、未知版本的处理。
- 集成测试（仅当环境变量 `DESKRAWL_GAME_DIR` 指向游戏目录时运行，否则跳过并打印原因）：能解析真实文件；第 2.5 节每个逻辑键都能唯一识别；`stat_type` 枚举常量数大于 0；生成的布局中每个字段偏移都通过自检。
- `dump` 示例在真实游戏目录上运行成功。
