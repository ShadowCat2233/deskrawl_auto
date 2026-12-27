# 存储规范（deskrawl-store，M2；M7 增加第 9–10 节，M8 增加第 11 节，M9c 增加第 12 节）

负责本机数据的位置、读写、备份、恢复、迁移与操作日志。其他 crate 不得直接写数据目录。

## 1. 数据目录

按顺序取第一个有效值：

1. 调用方传入的 `--data-dir <路径>`；
2. 环境变量 `DESKRAWL_AUTO_DATA_DIR`；
3. Windows 已知文件夹 `FOLDERID_LocalAppData`（`SHGetKnownFolderPath`）下的 `deskrawl_auto`。

规则：

- 前两项必须是绝对路径，否则报错 `InvalidDataDir`，不回退到下一项（用户明确指定了却无效，应让用户知道）。
- 环境变量存在但为空字符串视为未设置。
- 目录不存在时创建（含下列子目录）。不得在别处创建文件。

目录结构：

```
<root>/
  .lock                 单写者锁文件
  config/               用户配置文档
  backups/<文档名>/     每个文档的历史备份
  backups/game-saves/   写入前的游戏存档备份（M7，第 9 节）
  logs/                 操作日志 JSONL
  logs/receipts/        写入回执（M7，第 10 节）与托管摘要回执（M8）
  runtime/              可再生的运行时文件（快照缓存等），丢失无害
  runtime/steam-webview/  Steam 登录窗口的 WebView2 数据（M9c，第 12 节），按需创建
```

`config/` 中另有加密文档 `steam-session.bin`（M9c，第 12 节）。

## 2. 单写者锁

`DataDir::lock()` 以独占共享模式（share mode 0）打开 `<root>\.lock` 并在进程存活期间持有句柄。第二个进程获取时返回 `AlreadyLocked`。锁文件内容为持有者 PID 的十进制文本，仅供诊断，不作判断依据。

## 3. 文档

只允许下列固定文档，API 不接受任意文件名或路径：

| 枚举 | 文件 | 格式 | 当前 schema |
| --- | --- | --- | --- |
| `Settings` | `config/settings.json` | JSON | 1 |
| `Rules` | `config/rules.json` | JSON | 1 |
| `Managed` | `config/managed.json` | JSON | 1 |
| `Trust` | `config/trust.toml` | TOML | 1 |
| `AffixCombos` | `config/affix-combos.json` | JSON | 1 |

JSON 文档顶层必须是对象，含整数字段 `"schema"`。TOML 文档顶层含整数键 `schema`。

### 3.1 读取

`load(kind) -> Result<Loaded, StoreError>`：

- 文件不存在：返回 `Loaded::Missing`（调用方使用默认值），不创建文件。
- 解析失败或缺少/非整数 `schema`：返回 `StoreError::Corrupt { kind, reason, backups }`，`backups` 为该文档现有备份 ID 列表（新到旧）。**不得**覆盖、移动或重命名损坏文件。
- `schema` 大于当前版本：返回 `StoreError::TooNew { found, supported }`。此后对该文档的写入一律拒绝（同一 `Store` 实例内），防止旧版本覆盖新版本数据。
- `schema` 小于当前版本：依次执行迁移（第 5 节）后返回迁移结果，并标记 `migrated = true`；**读取本身不写盘**，由调用方决定何时保存。

### 3.2 原子写

`save(kind, value)` 步骤：

