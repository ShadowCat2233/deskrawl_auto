# 待维护者处理事项

开发者自主推进期间，凡是必须由维护者本人完成或判断的事项都记在这里。处理完一项就把它移到文末“已处理”。

## 待处理

| 编号 | 里程碑 | 事项 | 原因 |
| --- | --- | --- | --- |
| P-001 | M4 | 离线备份 `C:\Users\Administrator\Desktop\pro\deskrawl_auto-keys\` 中的两把私钥 `adapt-project.key`（适配包签名）与 `release.key`（发布签名），备份后可从该目录删除私钥文件；之后签名时需临时放回。公钥见 `SECURITY.md` | D-014、D-017：私钥由维护者保管 |
| P-002 | M9 | 本人登录 Steam，完成登录、上架、出售的真实验收（M9c 已实现，步骤：①用正式数据目录以窗口模式启动并确认网络开关已打开；②“Steam”页点“登录 Steam”，确认弹出窗口标题为“登录 Steam（官方页面）”、地址是 `steamcommunity.com`，在其中自行输入账号、密码与令牌，窗口应自动关闭，页面显示“已登录 Steam 账号 ****…末 4 位”，点“检查会话”仍为已登录；③点“读取库存”，核对件数与 Steam 网页上本游戏库存一致，有游戏中文名的项即已与物品目录对应；④勾选 1 件可出售的低价物品，点“查询行情”，核对最低价、中位价与市场网页一致；⑤填买家价（或点“最低价减 1”），点“预览出售”，核对实得与两项手续费、确认框提示“第一次出售只允许 1 件”，确认上架；在 Steam 手机令牌中确认后，“回执”页该回执为“已上架”或“已提交，等待手机确认”，市场网页出现该挂单；⑥点“读取挂单”，勾选刚才的挂单，点“撤销所选”并确认，回执为“已完成”，物品回到库存；⑦如愿意可再上架并等待成交，核对到账金额等于预览中的实得；⑧点“退出登录”，确认数据目录 `config\steam-session.bin` 与 `runtime\steam-webview\` 都已删除，状态为未登录。全程检查 `logs` 中的日志与回执只出现 SteamID 末 4 位、没有 Cookie。结果与截图（遮盖账号信息）放入 `deskrawl_auto-acceptance\p002-<日期>\`） | D-018：涉及账号与资金 |
| P-003 | M6 后 | 创建公开 GitHub 仓库并推送，检查 CI 首次运行结果；本地已有 `v0.1.0` 标签与已签名的 `dist\`（`SHA256SUMS.sig`），可作为首个 GitHub Release 上传 | D-019：公开发布由维护者操作 |
| P-005 | 公开前 | 提交 `44dd14c` 单独检出时无法编译（文件在下一个提交 `15b8df0` 中补齐）；推送前可选择用交互式变基合并这两个提交 | 改写历史由维护者决定 |

## 已处理

| 编号 | 处理结果 |
| --- | --- |
| P-004 | 2026-12-25 已核对：`webview2-com`、`webview2-com-sys`、`webview2-com-macros` 三个 crate 均未随包附带 LICENSE 文件，上游 `wravery/webview2-rs` 的 LICENSE 版权行为 `Copyright (c) 2021 Bill Avery`；`iced-x86` 同样未附带，上游 `icedland/iced` 的 LICENSE 版权行为 `Copyright (C) 2018-present iced project and contributors`。`scripts/package-release.ps1` 新增 `$MitCopyrightOverrides` 映射，生成 `THIRD_PARTY_LICENSES.md` 时对这 4 个 crate 使用上述版权行（v0.2.0 包内文本已按此生成） |
| P-006 | 2026-12-25 维护者答复“允许”，记为 D-021。 |
| P-007 | 2026-12-25 开发者在维护者的在线角色上完成（D-021）：仓库中一件未锁定的传说装备依次执行 `dry_run`（计划）、`test`（写入并读回后恢复原值）、`apply` 锁定（先备份存档目录，读回为锁定，24 秒后 `persisted`）、`apply` 解锁（读回为未锁定；90 秒观察窗口内角色不在城镇，结果为 `pending`，内存中已是解锁状态且已标记待保存）。第一次 `dry_run` 因目标格子已变化而被前置检查拒绝，属预期行为。回执与存档备份保存在 `C:\Users\Administrator\Desktop\pro\deskrawl_auto-acceptance\p007-20261225\`。游戏界面中锁定图标的人工核对仍建议维护者在城镇中查看一次 |
| P-008 | 2026-12-25 由 M9c 路线解决（`docs/steam-spec.md`）：不再需要 `GetItemDefMeta` 或 Web API 密钥。行情只对用户自己 Steam 库存中出现过的 `market_hash_name` 查询，物品对应改为读取库存描述中的物品定义编号（`app_data.def_index`），再与物品目录的 `steam_item_defs`（M9b）关联显示游戏中文名，取不到时只显示 Steam 名称。真实的行情与限流情况随 P-002 一并验收。 |
| P-009 | 2026-12-25 维护者选择进程内组件自动执行批量动作，确认已了解服务条款风险，允许在线角色，记为 D-022；实施见 M8c。 |
| P-010 | 2026-12-25 在维护者的在线角色上完成：托管模式锁定背包中 4 件要保留的传说装备，维护者按“全部存入”，读回核对处理 26 件、无缺失，4 件锁定物品仍在背包。证据在 `C:\Users\Administrator\Desktop\pro\deskrawl_auto-acceptance\p010-20261225\`。 |
