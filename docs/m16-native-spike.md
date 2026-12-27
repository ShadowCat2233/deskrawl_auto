# M16 原生预研：宝石 10 合 1 制作与战斗技能槽配置（纯只读实机证据）

日期：2026-12-27。所有实机验证均通过纯外部只读方式（`ReadProcessMemory` + `VirtualQueryEx`）完成，**不装钩子、不写游戏内存、不调用任何游戏函数**。复现探针：

```
cargo run --release -p deskrawl-game --example recipe_skill_seed_probe -- [--pid <PID>]
```

静态 metadata / 反汇编工具：`crates/deskrawl-game/examples/m14_probe.rs`（本轮扩充了 `method-at <VA>`、`find-lit <子串>`、`hex <VA>` 子命令，并修正了 `disasm-va` 的字符串字面量注释解码：usage 编码为 `(5 << 29) | (index << 1) | 1`，序号须取 `(value & 0x1FFF_FFFF) >> 1`）。

## 0. 类型定位注意事项（实施必读）

- TypeInfo usage 槽编码为 `(1 << 29) | (byval_type_index << 1) | 1`（对 `PlayerAbilityBook` 实测 `byval = 27359`，对应槽初值 `0x2000d5bf`，匹配正确）。
- **`RecipeData` 与 `DialogueInteractable` 没有 TypeInfo usage 槽**：`type_info_slots_for` 对它们返回空。组件内不要靠 TypeInfo 槽找这两个类，直接用 IL2CPP 导出 `il2cpp_class_from_name`（执行器 `sys.rs` 已封装使用）按 `Assembly-CSharp.dll` 镜像与类名解析 `Il2CppClass*` 并只缓存**类句柄**。
- 外部探针可用“物品字典强校验内容种子法”无类槽定位 `RecipeData` 对象：在私有堆（`MEM_PRIVATE`）中找 `Ingredients`@24 与 `OutputItem`@32，若 `OutputItem` 指针精确落在存档系统物品字典（701 个定义指针）中且首个材料 `Item`@16 也在字典中，则取 `[obj+0]`（对象头 `Il2CppClass*`）作为 `RecipeData` 类地址，全堆命中率唯一。

## 1. 宝石 10 合 1：独立制作系统（非九槽 Cube）

### 1.1 静态制作服务类 `fb`

TypeDef `[6035]`，全名 `fb`（混淆名，本机 metadata 实测），`System.Object` 子类，**0 字段、8 个全部 `static` 方法**，参数全部围绕 `RecipeData`：

| 方法名 | 签名 | token | VA | 反汇编确认的语义 |
| --- | --- | --- | --- | --- |
| `die` | `(RecipeData) -> System.Boolean` | `0x6000a6b` | `0x1807fe060` | **可制作纯检查**：调用 `dii`（材料可折算次数须 `>0`）；`GoldCost`@`0x2c` `>0` 时用玩家金币 `idiv GoldCost` 校验金币足够；遍历 `Ingredients` 校验背包库存足够。无写入。 |
| `dif` | `(RecipeData) -> System.Int32` | `0x6000a6c` | `0x1807fe380` | 最大批量上限计算（`dij` 用其夹取批量）。 |
| `dii` | `(RecipeData) -> System.Int32` | `0x6000a6f` | `0x1807fe800` | 按背包材料持有量折算最大可制作次数（内部调用 `Inventory::fuv`）。 |
| `dij` | `(RecipeData, System.Int32) -> System.Boolean` | `0x6000a70` | `0x1807fe9e0` | **原生制作执行入口**：唯一 UI 直接调用者是 `CraftingPanelUI::gtg`（制作按钮点击处理器，`caller_site=0x1805aeb16`）。内部类型初始化段与分支明确引用三个字符串：`"Gear can't be crafted on online characters"`（装备类配方在线拒绝）、`"This recipe can't be crafted on online characters"`（普通/宝石配方在线拒绝）、`"UI.InventoryFull"`（背包满拒绝）。内部还检查存忙/忙标志、把 `count` 夹取到 `1..=dif(recipe)`、扣除材料金币发放产出、调用 `dq::cck`（本地 JSON 统计列表追加 `recipeId` 记录）与成功浮动提示动画。返回 `Boolean` 表示是否执行。 |

其余静态方法：`dig` `0x6000a6d`、`dih` `0x6000a6e`、`dik` `0x6000a71`、`dil(RecipeData)->Boolean` `0x6000a72`。

### 1.2 DTO 字段偏移（metadata 未混淆字段名）

