# 应用规范（deskrawl-app 与 M6 接口，v0.1 只读版）

M6 交付第一个可用版本：连接游戏、显示背包与仓库（中文物品名）、编辑规则并预览命中结果、管理适配与信任库、查看日志、修改设置。**不含任何对游戏的写操作**（M7）。

M6 分两步：

- **M6a**：`deskrawl-app` 后端与窗口外壳、`deskrawl-http` 路由扩展、第 3 节全部接口、发布签名命令。
- **M6b**：原创前端（第 5 节）与发布包（第 6 节）。

## 1. 可执行文件 `deskrawl_auto`

### 1.1 命令行（clap）

| 参数 | 说明 |
| --- | --- |
| `--port <n>` | 默认 38417；`0` 由系统分配 |
| `--data-dir <路径>` | 见 `store-spec.md` 第 1 节 |
| `--game-dir <路径>` | 覆盖游戏安装目录自动定位 |
| `--no-window` | 只运行本机服务，不创建窗口；把首页地址打印到标准输出。用于测试与无窗口环境 |
| `--offline` | 本次运行禁止一切远程请求（覆盖设置） |

- 没有隐藏参数。Release 与 Debug 构建行为一致。
- `windows_subsystem = "windows"`：只在 Release 构建且未指定 `--no-window` 时不弹出控制台。`--no-window` 运行时需要能看到标准输出：若进程没有控制台，用 `AttachConsole(ATTACH_PARENT_PROCESS)` 附着到父进程的控制台。

### 1.2 启动顺序

1. 解析参数，解析数据目录并获取单写者锁。锁已被占用：说明已有实例在运行，转第 1.3 节。
2. 加载 `settings`、`rules`。文档损坏时不覆盖：用默认值运行，并在状态中报告 `Corrupt`，界面提示用户从备份恢复。
3. 绑定 HTTP 服务。端口被占用时报错退出，并给出中文说明；不自动换端口。
4. 创建窗口（tao + wry），加载 `http://127.0.0.1:{port}/`。
5. 窗口关闭：优雅停止服务，释放锁后退出。

### 1.3 单实例

- 名称：`Local\deskrawl_auto-activate-<数据目录规范化路径 SHA-256 前 16 位十六进制>`。
- 第一个实例创建这个命名事件，并在后台线程等待它。
- 第二个实例发现锁被占用时，打开同名事件并 `SetEvent`，然后以退出码 0 退出。
- 第一个实例收到事件后，恢复窗口、置前并聚焦。
- `--no-window` 模式下收到事件时，只打印一行提示。
- 打开事件失败（例如旧实例正在退出）：提示“助手已在运行”并以退出码 1 退出。

### 1.4 窗口

- tao + wry（WebView2）。标题为 `deskrawl_auto`，初始大小 1280×800，最小 960×600，记住上次的位置与大小（存入 `settings.window`）。
- 未安装 WebView2 运行时：用 `MessageBoxW` 给出中文说明和微软官方下载页地址，以退出码 1 退出。不自动下载。
- WebView 只允许导航到 `http://127.0.0.1:{port}/` 下的地址。其他地址一律拦截，不在外部浏览器中打开。
- 关闭开发者工具：Release 构建中禁用；Debug 构建中允许。这是唯一与构建类型有关的差异，只影响调试，不影响功能。
- 窗口图标：原创的简单 SVG/ICO，放在仓库中，不得使用游戏或原项目的图像。

## 2. 应用状态

后端持有一个 `AppState`，由 `Arc` 共享，内部按需加锁：

- `game`：
  - `Disconnected`、`Connecting`、`Connected { pid, game_build }` 或 `Failed { message }`；
  - 最近一次快照及其时间。
- `catalog`：物品目录（M5b）。连接后在后台加载，缓存于 `<数据目录>\runtime\item-catalog.json`。
- `adapt`：当前布局来源。`local` 表示本机由游戏文件生成，这是默认值；`package { id, revision, signer }` 表示加载了适配包。
- `monitor`：是否开启定时刷新快照，以及刷新间隔（2–60 秒，默认 5 秒）。
- `operation`：当前耗时操作，同一时间最多一个；新请求返回 409 `busy`。

