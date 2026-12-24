# 存储规范（deskrawl-store，M2）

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
  logs/                 操作日志 JSONL
  runtime/              可再生的运行时文件（快照缓存等），丢失无害
```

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
- 脱敏：写入前递归检查 `fields`，键名（不区分大小写）包含 `token`、`cookie`、`password`、`secret`、`session`、`credential`、`authorization` 的值替换为字符串 `"***"`。
- 查询：`query(LogQuery { category?, text?, before?, limit })`，按时间新到旧返回；`limit` 1–500；`text` 对 `message` 做不区分大小写的子串匹配；`before` 为 `ts` 上界（不含）。损坏的行跳过并计入返回结果的 `skipped_lines`，不报错。

## 7. 错误类型

`StoreError`（thiserror）至少包含：`InvalidDataDir`、`AlreadyLocked`、`Io { path, source }`、`Corrupt { kind, reason, backups }`、`TooNew { kind, found, supported }`、`WriteRefused { kind }`、`Migration { kind, from, reason }`、`InvalidBackupId`、`Serialize`。错误信息为简体中文，包含相关文档名但不泄露文件内容。

## 8. 验收测试（至少）

- 数据目录：三种来源优先级；相对路径与空环境变量；自动创建子目录。
- 锁：第二次获取返回 `AlreadyLocked`；释放后可再获取。
- 原子写：内容相同返回 `Unchanged` 且无备份；新内容产生一份备份；模拟替换失败（例如目标被以独占方式打开）时原文件内容不变且无残留临时文件。
- 损坏：损坏文件读取返回 `Corrupt` 且文件字节未变；可从备份恢复；损坏的备份拒绝恢复。
- `TooNew`：读取后写入被拒绝。
- 迁移：测试迁移表 v1→v2→v3 顺序执行；对当前版本幂等；迁移函数报错时返回 `Migration` 且不写盘。
- 备份：去重；ID 校验拒绝 `..\x`、绝对路径和非本格式名称；不存在自动删除逻辑。
- 日志：脱敏（含嵌套对象）；按天文件名；查询过滤、排序、limit 边界、损坏行跳过；多线程并发追加不产生交错行。