- `RecipeData`（TypeDef `[5920]`，`ScriptableObject` 子类，原生对象指针字段 `m_CachedPtr` 在 `+0x10`，`dij` 用它判断非空存活）：
  - `Ingredients` `CraftingIngredient[]` @ **24**（`0x18`）
  - `OutputItem` `ItemData` @ **32**（`0x20`）
  - `OutputQuantity` `Int32` @ **40**（`0x28`）
  - `GoldCost` `Int32` @ **44**（`0x2c`）
  - `IsLockedInDemo` `Boolean` @ **48**（`0x30`）
  - **无字符串主键字段**。`coq()`（VA `0x1807aa420`）返回的是显示名（尾跳 `ItemData::ckl`），`cos()` 返回描述。因此配方身份必须由内容签名确定。
  - IL2CPP 数组布局：长度在 `[arr+0x18]`（u32），元素指针从 `[arr+0x20]` 起按 8 字节排列。
- `CraftingIngredient`：`Item` `ItemData` @ **16**（`0x10`）、`Amount` `Int32` @ **24**（`0x18`）。
- `ItemData`：`Type` `ItemType` @ **32**（`Gem = 6`、`Equipment = 3`）、`Rarity` @ **36**。物品资源名（asset）通过存档系统物品字典反查指针得到（`AuxiliaryRuntime::read_item_assets`）。

### 1.3 配方唯一标识与定位（协议零裸指针）

用 `(OutputItem.asset, OutputQuantity, GoldCost, 排序后的 Ingredients[(asset, Amount)])` 作为配方签名。实机枚举得到 50 个有效 `RecipeData` 对象，对应 **50 种互不相同的签名**（1:1 唯一）。

组件在每次执行回调内定位目标 `RecipeData` 的方法：
1. 通过存档系统物品字典（`Dictionary<String, ItemData>`）按 `asset` 字符串查找目标产物与每种材料的 `ItemData*` 指针（仅比较字典键字符串，不反查全表资产名）；
2. 在进程内私有可读内存（`VirtualQuery` 本进程）找 `[obj] == recipe_class_va`（类句柄在 Arm 时经 `il2cpp_class_from_name` 解析）的对象，筛 `[obj+32] == output_item_ptr`，并核对 `GoldCost`、`OutputQuantity` 与 `Ingredients`（长度、各元素 `Item` 指针与 `Amount` 多重集合完全匹配）；
3. 要求匹配到的 `RecipeData` 对象**恰好 1 个**（0 个返回未找到/资源未加载；>1 个拒绝执行以防误合），取得地址仅在当前回调内使用，绝不跨回调缓存。

### 1.4 实机验证结果（Local 离线角色，PID 133480）

共找到 **36 个宝石 10 合 1 配方**（6 种宝石 × 6 个进阶档位，`OutputQuantity` 均为 1，`Rarity=0`，`Type=6`）与 14 个药水配方。宝石进阶参数完全统一：

| 材料（同种宝石） | 数量 | 金币 `GoldCost` | 产出 |
| --- | --- | --- | --- |
| `GemAmethyst1` / `GemDiamond1` / `GemEmerald1` / `GemRuby1` / `GemSapphire1` / `GemTopaz1` | 10 | 300 | 对应宝石 `…2` ×1 |
| 对应宝石 `…2` | 10 | 1,300 | 对应宝石 `…3` ×1 |
| 对应宝石 `…3` | 10 | 5,500 | 对应宝石 `…4` ×1 |
| 对应宝石 `…4` | 10 | 23,000 | 对应宝石 `…5` ×1 |
| 对应宝石 `…5` | 10 | 100,000 | 对应宝石 `…6` ×1 |
| 对应宝石 `…6` | 10 | 1,000,000 | 对应宝石 `…7` ×1 |

原生 `dij` 自带离线门禁与背包满拒绝；`dij` 会批量夹取 `count`，故单次调用请求固定传 `count = 1`（或显式小批量，默认 1）最可控，且每次执行前由宿主独立做完整存档备份、执行后外部只读核验背包数量差、超时/异常绝不重发。

## 2. 技能配置自动切换（4 槽战斗技能）

### 2.1 `PlayerAbilityBook`（单例，TypeDef `[5626]`）

- 单例静态字段：`<myv>k__BackingField`（自身类型，**静态偏移 0**）；静态 getter `bew() -> PlayerAbilityBook`（token `0x60001b0`，VA `0x1804d30d0`，反汇编 `mov rax,[slot]; mov rax,[rax+0xb8]; mov rax,[rax]; ret` 证实静态区偏移 0 即单例引用）。
- 字段：
  - `<myw>k__BackingField` `List<AbilityData>` @32
  - `myx` `Dictionary<AbilityData, Int32>` @ **40**（已学习技能 → 技能等级）
  - `mza` `Dictionary<String, AbilityData>` @ **64**（`0x40`）：**全量 14 个技能注册表**（含未解锁的高等级技能），key 为技能名字符串（如 `"Valiant Strike"`）
  - `mzb` `Player` @ **72**（`0x48`）：角色对象指针