**游戏访问的隔离**：所有游戏读取在专用阻塞线程中执行（`spawn_blocking` 或独立线程加通道），不得阻塞 HTTP 运行时。

**测试替身**：游戏访问通过 trait `GameBackend` 抽象：

```text
trait GameBackend: Send + Sync {
  fn connect(&self, pid: Option<u32>) -> Result<ConnectInfo, AppError>;
  fn snapshot(&self) -> Result<deskrawl_core::Snapshot, AppError>;
  fn catalogs(&self) -> Result<(EnumCatalog, Option<ItemCatalog>), AppError>;
  fn disconnect(&self);
}
```

（M7 起增加写操作方法，见第 8 节。）

- 真实实现包装 `GameConnection`。
- 测试实现使用 `deskrawl-core` 测试夹具风格的虚构数据。
- 接口集成测试全部使用测试实现，不依赖游戏。

**适配包与连接的关系**：

- 默认用本机游戏文件生成布局；这一步总是可行，不依赖网络和签名。
- 用户加载了适配包时，按 `gap-spec.md` 校验第 1–6 步，连接时再执行第 7 步（运行时布局核对）。任一步失败都拒绝使用该包，并回退到本机生成，状态中说明原因。
- 若 `GameConnection` 目前不接受外部布局，在 `deskrawl-game` 中增加接受 `Layouts` 的连接入口；现有入口行为不变。

## 3. 接口（M6 范围）

`api.md` 第 3–6 节的安全规则全部适用，所有接口都需要令牌。响应均为 JSON。耗时操作返回 `202 {"operation_id"}`，结果经 SSE 与 `GET /api/v1/state` 获得。

### 3.1 路由扩展

`deskrawl-http` 新增：

- 让调用方把一个 axum `Router`（带状态）挂到 `/api/v1/` 下的方法；
- 安全中间件、响应头与错误格式统一套用到这些路由上；
- 现有 M1 路由与测试保持不变。

`deskrawl-http` 不依赖 `deskrawl-app`；具体路由由 `deskrawl-app` 实现，或放在 `deskrawl-http` 内由 trait 注入，两者任选，但必须满足依赖表。

### 3.2 接口表

