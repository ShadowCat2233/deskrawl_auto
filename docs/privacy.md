# 隐私说明

- 默认不发起任何网络请求。适配包远程来源、Steam 行情、更新检查各有独立开关，并有“禁止所有远程请求”总开关；总开关开启时其余开关无效。
- 不收集遥测，不上传游戏账号、Steam 凭证、本机路径、用户名、硬件信息或任何设备指纹。远程请求只携带完成该请求所必需的参数，`User-Agent` 固定为 `deskrawl_auto/<版本>`。
- 更新检查只在 `settings.update.repository` 非空且允许远程请求时进行，只访问 GitHub 的发布接口与发布资产（`docs/release.md` 第 5 节）。仓库默认为空，因此默认不检查更新；自动检查（`settings.update.auto_check`）默认关闭。
- Steam 行情尚未实现（`docs/steam-spike.md`），程序不向 Steam 发出任何请求。物品目录中的 Steam AppID 与物品定义编号只从本机游戏文件读取，只缓存在数据目录的 `runtime` 中。
- 托盘与老板键只在本机注册，录制组合键时只读取按键状态、不记录其他输入，录制结果只在保存设置后写入数据目录。
- 本机 HTTP 服务只监听 `127.0.0.1`，不对局域网开放。
- Steam 会话凭证使用 Windows DPAPI（当前用户范围）加密后保存在数据目录，不写入日志、快照或导出文件。
- 日志对凭证、Cookie、令牌一律脱敏；物品与规则数据只保存在本机数据目录。
- 数据目录默认 `%LOCALAPPDATA%\deskrawl_auto`，可用 `--data-dir` 参数或 `DESKRAWL_AUTO_DATA_DIR` 环境变量覆盖。