1. 序列化为 UTF-8（JSON 使用两空格缩进，末尾换行）。
2. 若目标存在且内容与新内容逐字节相同，直接返回 `Unchanged`，不写盘、不备份。
3. 若目标存在：先按第 4 节备份当前文件；备份失败则整个保存失败，目标保持不变。
4. 在目标同一目录创建 `<文件名>.tmp-<16 位随机十六进制>`，写入全部字节并 `sync_all`。
5. 用 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` 把临时文件替换为目标。
6. 任一步失败：尽力删除本次创建的临时文件，返回错误，目标保持原内容。

同一进程内对同一文档的保存必须串行（互斥锁）。

## 4. 备份

- 位置：`backups/<文档名>/<UTC 时间 YYYYMMDDTHHMMSSZ>-<8 位随机十六进制>.<原扩展名>`，`<文档名>` 为枚举名的小写（如 `rules`）。
- 内容：被替换前文件的逐字节副本，写入方式同 3.2 第 4–5 步（先临时文件再替换）。
- 去重：若该文档最新一份备份与当前文件逐字节相同，不再新建备份。
- **不自动删除任何备份**（项目约束：不批量删除用户数据）。提供 `backup_usage(kind)` 返回数量与总字节，供界面提示用户手动清理。
- `list_backups(kind)` 返回 `BackupInfo { id, created_at, size }`，按时间新到旧；`id` 为文件名，只接受本函数返回过的格式（正则校验），不接受路径。

## 5. 恢复与迁移

### 恢复

`restore(kind, backup_id)`：读取备份内容，先确认能按 3.1 规则解析（损坏的备份拒绝恢复），再按 3.2 原子写入目标（会先备份当前文件，当前文件损坏时也照样逐字节备份）。

### 迁移

- 每个文档维护有序迁移表 `vN -> vN+1`，每一步是纯函数 `fn(Value) -> Result<Value, MigrationError>`，结果必须把 `schema` 设为 `N+1`。
- 迁移必须幂等：对已是当前版本的文档执行迁移不产生任何变化。
- 本里程碑各文档当前版本均为 1，迁移表为空；但迁移框架、`TooNew` 处理与测试必须完整实现（测试可使用测试专用的迁移表）。

## 6. 操作日志（JSONL）

- 文件：`logs/actions-<UTC 日期 YYYYMMDD>.jsonl`，按天分文件，**不自动删除旧文件**。
- 每行一个 JSON 对象：

```json
{"ts":"2026-12-24T06:30:00.123Z","level":"info","category":"rules","event":"rule_saved","message":"保存规则。","fields":{"rule_id":"..."}}
```

| 字段 | 约束 |
| --- | --- |
| `ts` | RFC 3339 UTC，毫秒精度 |
| `level` | `debug` `info` `warn` `error` |
| `category` | `^[a-z][a-z0-9_]{0,31}$` |
| `event` | `^[a-z][a-z0-9_]{0,63}$` |
| `message` | 不超过 2000 个字符，超出截断 |
| `fields` | JSON 对象，可为空 |

- 追加写：以追加模式打开，每条记录一次 `write_all`（含末尾 `\n`），同进程内串行。
- 脱敏：写入前递归检查 `fields`，键名（不区分大小写）包含 `token`、`cookie`、`password`、`secret`、`session`、`credential`、`authorization`，以及（M9c）`steamloginsecure`、`sessionid`、`steamid`、`steam_id` 的值替换为字符串 `"***"`。
- 查询：`query(LogQuery { category?, text?, before?, limit })`，按时间新到旧返回；`limit` 1–500；`text` 对 `message` 做不区分大小写的子串匹配；`before` 为 `ts` 上界（不含）。损坏的行跳过并计入返回结果的 `skipped_lines`，不报错。

## 7. 错误类型

`StoreError`（thiserror）至少包含：`InvalidDataDir`、`AlreadyLocked`、`Io { path, source }`、`Corrupt { kind, reason, backups }`、`TooNew { kind, found, supported }`、`WriteRefused { kind }`、`Migration { kind, from, reason }`、`InvalidBackupId`、`Serialize`；M7 增加 `GameSaveBackup { reason }`、`InvalidReceiptId`、`InvalidReceiptQuery { reason }`、`CorruptReceipt { id, reason }`；M9c 增加 `Secret { kind, reason }`。错误信息为简体中文，包含相关文档名但不泄露文件内容。

## 8. 验收测试（至少）

- 数据目录：三种来源优先级；相对路径与空环境变量；自动创建子目录。
- 锁：第二次获取返回 `AlreadyLocked`；释放后可再获取。
- 原子写：内容相同返回 `Unchanged` 且无备份；新内容产生一份备份；模拟替换失败（例如目标被以独占方式打开）时原文件内容不变且无残留临时文件。
- 损坏：损坏文件读取返回 `Corrupt` 且文件字节未变；可从备份恢复；损坏的备份拒绝恢复。
- `TooNew`：读取后写入被拒绝。
- 迁移：测试迁移表 v1→v2→v3 顺序执行；对当前版本幂等；迁移函数报错时返回 `Migration` 且不写盘。
- 备份：去重；ID 校验拒绝 `..\x`、绝对路径和非本格式名称；不存在自动删除逻辑。
- 日志：脱敏（含嵌套对象）；按天文件名；查询过滤、排序、limit 边界、损坏行跳过；多线程并发追加不产生交错行。
- 游戏存档备份（M7，临时目录中的合成文件）：清单字段与每个文件的 SHA-256 正确；成功后只剩改名后的目录；复制中途失败（源文件被独占打开）、来源为空、不存在、相对路径或没有文件时都报错且不留下任何目录。
- 回执（M7）：ID 格式与按时间排序；写入、覆盖、读取；列表新到旧、`before` 分页、`limit` 边界；损坏文件在列表中带原因、单独读取报错；非法 ID 与非对象内容被拒绝。
- 托管（M8）：摘要回执与写入回执分开列出，ID 校验；`save_managed_as` 不产生备份、schema 不符与版本过新时拒绝。
- 加密文档（M9c）：真实 DPAPI 往返（测试数据）；文件中不出现明文；附加熵不符或内容被改动时解密失败；无法解密时报 `Secret` 且错误信息不含文件内容、文件不变；不产生备份与临时文件残留；删除与 `steam-webview` 清理。

## 9. 游戏存档备份（M7）

`write-spec.md` 1.3 第 3 步要求每个 apply 批次写入前备份游戏存档。存档目录由 `deskrawl-game` 在运行时得出，由 `deskrawl-app` 传入；复制在本 crate 完成，其他 crate 不直接写数据目录。

`Store::backup_game_saves(sources, context) -> GameSaveBackup { id, path, files, bytes }`：

- `sources` 必须是存在的绝对目录路径；为空、不存在或不是绝对路径时报 `GameSaveBackup`。源文件只读打开。
- ID 为 `<UTC 时间 YYYYMMDDTHHMMSSZ>-<8 位随机十六进制>`，与已有目录或临时目录重名时换一个。
- 先在 `backups/game-saves/.tmp-<id>/` 下按 `s<来源序号>/<相对路径>` 复制全部文件（递归，最多 16 层，不跟随符号链接与目录联接），边复制边计算 SHA-256，每个文件 `sync_all`。
- 单个文件复制前后的大小或修改时间不同时重试一次，仍不同则失败（游戏可能正在保存）。
- 全部复制完成后写入 `manifest.json`：`{schema:1, id, created_at, context, sources:[{dir, path}], files:[{path, size, modified, sha256}]}`。一个文件都没有时失败。
- 最后把临时目录重命名为 `<id>`。任一步失败都删除本次的临时目录（只删本次创建的目录），返回错误。
- **不自动删除任何游戏存档备份。**

## 10. 写入回执（M7）

- 位置：`logs/receipts/<id>.json`，`<id>` 为 `<UTC 时间 YYYYMMDDTHHMMSSmmmZ>-<8 位随机十六进制>`，字典序即时间序。`Store::new_receipt_id()` 生成，`is_receipt_id` 校验；不接受路径。
- `write_receipt(id, value)`：内容必须是 JSON 对象；两空格缩进，按 3.2 原子写，同一 ID 可覆盖（持久化观察结束后更新）；同进程内串行。
- `read_receipt(id)`：不存在返回 `None`；损坏返回 `CorruptReceipt`，不改动文件。
- `list_receipts(limit, before)`：`limit` 1–200；`before` 为回执 ID 上界（不含）；新到旧返回 `ReceiptFile { id, content }`，损坏文件的 `content` 为原因说明，不报错；其他文件忽略。
- 回执内容由 `deskrawl-app` 决定（`write-spec.md` 1.6），本 crate 不解释。**不自动删除任何回执。**
- **托管摘要回执（M8）**：
  - 同一目录下的 `managed-<id>.json`，`<id>` 同上；`is_managed_receipt_id` 校验；
  - `write_receipt`、`read_receipt` 同时接受两种 ID；
  - `list_receipts` 只列写入回执；`list_managed_receipts(limit, before)` 只列托管摘要回执，`before` 也必须是托管摘要回执 ID。

## 11. 托管文档（M8）

`config/managed.json`（schema 1）由 `deskrawl-managed` 定义字段（`managed-spec.md`），本 crate 不解释内容。

- 托管状态在每次状态转换时写入。逐次备份会无限增长，而第 4 节不允许自动删除备份，因此提供 `save_managed_as(value)`：
  - 只用于 `Managed`；
  - 按 3.2 原子写，但跳过第 3 步的备份；
  - 其余规则不变：schema 必须为当前版本，版本过新的文件拒绝覆盖，内容相同返回 `Unchanged`。
- 文档损坏或版本过新时，读取规则同 3.1；应用层以默认值运行，不覆盖文件。

字段（缺省字段取默认值；`settings` 拒绝未知字段）：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `schema` | 整数 | 固定为 1 |
| `settings.action` | `salvage` \| `sell` \| `deposit` | 请用户执行的批量操作；默认 `deposit`（唯一不消耗物品的操作） |
| `settings.salvage_rarity` | 字符串或 `null` | 分解的品质常量名；`action` 为 `salvage` 时必填 |
| `settings.await_timeout_minutes` | 1–60 | 等待用户的超时，默认 10 |
| `settings.max_cycles` | 0–10000 | 完成多少轮后停止；0 不限（默认） |
| `settings.time_budget_minutes` | 0–10080 | 运行多少分钟后停止；0 不限（默认） |
| `state.status` | 字符串 | `idle`、`checking`、`observing`、`planning`、`executing`、`awaiting_user`、`verifying`、`paused`、`rolling_back`、`stopped` |
| `state.reason` | 字符串或 `null` | 暂停或停止的原因 |
| `state.stop` | 字符串或 `null` | 停止的结果：`cycle_limit`、`time_budget`、`user_stopped`、`rolled_back`、`rollback_incomplete`、`critical`、`failed` |
| `state.step` | 整数或 `null` | `executing` 中的步骤序号 |
| `state.cycles`、`state.rounds` | 整数 | 本次运行完成的轮数；累计开始的轮数（轮次序号） |
| `state.run_started_at`、`state.run_started_ms`、`state.game_build` | | 本次运行的开始时间（文本与 Unix 毫秒）与游戏版本 |
| `state.round` | 对象或 `null` | 进行中的一轮，与轮次回执的 `round` 相同（`api.md`） |
| `state.last_plan` | 对象或 `null` | 最近一次计划 |
| `state.baseline` | 字符串或 `null` | 上一轮结束时的背包摘要（不可逆的散列，只用于比较） |
| `state.waiting`、`state.waiting_since_ms` | | 正在等待的短暂条件 |
| `state.updated_at` | 字符串 | 最近一次改变的时间 |

程序启动时，`state.status` 为运行中或 `paused` 的一律恢复为 `paused`（原因写明“程序重启”），其余恢复为 `idle`；不会自动继续。文档不含 uid 原文与内存地址。

## 12. 加密文档（M9c）

`steam-spec.md` 第 2 节要求新增二进制、不备份的 `SteamSession` 文档。它与第 3 节的文档差别很大（不是文本、不做 schema 迁移、不备份、读取需要解密），因此没有加进 `DocumentKind`，而是单独的枚举 `SecretDocument`：

| 枚举 | 文件 | 附加熵 |
| --- | --- | --- |
| `SteamSession` | `config/steam-session.bin` | `deskrawl_auto/steam-session/v1` |

- `save_secret(kind, bytes)`：用 `CryptProtectData`（当前 Windows 用户、`CRYPTPROTECT_UI_FORBIDDEN`、上表附加熵）加密，再按 3.2 第 4–6 步原子写入。**不备份**（敏感数据不应产生多份副本），也不比较内容。
- `load_secret(kind)`：文件不存在返回 `None`；用 `CryptUnprotectData` 解密，失败（文件损坏、附加熵不符、不属于当前 Windows 用户）返回 `StoreError::Secret { kind, reason }`，不改动文件。明文放在 `Zeroizing<Vec<u8>>` 中，丢弃时清零；系统返回的明文缓冲区释放前也会清零。
- `delete_secret(kind)`：删除该文件，返回原先是否存在。这是对用户明确指令（退出登录）的单文件删除。
- 明文格式由调用方决定（`SteamSession` 为 `deskrawl-steam` 定义的 JSON，`schema` 为 1），本 crate 不解释。
- `clear_steam_webview()`：删除整个 `runtime/steam-webview/`（Steam 登录窗口独立的 WebView2 用户数据目录，属于可再生的运行时数据），返回目录原先是否存在。
- DPAPI 调用只在 `sys.rs` 中，每个 `unsafe` 块都有 SAFETY 注释。
