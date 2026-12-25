# 隐私说明

- 默认不发起任何网络请求。适配包远程来源、Steam 行情、更新检查各有独立开关，并有“禁止所有远程请求”总开关；总开关开启时其余开关无效。
- 不收集遥测，不上传游戏账号、Steam 凭证、本机路径、用户名、硬件信息或任何设备指纹。远程请求只携带完成该请求所必需的参数，`User-Agent` 固定为 `deskrawl_auto/<版本>`。
- 更新检查只在 `settings.update.repository` 非空且允许远程请求时进行，只访问 GitHub 的发布接口与发布资产（`docs/release.md` 第 5 节）。仓库默认为空，因此默认不检查更新；自动检查（`settings.update.auto_check`）默认关闭。
- Steam 功能（M9c，`docs/steam-spec.md`）只在用户点击时向 `steamcommunity.com` 发请求：读取库存、查询行情、上架、读取挂单与撤单。离线或关闭远程请求时一律不发。重定向到其他主机时拒绝跟随；遇到 429 后 60 秒内不再请求；两次请求间隔至少 3 秒。行情请求不带 Cookie。物品目录中的 Steam AppID 与物品定义编号只从本机游戏文件读取，只缓存在数据目录的 `runtime` 中。
- Steam 登录只在独立窗口中的 Steam 官方登录页进行，账号、密码与令牌由用户直接输入给 Steam，助手不读取页面内容、不注入脚本。登录窗口使用单独的 WebView2 数据目录 `runtime\steam-webview\`，不读取 Steam 客户端或任何浏览器的 Cookie。登录后只取 `steamLoginSecure` 与 `sessionid` 两个 Cookie。
- 托盘与老板键只在本机注册，录制组合键时只读取按键状态、不记录其他输入，录制结果只在保存设置后写入数据目录。
- 本机 HTTP 服务只监听 `127.0.0.1`，不对局域网开放。
- Steam 会话凭证使用 Windows DPAPI（当前用户范围，附加熵 `deskrawl_auto/steam-session/v1`）加密后保存在 `config\steam-session.bin`，不备份、不写入日志、快照、回执或导出文件；界面、日志与回执只显示 SteamID 末 4 位。退出登录删除该文件与 `runtime\steam-webview\`。出售与撤单回执只记录 assetid、挂单 ID、价格与结果。
- 日志对凭证、Cookie、令牌一律脱敏；物品与规则数据只保存在本机数据目录。
- 数据目录默认 `%LOCALAPPDATA%\deskrawl_auto`，可用 `--data-dir` 参数或 `DESKRAWL_AUTO_DATA_DIR` 环境变量覆盖。
