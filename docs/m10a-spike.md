# M10a 只读技术预研：物品图标、非装备细分类与品质颜色

本记录基于本机游戏安装目录（只读扫描，未修改任何文件）与公开的 Unity / BCn 贴图格式规范整理。遵循 D-009 与 `clean-room.md`，本文不包含任何真实游戏文本、图标数据、颜色具体数值、地址、偏移数值、token 或代码摘要。

## 1. 范围与结论摘要

| 项目 | 结论 |
| --- | --- |
| 物品定义脚本 | `ItemData` 及其 3 个子类：`GemData`、`RandomEquipment`、`RuneData`，全部为 `MonoBehaviour`（`ScriptableObject`），总计 701 个对象 |
| 物品图标引用 | `ItemData.Icon`（公开字段，类型 `UnityEngine.Sprite`）为 PPtr，701/701 非空 |
| 图集情况 | 本机资源中 `SpriteAtlas`（类 ID 687078895）数量为 0；701/701 个 `Sprite` 的 `m_SpriteAtlas` 与 `m_RD.alphaTexture` 均为空，`m_RD.texture` 直接指向 `Texture2D`，且 `m_Rect` 全部覆盖整张贴图（无子区域裁剪） |
| 贴图对象 | 共引用 622 张去重后的 `Texture2D`（类 ID 28），全部解析到末尾无多余字节 |
| 贴图压缩格式 | 仅出现 3 种 Unity `TextureFormat`：`4`（RGBA32，3 张）、`10`（DXT1/BC1，1 张）、`12`（DXT5/BC3，618 张） |
| 贴图存储位置 | 全部使用 `m_StreamData` 流式存放在 `.resS` 文件中：`resources.assets.resS`（414 张）与 `sharedassets0.assets.resS`（208 张） |
| 贴图尺寸分布 | `128×128`（600 张）、`256×256`（19 张）、`512×512`（3 张） |
| 品质颜色配置 | `GraphicsConfig`（`ScriptableObject`）含 6 个品质颜色字段（`RarityCommon`、`RarityUncommon`、`RarityRare`、`RarityLegendary`、`RarityDivine`、`RarityRuneSet`）与 `BlackMistColor`（类型均为 `UnityEngine.Color`，4×`f32` RGBA，实测全部值域在 `[0.0, 1.0]`） |
| 非装备分类字段 | 由 `ItemData.Type`（`ItemType`）、`ItemData.Effect`（`ItemEffect`）、`ItemData.BuffCategory`（`BuffCategory`）与配置类型字段引用（如 `FishCatchEntry.Fish`）组合识别，无须硬编码游戏文本或资源名 |

## 2. SerializedFile 资源文件分布

本机 `Deskrawl_Data` 中包含 `Sprite` / `Texture2D` / `MonoBehaviour` 的主要序列化文件：

| 文件 | 对象数 | `MonoBehaviour` (114) | `Texture2D` (28) | `Sprite` (213) | `SpriteAtlas` (687078895) |
| --- | --- | --- | --- | --- | --- |
| `globalgamemanagers.assets` | 3610 | 35 | 48 | 1 | 0 |
| `level0` | 44879 | 9203 | 0 | 0 | 0 |
| `resources.assets` | 6534 | 1371 | 599 | 466 | 0 |
| `sharedassets0.assets` | 68431 | 2848 | 2342 | 795 | 0 |

全部文件为 SerializedFile 格式版本 22（Unity 6000.3），小端，类型树已裁剪。

## 3. Unity 6000.3 `Sprite` 与 `Texture2D` 二进制布局

以下布局仅依赖引擎公开的序列化字段顺序，已在 701 个 `Sprite` 与 622 张 `Texture2D` 上逐字节验证通过（解析后剩余字节数为 0）：

### 3.1 `Sprite`（类 ID 213）

依次为（`string` 均带 4 字节长度前缀并 4 字节对齐）：

