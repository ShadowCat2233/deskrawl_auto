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

## M3b：运行时读取

本节记录 M3b 如何在运行中的游戏里找到逻辑类型并读取快照。同样**不写偏移数值**：运行时结构偏移在每次连接时从 `GameAssembly.dll` 的导出函数中推导，字段偏移来自上文的 M3a 布局。

### 进程访问

- 用 Toolhelp 进程快照按映像名 `Deskrawl.exe` 查找进程（只取 PID 与名称）。找到零个、多个，或 `--pid` 指定的进程不是游戏时报错。
- 打开进程只申请 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION`，从不写入、注入或挂起游戏。
- 模块列表不用 `EnumProcessModules`（它需要更高权限），而是读取目标进程 PEB 中的加载器链表。PEB 地址由 `NtQueryInformationProcess(ProcessBasicInformation)` 取得，结构按 Windows SDK `winternl.h` 中公开的 x64 定义。
- 进程映像与 `GameAssembly.dll` 的路径都必须位于游戏安装目录内（规范化后比较）。
- 内存中 `GameAssembly.dll` 的 PE 头必须与磁盘文件逐项相同：时间戳、入口点、映像大小、校验和、节数，否则报 `ModuleMismatch`。

### 运行时结构偏移（推导方法）

运行时类对象、字段记录、数组与字符串的内部布局属于 IL2CPP 运行时的私有实现，会随 Unity 版本变化，因此不写死。连接时用 iced-x86 反汇编 `GameAssembly.dll` 的公开导出函数：

- 单字段读取函数，形如“从第一个参数加固定位移处读取后返回”：
  - `il2cpp_class_get_name`、`il2cpp_class_get_namespace`、`il2cpp_class_get_parent`、`il2cpp_class_get_element_class`
  - `il2cpp_class_get_static_field_data`、`il2cpp_class_get_type_token`、`il2cpp_class_instance_size`
  - `il2cpp_class_num_fields`、`il2cpp_array_element_size`
  - `il2cpp_field_get_name`、`il2cpp_field_get_parent`、`il2cpp_field_get_offset`
  - `il2cpp_object_get_class`、`il2cpp_array_length`、`il2cpp_string_length`、`il2cpp_string_chars`

  每个函数的位移就是对应成员的位置。跳转桩会先跟随到真正的函数体。
- `il2cpp_array_object_header_size` 直接返回常量，即数组数据的起点。
- `il2cpp_class_get_fields` 是迭代器：从中识别字段数组指针的读取位置、与字段数比较的读取，以及迭代步长（字段记录大小）。
- 推导结果要通过合理性检查：位移互不冲突、对齐、在合理范围内，否则报 `RuntimeLayout`，不会猜测。

### 定位运行时类

- **类型信息引用槽**：IL2CPP 在 `GameAssembly.dll` 的可写数据节中，为代码用到的每个类型保留一个 8 字节引用槽。文件中的初始值是编码值，标记为“类型信息”用途，并带有该类型的 byval `Il2CppType` 序号，最低位为 1。游戏第一次用到该类型时，把槽改写为 `Il2CppClass*`（对齐指针，最低位为 0）。
  - M3b 在磁盘文件中按逻辑类型的 byval 类型序号找出这些槽。
  - 连接时读取进程中槽的当前值：若已是指针，就作为候选类对象。同一类型的多个槽指向不同对象时报错。
- **由对象取得**：某个类型的槽尚未初始化，或文件中没有槽时（本机版本的 `item_definition` 没有槽），在读取时由对象的类指针取得：
  - 格子数组的元素类得到 `slot`，词条数组的元素类得到 `affix`；
  - 物品定义沿父类链查找，以兼容子类。
- 容器与物品注册表必须在连接时定位，因为读取单例要用到它们的静态区。其余类型可以延迟取得。

### 核对规则（与 M3a 不一致即中止）

每个运行时类在使用前都逐项核对，结果缓存，不一致时报 `RuntimeTypeMismatch` 并中止整个连接或快照：

- 类名、命名空间、类型 token、实例大小（引用类型含对象头；值类型为装箱大小）、字段数；
- 按声明顺序逐个字段核对：
  - 字段名相同；
  - 字段记录的所属类指针指向该类；
  - 运行时偏移等于 M3a 偏移。值类型的实例字段，运行时报告装箱偏移，因此按 M3a 偏移加对象头大小比较。常量与线程静态字段不比较偏移。

本机版本上，8 个逻辑类型全部定位并通过核对：

- 容器、注册表、装备实例、属性枚举由引用槽定位；
- 格子、物品定义、词条由对象取得。

### 字段角色

读取计划（`plan.rs`）从 M3a 布局中按规则为每个字段确定用途。字段名属于游戏的公开字段名，随版本变化时会报错，不会猜测：

| 逻辑键 | 取得方式 |
| --- | --- |
| 容器 | 类型为自身的静态字段（单例）、元素为格子的数组字段 |
| 格子 | 唯一的物品定义引用、唯一的 `string`（uid）；`int` 与 `bool` 各有一个时按类型取，多个时按名称 `Count`、`Locked` 取 |
| 物品定义 | `Type`、`EquipSlot`、`Rarity`（基础品质）、`UsableClasses`、`MaxStackSize` |
| 装备实例 | `ItemLevel`、`Rarity`、`Locked`、`Modifiers`；可选 `UpgradeLevel`、`IsAncient`、`IsBlackMist` |
| 词条 | 按声明顺序的三个字段：属性、数值类型、数值包装 |
| 数值包装 | `hash`、`hiddenValue`、`currentCryptoKey`、`fakeValue` |
| 注册表 | `Dictionary<string, 装备实例>` 静态字段；条目数组、已用条目数、条目内 key/value 的位置与条目大小都取自运行时 `Dictionary`2` 及其 `Entry` 的字段表 |

