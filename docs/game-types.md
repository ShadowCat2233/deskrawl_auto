# 游戏逻辑类型识别记录

本文件记录 `docs/game-spec.md` 第 2.5 节每个逻辑键对应的游戏类型、判断依据与唯一性确认方式。按规范要求，**这里不写任何偏移数值**：偏移每个游戏版本都可能变化，由 `deskrawl-game` 在运行时从 `GameAssembly.dll` 与 `global-metadata.dat` 计算。

识别规则以结构形式编码在 `crates/deskrawl-game/src/identify.rs` 中：只依据字段构成、字段类型之间的引用关系与继承关系，不使用游戏类型的名称（部分类型名已被混淆）。代码只引用 .NET 与 Unity 引擎中固定的类型名：`System.Object`、`System.Collections.Generic.Dictionary`2`、`UnityEngine.ScriptableObject`。每一步都要求恰好一个候选；零个时报 `TypeNotFound`，多个时报 `TypeAmbiguous` 并列出候选类型名。

## 识别时的版本

- metadata 版本：39（Unity 6000.3 系列）。
- 下列类型都位于 `Assembly-CSharp.dll`，命名空间为空。
- 集成测试 `identifies_every_logical_key_uniquely` 与 `generates_layouts_with_file_hashes` 在本机游戏文件上确认了全部 8 个键都能唯一识别，指向 8 个不同的类型，所有布局字段都通过偏移自检。

## 识别结果

| 逻辑键 | 类型名 | 是否混淆 |
| --- | --- | --- |
| `inventory` | `Inventory` | 否 |
| `storage` | `Storage` | 否 |
| `slot` | `InventorySlot` | 否 |
| `item_definition` | `ItemData` | 否 |
| `item_instance` | `GeneratedItemData` | 否 |
| `affix` | `StatModifier` | 否 |
| `item_registry` | `gw` | 是 |
| `stat_type` | `StatType` | 否 |

类型名会随版本变化（尤其是混淆名），所以以下规则才是识别的依据，类型名只作记录。

## 规则与依据

### 第一步：单例容器（`inventory`、`storage` 的候选）

候选条件：

- 是普通类（非值类型、非接口、非泛型定义）；
- 有一个类型为自身的静态字段（单例实例）；
- 有一个实例字段，类型为另一个普通类 X 的一维数组（格子集合）。

所有候选按 X 分组。

转储中的依据：`Inventory` 与 `Storage` 都继承 `UnityEngine.MonoBehaviour`，各有一个类型为自身的静态自动属性后备字段，并各有一个 `InventorySlot[]` 实例字段。`InventorySlot[]` 还出现在若干编译器生成的闭包类与 UI 类中，但它们都没有自引用的静态字段，不是候选。

### 第二步：`slot` 与 `item_definition`

`slot` 必须同时满足：

- 恰好被两个单例容器以数组持有；
- 直接继承 `System.Object`；
- 实例字段不超过 8 个，并且只包含以下字段：
  - 恰好一个引用字段，其类型（物品定义）派生自 `UnityEngine.ScriptableObject`；
  - 至少一个 `int`（数量）；
  - 恰好一个 `string`（唯一 ID）；
  - 至少一个 `bool`（锁定标志）。

该引用字段的类型就是 `item_definition`。

转储中的依据：

- `InventorySlot` 的字段是 `ItemData Item`、`int Count`、`string ItemUid`、`bool Locked`，与规范“物品引用、数量、唯一 ID、锁定标志”逐项对应。
- `ItemData` 继承 `ScriptableObject`。它的字段包括图标、`ItemType Type`、`ItemRarity Rarity`、售价、掉落等级区间、`EquipSlotType EquipSlot`、`HeroClass UsableClasses`、`StatModifier[] FixedStats` 等，对应规范中“资源名、类型、部位、基础品质、职业”。

唯一性：满足“被两个单例容器持有”且符合格子形状的类型必须恰好一个。

### 第三步：区分 `inventory` 与 `storage`

两个容器中，有 `Dictionary<物品定义, int>` 实例字段（按物品定义计数，用于材料与可堆叠物品）的是 `inventory`，另一个是 `storage`。两边必须各恰好一个，否则报 `TypeAmbiguous`。

转储中的依据：

- `Inventory` 有 `Dictionary<ItemData, int>` 字段与容量字段。
- `Storage` 没有这样的字典，有分页相关常量（页数、DLC 页）。

### 第四步：`item_registry`、`item_instance` 与 `affix`

枚举满足以下全部条件的三元组 (R, C, A)：

- 某个类型 R 有静态字段 `Dictionary<string, C>`；
- C 是普通类，至少各有一个 `int`、枚举、`bool` 与 `string` 实例字段（等级、品质、锁定、实例 ID）；
- C 与物品定义都有元素为同一个结构体 A 的数组实例字段；
- A 符合词条形状：
  - A 是非枚举值类型，恰好有三个实例字段，依次为：枚举 E（属性）、枚举 M（数值类型）、数值（基础数值类型，或一个包装数值的结构体）；
  - E 的常量数必须多于 M。

三元组必须恰好一个。

转储中的依据：

- `gw` 是混淆名，它的结构如下：
  - 唯一的静态字段是 `Dictionary<string, GeneratedItemData>`；
  - 它的方法全部是静态方法，参数多为 `string`（物品唯一 ID），返回 `GeneratedItemData`、品质、等级等，并有“以 ID 与实例注册”和“以 ID 删除”签名的方法。

  这符合“由物品唯一 ID 映射到装备实例的全局表”。
- `GeneratedItemData` 的字段包括 `int ItemLevel`、`ItemRarity Rarity`、`StatModifier[] Modifiers`、强化等级与次数、符文等级、插槽、`bool IsAncient`、`bool Locked`、`string InstanceId` 等，对应“等级、品质、词条列表、锁定、强化”。
- `StatModifier` 是结构体，字段为 `StatType Stat`、`ModifierType Type`、`ObscuredFloat Value`：
  - `ModifierType` 只有 Flat、PercentAdd、PercentMult 三个常量；
  - `Value` 被第三方防篡改包装类型 `ObscuredFloat` 保护，其解码属于 M3b 范围。
- `ItemData.FixedStats` 同为 `StatModifier[]`，满足“实例与定义共享词条数组”。

唯一性：

- 形状相同的 `LeveledStatModifier`（属性、数值类型、按等级变化的数值）也符合词条形状，但物品定义与装备实例都没有它的数组，因此不进入候选。
- 全程序集中以 `string` 为键、以符合实例形状的类为值的静态字典只有 `gw` 的这一个。

### 第五步：`stat_type`

`stat_type` 是 `affix` 的第一个字段的枚举类型 E，并且：

- E 的常量数严格多于同一词条中另一个枚举；
- 布局生成时还要求 E 的常量数大于 0。

转储中的依据：`StatType` 的成员为力量、敏捷、智力、伤害、暴击率、暴击伤害、攻击速度、生命值、护甲、魔抗等属性名。本机版本共 67 个常量。

## 偏移的取得方式（不含数值）

- 字段偏移来自 DLL 中的 `Il2CppMetadataRegistration`。定位方法：在已初始化数据节中扫描“字段偏移表计数”与“类型大小表计数”都等于 metadata 类型定义数的位置，再对每个候选做完整校验，要求恰好一个通过：
  - 指针对齐且可读；
  - 类型表长度与 metadata 的 TypeIndex 宽度一致；
  - 每个 `Il2CppType` 的元素类型与 data 合法。
- 引用类型的实例偏移含 16 字节对象头；值类型报告未装箱偏移（原始值减 16）。
- 泛型类型定义的偏移表是占位值，视为没有偏移。
- 静态字段的偏移位于该类型的静态区内；线程静态字段的偏移为负值，自检时跳过。
- 自检规则：
  - 实例偏移不早于父类实例大小，并且不超出实例区；
  - 字段按偏移单调且互不重叠；
  - 字段按类型自然对齐。

  显式布局的类型不检查重叠与对齐，自定义打包的类型不检查对齐。

## 参考资料

只参考了公开的格式说明，所有代码均为独立编写：

- Microsoft PE/COFF 规范（Microsoft Learn 上的 “PE Format” 文档）：DOS/NT 头、节表、数据目录、导出表、导入表、`.pdata`。
- Cpp2IL / LibCpp2IL（MIT 许可）的公开文档与 README：IL2CPP metadata 各版本的头部与结构说明、`Il2CppMetadataRegistration` 的字段构成。
- Il2CppDumper（MIT 许可）的 README：IL2CPP 转储的总体流程（metadata 与二进制配合、注册结构的定位思路）。
- Unity 官方文档：IL2CPP 脚本后端概述。
- ECMA-335（CLI 标准）：元素类型编码、字段与类型属性标志、压缩整数编码。