1. `m_Name` (`string`)
2. `m_Rect` (`x, y, width, height`, 4×`f32`)
3. `m_Offset` (2×`f32`)、`m_Border` (4×`f32`)、`m_PixelsToUnits` (`f32`)、`m_Pivot` (2×`f32`)
4. `m_Extrude` (`u32`)、`m_IsPolygon` (`bool` + 3 字节对齐)
5. `m_RenderDataKey` (16 字节 GUID + `i64`)
6. `m_AtlasTags` (`vector<string>`)
7. `m_SpriteAtlas` (`PPtr`, 12 字节)
8. `m_RD.texture` (`PPtr`, 12 字节) 与 `m_RD.alphaTexture` (`PPtr`, 12 字节)

若未来游戏版本启用了图集或子矩形，`m_Rect` 仍可用于从整张贴图中裁剪目标区域；当 `m_SpriteAtlas` 非空时暂跳过并回退为占位徽标。

### 3.2 `Texture2D`（类 ID 28）

与 Unity 早期版本相比，Unity 6000.3 在 `m_ForcedFallbackFormat` 之后不再单独写入 `m_DownscaleFallback` / `m_IsAlphaChannelOptional` 字节。已验证顺序如下：

1. `m_Name` (`string`)
2. `m_ForcedFallbackFormat` (`i32`)
3. `m_Width`、`m_Height`、`m_CompleteImageSize`、`m_MipsStripped`、`m_TextureFormat`、`m_MipCount`（6×`i32`）
4. `m_IsReadable`、`m_IsPreProcessed`、`m_IgnoreMipmapLimit`（3×`u8` + 1 字节对齐）
5. `m_MipmapLimitGroupName` (`string`)
6. `m_StreamingMipmaps` (`u8` + 3 字节对齐)、`m_StreamingMipmapsPriority` (`i32`)
7. `m_ImageCount`、`m_TextureDimension`（2×`i32`）
8. `m_TextureSettings`（6×`i32`：FilterMode、Aniso、MipBias、WrapU、WrapV、WrapW）
9. `m_LightmapFormat`、`m_ColorSpace`（2×`i32`）
10. `m_PlatformBlob` (`vector<u8>`，按 4 字节对齐)
11. `image data` (`vector<u8>`，按 4 字节对齐)
12. `m_StreamData`：`offset` (`u64`)、`size` (`u32`)、`path` (`string`)

像素数据优先取内联 `image data`；为空时按 `m_StreamData.path`（仅取文件名并限制在 `Deskrawl_Data` 目录内，拒绝路径穿越）从对应 `.resS` 文件读取 `[offset, offset + size)`。

### 3.3 贴图格式支持范围与回退

| Unity `TextureFormat` | 含义 | 本机物品图标数量 | 支持状态 |
| --- | --- | --- | --- |
| `4` | RGBA32（未压缩，4 字节/像素） | 3 | 支持 |
| `10` | DXT1 / BC1（8 字节/4×4 块） | 1 | 支持 |
| `12` | DXT5 / BC3（16 字节/4×4 块） | 618 | 支持 |
| 其他格式 | — | 0 | 暂不支持；记录统计并回退占位徽标，不阻断目录构建 |

坐标方向：Unity 贴图原点在左下角，PNG 原点在左上角，编码前做垂直翻转。超过 `128×128` 的贴图按等比例盒式滤波下采样到不超过 `128×128`，以控制缓存体积与前端渲染开销。

## 4. 非装备细分类与真实品质

### 4.1 枚举与数量分布（本机版本）

- `ItemType`：`Material` (1)、`Consumable` (2)、`Equipment` (3)、`RandomEquipment` (4)、`Rune` (5)、`Gem` (6)、`Commodity` (7)。
- `ItemRarity`：`Common` (0)、`Uncommon` (1)、`Rare` (2)、`Legendary` (3)、`Divine` (4)、`RuneSet` (5)。
- `ItemEffect`：`None` (0)、`UnlockSlave` (1)、`OpenChest` (2)、`TempBuff` (3)。
- `BuffCategory`：`None` (0)、`CombatPotion` (1)、`UtilityPotion` (2)、`Food` (3)。