| 方法 | 路径 | 请求 | 响应 |
| --- | --- | --- | --- |
| GET | `/api/v1/state` | — | `{game, monitor, operation, adapt, catalog:{status, languages}, documents:{settings, rules}（ok/corrupt/too_new）, write_allowed, write_blockers, writes}`（M7 起 `write_allowed` 为实际值，见第 7 节） |
| GET | `/api/v1/events` | — | SSE。事件 `state`（state 变化时推送完整 state）、`operation`（`{id, kind, status: running\|done\|failed, message, receipt?}`）、`snapshot`（只推送 `{captured_at}`，界面再拉取）、`receipt`（M7：`{id, persistence}`，持久化观察结束时推送）。每 15 秒发送一次注释心跳 |
| POST | `/api/v1/game/connect` | `{pid?}` | 202 |
| POST | `/api/v1/game/disconnect` | `{}` | `{ok:true}` |
| POST | `/api/v1/game/refresh` | `{}` | 202；重新读取快照 |
| GET | `/api/v1/game/snapshot` | — | `{snapshot, preview}`。`preview` 是当前规则的预览，按设置的语言加上显示名（`label_preview`）。未连接时返回 409，code 为 `not_connected` |
| GET | `/api/v1/catalog` | — | `{enums:{kind:[{name,value,label?}]}, languages, language}`。供规则编辑器的下拉框使用：属性、品质、物品类型与装备部位的 `label` 来自物品目录（见 `catalog-spec.md`），其他枚举只有常量名 |
| GET | `/api/v1/rules` | — | 规则文档，以及每条规则的编译状态 `{id, valid, errors}` |
| POST | `/api/v1/rules/save` | `{rule, expected_revision}` | 新增或按 `id` 替换一条规则。先按 `core-spec.md` 校验，包括可达性；失败返回 400，code 为 `rule_invalid`，附 `errors:[{path,message}]`。成功时经 store 原子保存（自动备份），返回 `{rule, revision}` |
| POST | `/api/v1/rules/delete` | `{ids, expected_revision}` | 全部存在才删除，否则不改动，返回 404 |
| POST | `/api/v1/rules/reorder` | `{ids, expected_revision}` | `ids` 必须是现有全部规则 id 的一个排列 |
| POST | `/api/v1/rules/import` | `{document, mode: append\|replace, expected_revision}` | 整份文档先完整校验。`append` 时 id 冲突的规则自动改名为新 id 并在响应中列出。返回 `{imported, renamed}` |
| POST | `/api/v1/rules/capacity` | `{affix_capacity, expected_revision}` | 整体替换词条容量（M6b）；现有规则随之重新校验可达性，错误路径相对整份文档（如 `rules[0].min_hits`）。日志事件 `capacity_saved`。返回 `{affix_capacity, revision}` |
| GET | `/api/v1/rules/export` | — | 规则文档本身，`Content-Disposition: attachment; filename="rules.json"` |
| POST | `/api/v1/rules/preview` | `{rule}` | 单条规则（未保存的草稿）对当前快照的预览，不写盘 |
| GET | `/api/v1/adapt` | — | `{source, package?, steps?, sources:[...]}` |
| POST | `/api/v1/adapt` | `{action: load\|unload\|verify, source?}` | `load`/`verify` 返回 202，`source` 格式同 `gap-spec.md` 第 7 节。`https:` 来源在离线时返回 410，code 为 `disabled` |
| GET | `/api/v1/adapt/trust` | — | 信任库列表 |
| POST | `/api/v1/adapt/trust` | `{action: add\|remove, id, public_key?, label?, confirm:true}` | 必须带 `confirm:true`，否则返回 400 |
| POST | `/api/v1/monitor` | `{enabled, interval_secs?}` | `{monitor}` |
| GET | `/api/v1/settings` | — | settings 文档 |
| POST | `/api/v1/settings` | `{settings, expected_revision}` | 整份校验后保存 |
| POST | `/api/v1/settings/reset` | `{section}` | 重置前先备份 |
| POST | `/api/v1/settings/open-folder` | `{}` | 用资源管理器打开数据目录根，不接受路径参数 |
| GET | `/api/v1/logs` | `?category&query&before&limit` | 对应 store 的日志查询 |
| POST | `/api/v1/window/activate` | `{}` | 窗口模式下把窗口置前；`--no-window` 模式返回 410 |

- **并发保护 `revision`**：每个文档的 `revision` 是当前文件内容 SHA-256 的前 16 位十六进制。`expected_revision` 不符时返回 409，code 为 `conflict`，防止两个界面互相覆盖。
- **操作日志**：保存、删除、导入、加载适配、修改信任库都写入操作日志，类别分别为 `rules`、`adapt`、`settings`。
- **新增错误码**：`not_connected`（409）、`conflict`（409）、`rule_invalid`（400）。这些码同时补进 `api.md` 第 5 节。

### 3.3 settings 文档（schema 1）

```json
{
  "schema": 1,
  "language": null,
  "monitor": { "enabled": false, "interval_secs": 5 },
  "network": { "enabled": true },
  "adapt": { "sources": [] },
  "window": { "x": null, "y": null, "width": 1280, "height": 800, "maximized": false, "close_to_tray": false },
  "writes": { "allow_online": false },
  "update": { "repository": "", "auto_check": false },
  "hotkeys": { "toggle_window": null }
}
```

