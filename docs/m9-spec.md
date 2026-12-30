# M9 规范：更新、托盘与热键、Steam 公开行情

M9 分三步：

- **M9a**：`deskrawl-updater`、托盘、老板键；
- **M9b**：`deskrawl-steam` 公开行情；
- **M9c**：Steam 会话类功能（登录、上架、出售），另行成文。

所有远程请求遵守 `privacy.md`：

- `settings.network.enabled = false` 或 `--offline` 时，一律不发出请求；
- 请求不带 Cookie 与设备标识，`User-Agent` 为 `deskrawl_auto/<版本>`。

## 1. M9a：更新器（deskrawl-updater）

### 1.1 来源

- `settings.update.repository`：GitHub 的 `owner/name`，默认空字符串。为空时不检查更新，也不发请求。
- 维护者公开仓库后（P-003），在发布的默认设置中填入仓库名；这一项变更另行提交。
- `settings.update.auto_check`：默认 `false`。为 `true` 时，启动 30 秒后检查一次，之后每 24 小时检查一次。

### 1.2 检查

- 请求 `GET https://api.github.com/repos/{owner}/{name}/releases/latest`。
- 按语义化版本与当前版本比较，忽略草稿版与预发布版。
- 资产必须同时包含：
  - `deskrawl_auto-<版本>-windows-x64.zip`
  - `SHA256SUMS`
  - `SHA256SUMS.sig`

  缺任何一个都视为“该版本不可安装”。
- 限制：只跟随指向 `github.com`、`objects.githubusercontent.com`、`release-assets.githubusercontent.com` 的 HTTPS 重定向，最多 5 次；单个资产不超过 64 MiB；总超时 120 秒。

### 1.3 校验与安装

1. 资产下载到 `<数据目录>\runtime\update\<版本>\`。
2. 用内置的发布公钥（`SECURITY.md` 中的 `deskrawl-auto-release`）验证 `SHA256SUMS.sig`。签名内容与 `app-spec.md` 第 4 节一致，与 `release-verify` 共用实现。
3. 核对 zip 的 SHA-256 与 `SHA256SUMS` 中的记录一致。
4. 解压到暂存目录：
   - 拒绝绝对路径、`..` 与重复条目；
   - 只接受第 6 节发布包中列出的文件名。
5. 安装需要请求带 `{saved:true}`，确认用户已保存手头工作。安装过程：
   - 把当前可执行文件所在目录中将被替换的文件逐个改名为 `<名称>.old-<版本>`；
   - 再把新文件移入；
   - 任一步失败，按相反顺序恢复，并报告错误。
6. 安装成功后以相同参数重新启动，并优雅退出旧进程。新进程启动时删除上一版本留下的 `*.old-*` 文件：这些是程序自己生成的可再生文件，不属于用户数据。
7. 任何校验失败都不安装，状态中给出中文原因。下载的文件保留，供用户检查。

### 1.4 接口

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/v1/update` | `{current, repository, auto_check, last_check, available?: {version, notes, published_at}, status}` |
| POST | `/api/v1/update/check` | 返回 202 |
| POST | `/api/v1/update/install` | `{saved:true}`，返回 202；离线时返回 410 `disabled`；没有可安装的版本时返回 409 `no_update` |

## 2. M9a：托盘与热键

- **依赖**：`tray-icon`、`global-hotkey`（均为 MIT/Apache），与 tao 事件循环集成。
- **托盘**：
  - 图标沿用应用图标；
  - 菜单：显示/隐藏窗口、连接游戏、断开、刷新快照、退出；
  - `settings.window.close_to_tray`（默认 `true`）为 `true` 时，关闭窗口只隐藏到托盘；无托盘时最小化窗口，不退出进程。为 `false` 时关闭窗口会退出。
- **老板键**：
  - `settings.hotkeys.toggle_window`，默认 `null`（不注册）；
  - 格式如 `Ctrl+Alt+D`，按下时切换窗口的显示与隐藏；
  - 注册失败（被占用）时，在状态中报告，不影响启动。
- **`POST /api/v1/window/hotkey-capture`**：
  - 请求 `{}`，后端进入捕获模式 10 秒，返回用户按下的组合键；
  - 必须至少包含一个修饰键，拒绝单键；
  - `--no-window` 模式返回 410。
- **`--no-window` 模式**：不创建托盘，不注册热键。

## 3. M9b：Steam 公开行情（deskrawl-steam）

### 3.1 物品与 Steam 物品定义的对应

- 游戏的物品定义中，有一个 Steam 物品定义编号字段（`catalog-spike.md` 第 2.4 节提到它不保证每个物品都有值）。
- 实现前先预研：
  - 如何从游戏中读到这个字段：内存或资源文件，按现有方法；
  - 如何得到 Steam 的 `market_hash_name`：通过 Steam 公开、无需密钥的物品定义接口（`IInventoryService/GetItemDefMeta` 加 `IGameInventory/GetItemDefArchive`，以公开文档为准）。
- AppID 从 `appmanifest_*.acf` 读取，不写死。
- 预研结论写入 `docs/steam-spike.md`。若这条路线不可行，M9b 只交付预研结论，不交付功能。

### 3.2 行情

- 使用 Steam 社区市场公开的价格概览接口，参数为 `appid`、`currency`、`market_hash_name`。
- 只在用户请求时查询；不做后台轮询。
- 结果缓存 10 分钟（内存中）。
- 全局限速：每 3 秒最多 1 次请求，收到 429 后退避 60 秒。
- `settings.market.currency`：Steam 货币编号，默认 `23`（人民币），可以修改。
- 接口：
  - `POST /api/v1/market/quotes`：`{items:[{asset}]}` → `{quotes:[{asset, market_hash_name?, lowest?, median?, volume?, status}]}`；
  - `GET/POST /api/v1/market/settings`。
- **前端**：在背包详情与规则预览中提供“查询行情”按钮，结果标注数据来源与查询时间。

### 3.3 隐私

- 请求中只有公开的 AppID、物品名与货币编号，不含账号、库存、路径或设备信息。
- 离线时以上接口全部返回 410。

## 4. 验收

- **M9a**：
  - 更新器针对本地的 HTTPS 测试服务器（rustls 自签证书，仅在测试中信任），覆盖：
    - 正常更新；
    - 签名错误、哈希错误、缺少资产、超大资产；
    - 重定向到不在允许列表中的主机；
    - zip 路径穿越；
    - 安装中途失败后恢复；
    - 离线时不发请求。
  - 安装与重启流程使用临时目录中的假可执行文件做端到端测试。
  - 托盘与热键：手动验收截图；热键字符串的解析与校验有单元测试。
- **M9b**：
  - 预研文档；
  - 映射与行情解析使用虚构数据做单元测试；
  - 实机：对快照中至少 3 件有 Steam 编号的物品查询行情（遵守限速），记录结果。
- 质量门槛全绿，`node --test` 通过。
