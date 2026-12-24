# 适配包规范 GAP v1（草案）

GAP（Game Adaptation Package）描述“如何在某个游戏版本的进程中找到并解释物品数据”。它只包含结构描述（类型布局、静态入口、枚举值），**不包含**游戏的名称、文本、图片或可执行代码。

适配数据有两种来源：

1. **本机生成**：`deskrawl-adapt generate` 从用户本机游戏文件解析得到，标记 `origin: local`，不需要签名。
2. **签名包**：他人生成并签名的 zip，用于没有运行 `generate` 的用户。必须通过本规范的全部校验。

## 1. 容器

- 标准 zip。条目压缩方式只能是 stored（0）或 deflate（8）。
- 禁止：目录条目、加密条目、符号链接（外部属性中的 Unix 文件类型必须是 0 或普通文件）、重复名称、绝对路径、包含 `..` 或反斜杠的路径。
- 只允许下列条目，缺一或多一都拒绝：

```
manifest.json
signatures/<key_id>.sig        （至少 1 个）
data/layouts.json
data/statics.json
data/enums.json
data/actions.json              （可选；缺失时只能使用只读功能）
```

- 大小限制：整包 ≤ 16 MiB；单条目解压后 ≤ 8 MiB；`manifest.json`、`.sig` ≤ 64 KiB；全部条目解压后合计 ≤ 32 MiB。按条目头声明值预检，解压时按实际字节再检。

## 2. JSON 通用要求

- UTF-8，无 BOM。对象内不得有重复键。不得出现 NaN/Infinity。
- 规范化：签名与哈希比较使用 RFC 8785（JCS）规范化后的字节。

## 3. manifest.json

```json
{
  "schema": 1,
  "id": "deskrawl-1.2.0-b123456",
  "revision": 1,
  "origin": "signed",
  "game": {
    "build": "123456",
    "files": {
      "GameAssembly.dll": "<sha256 小写十六进制>",
      "Deskrawl_Data/il2cpp_data/Metadata/global-metadata.dat": "<sha256>"
    }
  },
  "tool": { "min": "0.1.0", "max": null },
  "files": {
    "data/layouts.json": { "sha256": "<sha256>", "size": 12345 }
  },
  "generator": { "name": "deskrawl-adapt", "version": "0.1.0" },
  "created_at": "2026-12-24T00:00:00Z"
}
```

| 字段 | 约束 |
| --- | --- |
| `schema` | 整数，必须为 1 |
| `id` | `^[a-z0-9][a-z0-9.-]{0,79}$` |
| `revision` | 整数 1–1 000 000 |
| `origin` | 包内固定为 `"signed"`；`"local"` 只存在于内存中的本机生成结果 |
| `game.build` | `^[0-9]{1,20}$` 或空字符串 |
| `game.files` | 必须恰好包含上例两个键，值为 64 位小写十六进制 |
| `tool.min` / `tool.max` | 语义化版本 `MAJOR.MINOR.PATCH`；`max` 可为 null；`max` 不得小于 `min` |
| `files` | 键集合必须与包内 `data/` 条目集合完全相同 |
| `created_at` | RFC 3339 UTC |

不允许出现未列出的字段。

## 4. 签名

- 算法 Ed25519（RFC 8032），公钥 32 字节，签名 64 字节。
- 被签名消息：`b"deskrawl-gap/v1\n"` 后接 `JCS(manifest.json)` 的字节。
- `signatures/<key_id>.sig` 内容：

```json
{ "key_id": "alice", "alg": "ed25519", "sig": "<base64 标准编码，带填充>" }
```

- `key_id` 必须与文件名中的 `<key_id>` 相同，满足 `^[a-z0-9][a-z0-9_-]{0,63}$`。

## 5. 信任库

文件 `<数据目录>\config\trust.toml`（数据目录见 `store-spec.md`；CLI 可用 `--trust <file>` 覆盖）：

```toml
[[keys]]
id = "alice"
label = "Alice 的社区包签名密钥"
public_key = "<base64 32 字节>"
added_at = "2026-12-24T00:00:00Z"
```

- 内置一把项目适配包公钥作为默认信任项（D-014），`id = "deskrawl-auto-project"`，用户可删除；删除后不会自动恢复。新增公钥必须由用户在界面或 CLI 中显式确认。
- 加载策略：至少 1 个签名的 `key_id` 在信任库中且验签通过。验签失败的签名（即使另有通过的签名）也使整个包被拒绝。

## 6. 加载校验（任何一步失败即拒绝，没有降级路径）

1. 容器限制（第 1 节）。
2. JSON 与 manifest 约束（第 2、3 节）。
3. 签名（第 4、5 节）。
4. 每个 `data/` 条目的大小与 SHA-256 等于 `manifest.files`。
5. 当前助手版本在 `tool` 范围内。
6. 用户本机游戏文件的 SHA-256 等于 `game.files`（流式计算；计算前后文件大小与修改时间不变）。
7. 连接游戏后，逐项核对运行时类型的字段名、偏移、token 与 `layouts.json` 一致（见 M3/M5）。

解码后的数据只保存在内存中，不写入磁盘。

## 7. 来源

| 来源 | 形式 | 说明 |
| --- | --- | --- |
| 文件 | `file:<zip 路径>` | 用户选择的本地 zip |
| 目录 | `dir:<目录>` | 已解开的包目录，供开发者使用；校验与 zip 完全相同 |
| 远程 | `https://...` | 用户配置的 URL 列表，默认为空。只接受 HTTPS；禁止跳转；响应 ≤ 16 MiB；超时 30 秒；不发送任何设备或客户端标识 |

## 8. data 文件结构

### layouts.json

```json
{
  "types": [
    {
      "key": "inventory",
      "namespace": "",
      "name": "<metadata 中的类型名>",
      "fields": [
        { "name": "<字段名>", "offset": 56, "type": "<类型全名>", "token": 67108864, "static": false }
      ]
    }
  ]
}
```

`key` 是本项目定义的逻辑名（与游戏中可能被混淆的类型名解耦），清单在 M3 规范中给出。

### statics.json

```json
{ "entries": [ { "key": "inventory_instance", "type_key": "inventory", "field": "<静态字段名>" } ] }
```

### enums.json

```json
{ "enums": [ { "key": "stat_type", "name": "<枚举类型名>", "values": [["<成员名>", 0]] } ] }
```

### actions.json

写操作入口，结构在 M7 规范中定义。

## 9. CLI

```
deskrawl-adapt keygen   --out <私钥文件>                 # 公钥打印到标准输出
deskrawl-adapt generate --game <游戏目录> --out <目录>    # 本机生成，输出未签名目录
deskrawl-adapt pack     <目录> --out <zip>
deskrawl-adapt sign     <zip> --key <私钥文件> --key-id <id>
deskrawl-adapt verify   <zip|目录> [--trust <toml>] [--game <游戏目录>]
deskrawl-adapt inspect  <zip|目录> [--json]
deskrawl-adapt diff     <a> <b>
```

退出码：0 成功；1 校验失败；2 参数错误；3 I/O 错误。私钥文件格式：32 字节种子的 base64，单行；CLI 写私钥时拒绝覆盖已有文件。