### 快照字段

快照结构见 `docs/game-spec.md` 第 3.3 节。实现上的说明：

- `slots` 只列出非空格子：格子对象引用为空，或物品引用为空的都不列出。`slot_count` 是数组长度。
- `instance` 由格子的 `uid` 在注册表中查得；没有 uid（可堆叠材料与宝石）或注册表中查不到时为 `null`。uid 为空字符串时游戏不查注册表，快照把它读为 `null`（M7）。注册表的键就是格子的 uid。装备实例自己的 `InstanceId` 字段是另一个 ID，不参与匹配。
- 装备实例额外输出 `upgrade_level`、`is_ancient`、`is_black_mist`，对应字段不存在时省略。
- **资源名 `asset`**：资源名是 Unity 原生对象的名称，不是 `ItemData` 的托管字段，M3a 布局中没有它的偏移，也不读取 Unity 原生对象的私有布局。M5b 起改由存档系统的托管字典反查（见下文“M5b：物品目录与辅助类型”）；不可用时省略。
- 词条 `value` 为解码后的 `float`（以 `f64` 表示，数值与游戏中完全相同）。完整性校验失败时为 `null`，同时在该格子的 `issues` 中记录。

### 一致性

一次读取期间记录读到的每一段原始字节（地址与内容）。读完后逐段重新读取比对，任何一段不同或已不可读，就丢弃结果重新读取。首次读取之后最多重试 3 次，即最多 4 次读取，仍不一致时报 `SnapshotChanged`。单个格子的读取失败只记入该格子的 `issues`，并令 `complete` 为 `false`，不影响其他格子。

### 词条数值 `ObscuredFloat` 的解码（推导过程）

**来源方法。** `StatModifier.Value` 的类型是第三方防篡改库（`ACTk.Runtime.dll`，命名空间 `CodeStage.AntiCheat.ObscuredTypes`）中的 `ObscuredFloat` 结构体，字段为 `hash`、`hiddenValue`、`currentCryptoKey`、`fakeValue`、`hiddenValueOldByte4`。