- `language` 为 `null` 时，使用 `catalog-spec.md` 规定的默认语言。
- `update`、`hotkeys` 与 `window.close_to_tray`（M9a）的含义见 `m9-spec.md` 第 1.1、2 节与 `api.md` 第 11 节。`repository` 为空时不检查更新；`toggle_window` 保存为规范写法（如 `Ctrl+Alt+D`）。两者都可按区块重置。
- `writes.allow_online`（M7，`write-spec.md` 1.2）默认 `false`。`POST /api/v1/settings` 把它从 `false` 改为 `true` 时，请求必须带 `confirm_allow_online: true`，否则返回 400；改动记入操作日志（事件 `allow_online_enabled`）。可按区块 `writes` 重置。
- `network.enabled = false` 与命令行 `--offline` 等效，可以随时切换。
- 远程来源列表默认为空，因此默认配置下程序不发出任何网络请求（见 `privacy.md`）。
- 未知字段拒绝；缺失字段取默认值。

## 4. 发布签名命令（M6a）

`deskrawl-adapt` 新增两个子命令，用于发布包，与适配包签名分开：

```
deskrawl-adapt release-sign   --key <私钥> --in <SHA256SUMS> --out <SHA256SUMS.sig>
deskrawl-adapt release-verify --public-key <base64> --in <SHA256SUMS> --sig <SHA256SUMS.sig>
```

- 签名内容为 `b"deskrawl-release/v1\n"` 加上文件原始字节，算法 Ed25519。签名文件是 64 字节签名的标准 base64，单行。
- 定义域前缀与适配包签名的前缀不同，所以一种签名不能冒充另一种。
- 发布公钥写入 `deskrawl-updater`（M9）与 `SECURITY.md`（已公布）。M6 只提供命令和测试。

## 5. 前端（M6b）

原创的原生 JS 与 CSS，无构建链，内嵌进二进制。禁止使用原项目或游戏的任何界面文本、样式、图像、字体与图标。系统字体栈，配色自定。

- **页面**（单页、标签切换）：
  - **背包**：连接状态与按钮；背包与仓库两个网格。每个格子显示：
    - 中文名、品质（以颜色区分）、等级、锁定标记、预览结果徽标（命中规则、未知、无）；
    - 悬停或点击时展开详情：词条列表（属性显示名与数值）、规则判定解释。

    提供筛选条件：仅命中、仅未知、按品质。
  - **规则**：列表（可拖动或用按钮排序；启用开关；有效性提示）和编辑器。
    - 编辑器的下拉框选项来自 `/catalog`，属性显示中文名。
    - 条件运算有 `≥`、`≤`、区间三种；命中数量用步进器设置。
    - 保存时逐条显示后端返回的错误路径与信息，包括可达性错误。
    - “预览”按钮调用 `/rules/preview`，显示命中的格子。
    - 提供导入与导出。
  - **适配**：当前来源、校验步骤结果、来源管理、信任库管理（添加时要求二次确认）。
  - **日志**：分类筛选、搜索、分页。
  - **设置**：语言（表中全部语言）、监控开关与间隔、网络开关、打开数据目录、按区块重置。
- **事件**：订阅 `/events`。连接断开时指数退避重连，最长 30 秒。`EventSource` 不能附加 `X-Assistant-Token` 请求头，因此实现改用 `fetch` 读取响应流并按 SSE 格式自行解析（M6b 实现决定）。
- **令牌**：令牌失效（`session_expired`）时，整页显示“会话已失效，请重新打开助手页面”。
- **安全**：
  - 只用 `textContent` 或 DOM API 插入文本，不使用 `innerHTML` 拼接数据；
  - 不使用 `eval`、内联脚本或内联事件处理器，以符合 CSP。
- **无障碍**：按钮有可读标签，键盘可以操作标签页与网格，颜色之外另有文字或图形提示品质。
- **测试**：
  - 前端逻辑中的纯函数（格式化、筛选、错误映射）放在独立模块，用 Node 内置的 `node:test` 运行。不引入 npm 依赖，测试命令写入 CI。
  - 端到端测试：启动 `deskrawl_auto --no-window --data-dir <临时目录>`。

## 6. 发布包（M6b）

- 脚本 `scripts/package-release.ps1`（PowerShell 5 兼容），在干净工作区中执行：
  1. 运行全部质量门槛；
  2. `cargo build --release --locked`；
  3. 组装 `dist/deskrawl_auto-<版本>-windows-x64/`。内容：`deskrawl_auto.exe`、`deskrawl-adapt.exe`、`LICENSE-MIT`、`LICENSE-APACHE`、`README.md`、`README.en.md`（若有）、`CHANGELOG.md`、`THIRD_PARTY_LICENSES.md`；
  4. 打成 zip；
  5. 生成 `SHA256SUMS`，覆盖 zip。