- 方法（均实例方法，接收者为单例）：
  - `bfh(System.String) -> AbilityData`（token `0x60001be`，VA `0x1804d4220`）：对 `mza`（`[this+0x40]`）`TryGetValue(key)` 返回 `AbilityData*`（找不到返回 null）。
  - `bfi(AbilityData) -> System.Boolean`（token `0x60001bf`，VA `0x1804d42b0`）：查 `myx`（`[this+0x28]`）中该技能等级值，**`>= 1` 返回 true**——即“是否已学习/解锁”纯检查。
  - `bfj(AbilityData) -> System.Int32`（token `0x60001c0`）：已学习等级查询。

### 2.2 `AbilityData`（`ScriptableObject` 子类）

- `AbilityName` `String` @ **24**（本地化显示名）
- `Tags` `List<AbilityTag>` @ 40
- `LevelRequirement` `Int32` @ **56**（`0x38`）：学习/装配所需角色等级（未混淆）
- `IsLockedInDemo` `Boolean` @ 60
- `AbilityTag` 枚举值：`BasicAttack = 0`、`StrongAttack = 1`、`Special = 2`、`AOE = 3`、…、`None = 9999`。

### 2.3 `PlayerAbilityController`（4 个装备技能槽）

- `Player` 上字段：`prg`（类型 `PlayerAbilityController`）@ **1408**（`0x580`），getter `fvo()`；角色等级外部读取已有 `CharacterEquipment.level`（`PlayerData.Level` ObscuredInt @64 已解码）。
- `SlotCount` 常量 = **4**；四个槽位字段 `<mzq>` @32、`<mzr>` @40、`<mzs>` @48、`<mzt>` @56。
- 方法：
  - `bgs(System.Int32) -> AbilityData`（token `0x60001de`）：按索引 `0..3` 读当前槽位 `AbilityData*`。
  - `bgt(System.Int32, AbilityData) -> Void`（token `0x60001df`，VA `0x1804d6bd0`）：按索引 `0..3` 分派四个槽位 setter 并触发静态变更事件。
  - `bgu(System.Int32, AbilityData) -> Void`（token `0x60001e0`，VA `0x1804d6ca0`）：先重算冷却写入 `mzu` 冷却数组再尾跳 `bgt`（冷却迁移变体）。
  - **`bgx(System.Int32, AbilityData) -> System.Boolean`（token `0x60001e3`，VA `0x1804d6ec0`）：标准技能装配入口**。反汇编确认：检查 `ability` 非空与 `[ability+0x10]` 原生对象存活、`slot <= 3`；把 slot 映射为标签组参数（slot 0→0 `BasicAttack`、slot 1→1 `StrongAttack`、slot 2/3→2 `Special`）调用 `AbilityData::wd`（VA `0x1804a1020`）做槽位标签相容检查；通过后调 `bgt` 写槽并发事件并返回 `true`，否则返回 `false`（不写槽）。
  - **关键安全发现**：`bgx` **只校验槽位标签，不检查 `LevelRequirement`，也不调用 `bfi` 检查是否已学习**！因此组件必须自行硬门禁：调用前强制 `bfi(ability) == true` 且 `LevelRequirement <= 当前角色等级`（从 `Character`/`PlayerData` 等级字段解码或外部宿主门禁 + 组件内独立等级读取），防止装配未解锁高等级技能。

### 2.4 实机只读验证（Local 角色，等级 6）

- 沿 `PlayerAbilityBook` 单例（类地址经静态引用槽解析并核对 `rc.name`）→ `mza`（64）→ `mzb`（72，`Player`）→ `prg`（1408，`PlayerAbilityController`）整条链只读成功。
- `mza` 共 14 个技能 key（按 `LevelRequirement` 升序）：`Valiant Strike`(1)、`Flame Strike`(5)、`Rage Shout`(10)、`Cleave`(15)、`Rage Shield`(15)、`Half Moon Slash`(20)、`Deadly Hook`(25)、`Bloodblade`(30)、`Earthstrike`(30)、`Whirlwind`(35)、`Iron Thorn`(40)、`Molten Might`(45)、`Steady Blow`(45)、`Rending Onslaught`(50)。
- 当前 4 槽读回：`槽0 = Valiant Strike`，槽1–3 为空——与等级 6 仅解锁前两档相符（已学列表应以 `bfi` / `myx` 为准）。
- 槽位写回无需裸 `PlayerAbilityController` 指针入协议：组件在回调内从 `PlayerAbilityBook` 单例 `mzb` 读 `Player` 再读 `prg`（或用已定位 `Player` 对象），在 `0..=3` 索引下调用 `bgx(slot, ability)` 并立刻 `bgs(slot)` 回读比对 `ability` 指针。
