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

进程内执行器的三个批量动作入口（按品质全部分解、商人全部出售、仓库全部存入）。结构与校验规则见 `executor-spec.md` 第 3.5 节，由 `deskrawl-exec-proto` 的 `ActionsFile` 实现。

顶层可选键 `reads`（`executor-spec.md` 第 7 节）是组件自己读取的规则，`schema` 仍为 1：

```json
"reads": {
  "save_busy": {
    "class": { "image": "<程序集镜像名>", "namespace": "<命名空间，可为空>", "name": "<类型名>" },
    "static_field": "<单例静态字段名>",
    "field_offset": 49
  }
}
```

- `save_busy` 必填；`class` 的三个字段与执行器条目的 `class` 规则相同（`namespace` 可为空字符串），`static_field` 非空、无控制字符、不超过 256 字节。
- `field_offset` 是“正在保存”布尔字段的实例偏移，与 `layouts.json` 的约定相同（含对象头）；必须是 1 到 65535 之间的整数。
- 未知键、缺少键与重复键都拒绝。缺少整个 `reads` 的文件仍是合法的 `actions.json`，`verify` 会说明“缺 reads”，但执行器在 `Arm` 时拒绝启用。
- `generate` 用锁定写入同一条结构规则识别存档系统与“忙”字段；候选不是恰好一个、存档系统是嵌套类型或偏移不合规时不输出 `reads`，并在命令输出中说明原因（`actions.json` 照常输出）。

**类型全名约定。** `actions.json` 中方法参数与返回类型（`method.params`、`method.returns`）一律使用运行时 `il2cpp_type_get_name` 的写法，组件逐字比较：

| 情形 | `layouts.json` 等显示写法 | `actions.json` 写法 |
|---|---|---|
| 嵌套类型 | `Fixture.Outer+Inner` | `Fixture.Outer.Inner` |
| 泛型实例 | `System.ValueTuple<System.Int32, System.Int32>` | `System.ValueTuple<System.Int32,System.Int32>` |
| 泛型类型名中的元数 | 去掉 `` `2 `` | 每一段都去掉 `` `N `` |
| 基本类型 | `System.Int32` | `System.Int32` |

`class.namespace` 与 `class.name` 是 `il2cpp_class_from_name` 的参数（类型名不含命名空间与外层类型），不受此约定影响。夹具见 `deskrawl-game` 的 `type_name_conventions_fixture` 测试。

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

## 10. M4 实现细则

### 10.1 范围

M4 交付 `deskrawl-adapt`（库）与 `deskrawl-adapt-cli`（二进制 `deskrawl-adapt`）。HTTP 接口 `/api/v1/adapt*` 在 M6 组装应用时接入，不在 M4 范围。

### 10.2 命令细节

- `generate`：调用 `deskrawl-game` 的布局生成，输出目录包含 `manifest.json`（`origin` 写 `"signed"`，`id` 默认 `deskrawl-<game.build 或 local>-<metadata 哈希前 12 位>`，可用 `--id` 覆盖；`revision` 默认 1）与 `data/layouts.json`、`data/statics.json`、`data/enums.json`。不生成 `signatures/`。`game.build` 从 Steam 应用清单读取，读不到为空字符串。
- `statics.json`：每个持有单例或全局表的逻辑类型一条，`field` 为访问实例所用的静态字段名；没有静态入口的逻辑类型不写。
- `pack`：把目录打成 zip，条目顺序固定（`manifest.json`、`signatures/*` 按名排序、`data/*` 按名排序），时间戳固定为 1980-01-01，使同一内容得到逐字节相同的 zip。打包前按第 1–3 节校验目录（签名可以为空）。
- `sign`：读取 zip，按第 4 节为 manifest 签名，写出新的 zip（原子替换输入文件，或 `--out` 另存）。同一 `key_id` 已有签名时报错，除非 `--replace`。
- `verify`：执行第 6 节第 1–5 步；给出 `--game` 时执行第 6 步。没有签名的包在未指定 `--local` 时视为失败；`--local` 跳过第 3 步并在输出中明确标注“未验证签名”。逐步打印每一步的通过/失败。
- `inspect`：打印 manifest 摘要、每个签名的 `key_id` 及其是否在信任库中、各类型与字段数量；`--json` 输出机器可读结果。
- `diff`：比较两个包的 manifest 与 `data/*` 内容，按逻辑类型列出新增/删除/改变的字段。
- `trust list|add|remove`：管理信任库文件（`--trust` 指定，默认 `<数据目录>\config\trust.toml`）；`add` 需要 `--yes` 或交互确认。

### 10.3 库接口要求

- 每个校验步骤失败时返回能说明“哪一步、什么原因”的错误类型。
- 远程来源（HTTPS）使用 reqwest（rustls，无默认特性），遵守第 7 节限制；库只在调用方显式请求时联网。
- 内置默认信任项通过常量 `BUILTIN_TRUSTED_KEYS` 提供，M4 完成后已写入项目适配包公钥（见 D-017 与 `SECURITY.md`）；代码与测试仍须能处理空列表。

### 10.4 M4 验收

- keygen → generate（真实游戏目录，需 `DESKRAWL_GAME_DIR`，否则用夹具目录）→ pack → sign → verify 全流程通过；同内容两次 pack 字节相同。
- 篡改测试（每项都必须失败且错误指明步骤）：改 manifest 一个字节、改 data 一个字节、错误密钥、`key_id` 与文件名不符、多余条目、缺少条目、目录条目、`..` 路径、超限大小（含声明值与实际值不符）、重复 JSON 键、未知 manifest 字段、工具版本不在范围、游戏指纹不符。
- 对 zip 与 JSON 解析做模糊测试目标（`cargo fuzz` 目录可选；至少提供基于随机字节的属性测试，运行若干千次不 panic）。