- 从 metadata 找到该类型的隐式转换方法 `op_Implicit(ObscuredFloat) → Single`。
- 经 `ACTk.Runtime.dll` 的 `Il2CppCodeGenModule` 方法指针表，得到它的机器码地址。
- 用 iced-x86 反汇编（`examples/obscured_analysis.rs`）。该方法只调用一个实例方法（取解密值），解码算法就是这个实例方法的逻辑。

**算法。** 以下各量均为 32 位：

1. 若 `hash`、`hiddenValue`、`currentCryptoKey` 全为 0，说明是默认值结构体，值为 `0.0`。游戏此时会就地初始化，只读方不做任何改动，按默认值处理。
2. 交换 `hiddenValue` 的第 1 与第 2 字节（从最低字节 0 起计）。
3. 结果与 `currentCryptoKey` 异或，得到 `float` 的位模式。
4. 完整性校验：对第 3 步得到的位模式，按小端 4 字节做 FNV-1a 的变体。
   - 初值为标准 FNV-1a 32 位初值加 1，乘数为标准 FNV 32 位素数减 1。
   - 每字节先异或再乘。
   - 最后将最低位置 1。

   结果必须等于 `hash`，否则视为完整性校验失败，值为 `null`。

`fakeValue` 只在库的作弊检测开启时才写入，是供作弊工具搜索的诱饵，不用于解码，也不作判断依据。

**证据。**

- 同一类型中，以加密值和密钥为参数的两个静态辅助方法正好互逆：一个先异或再交换字节，一个先交换字节再异或，与第 2、3 步一致。
- 取解密值的方法在返回前调用一个以位模式为输入的校验方法，并把结果与 `hash` 比较。反汇编后，其常量与循环与第 4 步一致。
- 本机实测：仓库中 81 件装备共 450 条词条，全部通过完整性校验。解码值与独立获得的参考快照全部一致。
  - 其中 413 条位级相同。
  - 其余 37 条仅差 `f64` 末位，原因是参考文件只保留 16 位有效数字；把这些参考值转回 `float` 后与解码值完全相同。
- 单元测试用相同算法的逆运算（加密）构造数据，往返一致。篡改校验值会被检出。

## M5b：物品目录与辅助类型

规范见 `docs/catalog-spec.md`，预研记录见 `docs/catalog-spike.md`。这里记录识别规则与依据。

### 辅助类型（不属于 GAP 逻辑键）

在 metadata 的全部非泛型、非接口、非枚举类型中按字段结构识别，必须恰好一个类型符合。不存在或不唯一时只让对应功能不可用（`AuxiliaryType` 错误），连接与快照照常进行。

| 辅助类型 | 识别规则 | 用途 |
| --- | --- | --- |
| 存档系统 | 恰有一个类型为自身的静态字段（单例），并恰有一个 `Dictionary<string, 物品定义>` 实例字段 | 字典的键是物品定义的资源名，值是物品定义对象；按对象地址反查格子中物品的资源名 |
| 本地化管理器 | 恰有一个 `Dictionary<string, Dictionary<string, string>>` 静态字段；唯一的 `string` 静态字段视为当前语言（没有或不唯一时不读） | 语言 → 键 → 文本。只用于与资源文件交叉核对，以及资源文件中缺少本地化表时的回退 |

运行时：