701 个物品定义在 `(ItemType, ItemRarity)` 上均有真实固有品质分布（例如符文包含 `RuneSet` 品质共 120 项，消耗品与材料分布在多个品质档位），因此快照与预览不得将非装备的 `base_rarity` 缺省归为普通。

### 4.2 结构化细分类规则

在 `deskrawl-game` 运行时按以下优先级从物品定义字段推导 `ItemCategory`（不依赖本地化文本或硬编码资源名）：

1. `ItemType::Equipment` → `equipment`
2. `ItemType::RandomEquipment` → `random_equipment`
3. `ItemType::Gem` → `gem`
4. `ItemType::Rune` → `rune`
5. 被 `FishCatchEntry.Fish` 引用的物品 → `fish`
6. `ItemEffect::OpenChest` → `chest`
7. `ItemEffect::UnlockSlave` → `rein`（缰绳）
8. `ItemEffect::TempBuff` 或 `ItemType::Consumable` → `consumable`（消耗品/药水）
9. `ItemType::Commodity`（无临时增益效果）→ `gold_bar`（金条/商品；注：M10b 硬保护亦结合该类别判断）
10. `ItemType::Material` → `material`（合成/入场材料）
11. 其他 → `other`

> 说明：开光石等特殊材料在游戏 metadata 中未设为独立 `ItemType` 枚举值；因此 `ItemCategory` 保留 `reveal_stone` 枚举变体以供规则与未来结构识别扩展（当后续版本或结构规则可唯一识别时自动归入，否则归为 `material`）。

## 5. 品质颜色配置

`GraphicsConfig`（继承 `UnityEngine.ScriptableObject`）包含字段：`RarityCommon`、`RarityUncommon`、`RarityRare`、`RarityLegendary`、`RarityDivine`、`RarityRuneSet`、`BlackMistColor`，类型均为 `UnityEngine.Color`（4×`f32` RGBA，共 16 字节）。

识别策略：不写死类名或偏移，在 `UnityEngine.ScriptableObject` 派生类型中查找同时含有上述 6 个 `Rarity*` `UnityEngine.Color` 字段的类型，经 `script_layout`（扩展支持 `UnityEngine.Color` 为定长 16 字节）读取。仅接受各分量均为有限数且处于 `[0.0, 1.0]` 的颜色，转换为 `#rrggbb` 小写十六进制写入运行时目录缓存 `ItemCatalog.rarity_colors`（键为 `ItemRarity` 常量名及 `BlackMist`）。

## 6. 缓存与安全边界

- 物品目录缓存 `<数据目录>\runtime\item-catalog.json` 升至 `schema: 5`，新增可选字段 `rarity_colors` 与 `item_categories`；旧缓存因 schema 不符自动失效重建。
- 图标缓存位于 `<数据目录>\runtime\item-icons\`，包含 `index.json`（`schema: 1`、与物品目录一致的 `CatalogSource` 来源指纹、图标统计）及 `<asset>.png`。指纹变化或索引损坏时自动清理该目录旧 PNG 并重建。
- `GET /api/v1/catalog/icon/{asset}` 严格走现有 Host/Origin/`X-Assistant-Token` 中间件与安全响应头；`asset` 仅允许 `[A-Za-z0-9._-]`（长度 1–128，不以 `.` 开头，不含 `..`），拒绝任何路径穿越字符；缺失时返回 `404`。
- 前端通过 `fetch` 携带 `X-Assistant-Token` 获取 PNG 并转为 `data:image/png;base64,...` 内存缓存（契合 `img-src 'self' data:` CSP），失败或缺失时回退为原创纯 SVG/文字徽标；运行时品质颜色经 `CSSStyleSheet`（Constructable Stylesheets）覆盖 `--tier-*` 变量，不使用内联 `style` 属性或 `innerHTML`。