- `THIRD_PARTY_LICENSES.md` 由脚本根据 `cargo metadata` 生成：列出每个依赖的名称、版本、许可证表达式与仓库地址，附各许可证的全文。不得手写，也不得遗漏。
- 签名不在脚本中自动进行，因为私钥不在仓库机器的默认位置。维护者运行 `deskrawl-adapt release-sign` 生成 `SHA256SUMS.sig`，并用 `release-verify` 核对。
- `dist/` 加入 `.gitignore`。
- 文档 `docs/release.md` 写明：
  - 发布步骤；
  - 用户如何校验下载：先用公钥验证 `SHA256SUMS.sig`，再核对 zip 的 SHA-256；
  - 可复现构建的说明：工具链版本、`--locked`、构建环境。

## 7. 验收

- **M6a**：
  - 第 3 节每个接口都有集成测试（测试替身），覆盖：成功、令牌缺失、`revision` 冲突、`busy`、`not_connected`、离线时的 `https:` 来源、规则校验失败返回的错误路径。
  - 单实例：第二个进程把窗口激活后以 0 退出（测试使用 `--no-window` 与临时数据目录）。
  - `release-sign` / `release-verify` 往返；篡改文件或签名、用适配包签名冒充发布签名，都会失败。
  - 实机：游戏运行时用 `--no-window` 启动，用 curl 依次调用 connect、state 与 snapshot。快照中有物品的格子都有中文名；预览结果与 `snapshot --rules` 示例一致。
- **M6b**：
  - 用浏览器打开 `--no-window` 模式下的首页（`Host` 为 `127.0.0.1:{port}`），完成：连接、查看背包、新建规则、触发可达性报错、保存、预览、导出、切换语言，并截图记录。
  - 窗口模式启动：窗口出现，页面加载完成。
  - 打包脚本产出 zip 与 `SHA256SUMS`；维护者签名后 `release-verify` 通过。
- 质量门槛全绿，`node --test` 通过。

## 8. M7 增补：锁定与解锁

流程、模式与安全要求以 `write-spec.md` 为准；接口、回执格式与错误码见 `api.md`。本节只记录应用层的实现约定。

- **分层**：内存读写在 `deskrawl-game`（`game-spec.md` 第 6 节）；`deskrawl-app` 的 `writes` 模块负责模式、批次、前置检查、备份、回执与持久化观察；游戏存档备份与回执文件经 `deskrawl-store`（`store-spec.md` 第 9、10 节）写入数据目录。
- **`GameBackend` 增加**：`write_blocker`、`save_state`、`lock_slot`、`write_lock`、`mark_save_dirty`、`save_directories`。测试替身用内存中的布尔值模拟锁定字节与待保存标志。
- **操作**：写操作是种类为 `write` 的耗时操作，与连接、刷新等共用“同一时间最多一个”的限制；操作记录带 `receipt`（回执 ID）。批次结束后（`dry_run` 除外）刷新一次快照。
- **state**：
  - `write_allowed` = `write_blockers` 为空；
  - `write_blockers` 依次可能包含：未连接、写入结构无法识别、在线角色且未允许、无法读取游戏状态、规则集中有无效的已启用规则；
  - `writes: {online, allow_online, applied_before}`。`online` 与写入结构在连接与每次刷新快照时读取。
- **快照**：`GET /api/v1/game/snapshot` 的每个有 uid 的格子附 `uid_digest`，界面发起写入时原样回传。
- **首次应用**：扫描回执目录，存在 `mode` 为 `apply` 且有 `ok` 项的回执即视为已成功应用；结果在内存中缓存。
- **持久化观察**：`apply` 批次中有项为 `pending` 时，后台每秒读一次待保存标志，最多 90 秒；结果写回回执，并推送 `receipt` 事件。