- 与逻辑类型相同，经类型信息引用槽取得类对象（与逻辑类型共用一次数据节扫描）。
- 使用前核对类名、命名空间、token，以及用到的字段的名称与偏移，通过后缓存类地址。
- 字典的条目数组、已用条目数与条目内 key/value 的位置取自运行时 `Dictionary`2` 与 `Entry` 的字段表，按字典类分别缓存（物品注册表与存档系统字典各一项）。

本机版本上两个辅助类型都唯一识别，引用槽已由游戏初始化。内存中的本地化表与资源文件中的本地化表逐语言比对，以资源名为键的物品名全部一致。

### 快照中的资源名

- 存档系统字典与容器在同一遍中读取，读到的字节同样参与一致性比对，变化时整体重试。
- 单例为空、字典为空或核对失败时，在快照级 `issues` 中记一条以“资源名：”开头的问题，并省略全部 `asset`。资源名只用于显示，不影响 `complete`。
- 同一物品定义对象在字典中有多个键时，取条目数组中的第一个。

### 显示名组合规则（已由反汇编确认）

一部分物品定义（解锁随从的物品、远古版本）在本地化表中没有以自身资源名为键的文本。`examples/display_name_analysis.rs` 定位并反汇编物品定义的显示名属性及其调用的方法，确认游戏按以下顺序取显示名：

1. `Effect` 为 `UnlockSlave`，且 `SlaveToUnlock` 引用的 Unity 对象存在：取键 `Rein` 的文本，把其中的 `{slave}` 替换为以 `SlaveToUnlock` 的资源名为键的文本。
2. 否则，若 `AncientOf` 引用的 Unity 对象存在：`AncientOf` 的显示名（按同一规则递归），接 ` (`、键 `UI.Ancient` 的文本与 `)`。
3. 否则：以自身资源名为键的文本。

取文本的规则：所选语言中该键的非空文本；否则（游戏记一条警告）英文表中有该键时取英文文本，没有时取键本身。

证据：

- 显示名方法先调用一个判断方法。该方法比较 `Effect` 字段与 `UnlockSlave` 的枚举值，并检查 `SlaveToUnlock` 的原生对象指针非空。成立时调用一个以字符串字面量 `Rein` 为参数的方法，该方法取文本后以字面量 `{slave}` 调用 `String.Replace`，替换值是对 `SlaveToUnlock` 的 `Object.name` 取文本的结果。
- 第二个分支检查 `AncientOf` 的原生对象指针，然后以 `AncientOf` 的显示名、字面量 ` (`、对字面量 `UI.Ancient` 取文本的结果与字面量 `)` 调用四参数的 `String.Concat`。
- 最后一个分支对 `Object.name` 取文本。取文本方法先查所选语言字典的非空值，失败时以 `Translation not found` 开头的字面量调用 `Debug.LogWarning`，再查英文字典，最后返回键本身。
- 字段、方法与字面量均由 metadata 的方法定义、字段定义与字面量用途槽对应得到，代码中只使用上述字段名、枚举常量名与本地化键。
- 本机版本上全部物品定义都得到显示名，组合字段未解析数为 0。

实现上，`Effect`、`SlaveToUnlock` 与 `AncientOf` 从资源文件中物品定义的序列化数据读取。PPtr 经文件的外部文件表解析到目标对象，目标对象的名称即资源名。属性名的本地化键前缀由本地化表中的键与属性枚举常量名推导，不写死。

### 资源文件中的脚本序列化布局（由 metadata 推导）

本机资源文件已裁剪类型树，MonoBehaviour 的字段数据按以下规则由 metadata 推导布局：

- 参与序列化的字段：公开、非静态、非常量、非只读，且没有 `NonSerialized` 标志；非公开字段的形状视为未知。
- `bool`、`byte`、`short`、`char` 占位后对齐到 4 字节；`int`、`float`、枚举为 4 字节；`long`、`double` 为 8 字节。
- 对 `UnityEngine.Object` 派生类型的引用是 12 字节的 PPtr（4 字节文件序号加 8 字节 path ID）。
- 数组与 `List<T>` 为 4 字节元素数加元素，整体对齐到 4 字节。
- `[Serializable]` 的类与结构体（含可序列化的基类）内联展开；不可序列化的类型跳过；引擎、运行时库与 `Unity.*` 程序集中的类型视为未知。
- 元素形状无法推导的数组（例如元素含第三方防篡改类型的词条数组）记为“不透明数组”：存储的元素数为 0 时只占 4 字节，可以越过；不为 0 时视为形状未知。
- 定位字段时先从头向后走，数组按实际存储的元素数跳过；遇到形状未知的字段时改为从末尾向前走（只允许固定大小的字段，或一个元素大小固定的数组）。两种方式都无法到达时，该字段记为未解析，物品按普通定义取名。

## M9b：Steam 物品定义编号

预研记录见 `docs/steam-spike.md`。

- 物品定义有三个公开实例字段：`SteamItemDefId`（`int`）、`BlackMistSteamItemDefId`（`int`）与 `SteamRetired`（`bool`）。按字段名与类型同时匹配，类型不符时视为没有该字段。
- 读取走文件路线：按上一节的序列化布局从资源文件中定位，写入物品目录（`steam_item_defs`，以资源名为键）。不大于 0 的编号视为没有。
- 快照中的物品按装备实例的 `IsBlackMist` 选择编号：黑雾物品只取黑雾版本的编号，其余只取普通版本，不在两者之间回退。
- 本机版本上，文件路线与内存路线（按 M3a 偏移直接读取存档系统字典中的每个物品定义对象）逐项一致，没有无法定位的定义。

## M10a：物品图标、非装备细分类与品质颜色

预研记录见 `docs/m10a-spike.md`。本节不记录任何真实颜色值、图标字节、文本或偏移数值。

- **物品图标**：`ItemData`（及其子类 `GemData`、`RandomEquipment`、`RuneData`）的公开字段 `Icon`（`UnityEngine.Sprite`）经 `Sprite`（类 ID 213）的 `m_RD.texture` 指向 `Texture2D`（类 ID 28）。Unity 6000.3 中像素数据多通过 `m_StreamData` 存放在同目录 `.resS` 文件中，解析器只允许按文件名读取 `.resS`。当前支持 `TextureFormat` 4（RGBA32）、10（DXT1/BC1）与 12（DXT5/BC3），未支持格式跳过并回退为前端占位徽标。
- **品质颜色**：在 `UnityEngine.ScriptableObject` 派生类型中按结构查找同时包含 `ItemRarity` 对应的 6 个 `UnityEngine.Color` 字段（可选含 `BlackMistColor`）的配置类型，通过扩展后的 `script_layout`（`UnityEngine.Color` 视作 16 字节定长结构）读取 RGBA 浮点值，校验有限且在 `[0.0, 1.0]` 后写入 `ItemCatalog.rarity_colors`。
- **非装备细分类**：结合物品定义的 `Type`（`ItemType`）、`Effect`（`ItemEffect`）、`BuffCategory` 与配置引用（如 `FishCatchEntry.Fish`）推导 `deskrawl_core::ItemCategory`，写入 `ItemCatalog.item_categories`；非装备固有品质保留 `ItemData.Rarity`，不缺省归为普通。

## 参考资料

只参考了公开的格式说明，所有代码均为独立编写：

- Microsoft PE/COFF 规范（Microsoft Learn 上的 “PE Format” 文档）：DOS/NT 头、节表、数据目录、导出表、导入表、`.pdata`。
- Cpp2IL / LibCpp2IL（MIT 许可）的公开文档与 README：IL2CPP metadata 各版本的头部与结构说明、`Il2CppMetadataRegistration` 的字段构成。
- Il2CppDumper（MIT 许可）的 README：IL2CPP 转储的总体流程（metadata 与二进制配合、注册结构的定位思路）。
- Unity 官方文档：IL2CPP 脚本后端概述。
- ECMA-335（CLI 标准）：元素类型编码、字段与类型属性标志、压缩整数编码。
- iced-x86（MIT 许可）的公开 API 文档：x86-64 指令解码与操作数查询。
- Windows SDK `winternl.h` 与 Microsoft Learn 上 `NtQueryInformationProcess`、`ReadProcessMemory`、`OpenProcess`（进程访问权限）的文档。
- FNV 哈希的公开说明（Fowler–Noll–Vo，IETF draft-eastlake-fnv）：用于识别完整性校验所用的哈希族。
- M5b 的资源文件解析与布局推导所参考的资料见 `docs/catalog-spike.md` 第 8 节（Unity 官方文档的脚本序列化规则、公开的 SerializedFile 格式说明、RFC 4180）。
