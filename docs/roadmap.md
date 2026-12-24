# 里程碑

每个里程碑必须通过 `architecture.md` 中的全部质量门槛，并附可复现的命令输出。

| 里程碑 | 内容 | 专项验收 |
| --- | --- | --- |
| M0 | 规范初稿：架构、API、GAP、隐私、洁净室、决策记录 | 维护者审阅 |
| M1 | 仓库骨架、社区文件、CI、`deny.toml`；`deskrawl-http`：安全中间件、ping、shutdown、内嵌首页 | 单元/集成测试覆盖 `api.md` 第 3–8 节每一条；curl 演示见下 |
| M2 | `deskrawl-store` | 原子替换中途失败不损坏原文件；备份可恢复；迁移幂等 |
| M3 | `deskrawl-game` 只读：进程、模块、PE、IL2CPP metadata、物品对象读取 | `generate --dry-run` 列出布局；真实游戏只读快照摘要与游戏界面人工核对 |
| M4 | `deskrawl-adapt` + CLI | keygen→pack→sign→verify 往返；任一字节篡改、错误密钥、多余条目、游戏指纹不符均失败 |
| M5a | `deskrawl-core` 规则引擎、枚举目录、快照转换与预览（见 `core-spec.md`） | 三值判定属性测试；可达性与暴力枚举一致；夹具快照预览测试 |
| M5b | 物品显示名与本地化：技术预研后实现 | 预研结论记录；实时快照中物品可显示名称 |
| M6 | `deskrawl-app` 与原创前端，发布 v0.1（只读功能） | 只装 WebView2 运行时的干净 Windows 上启动并显示背包 |
| M7 | 写操作：锁定、搬移 | 每个动作有意图→执行→读回核验回执；`--dry-run` |
| M8 | `deskrawl-managed` | 模拟后端跑完一轮；任一步注入失败可暂停、恢复、回滚 |
| M9 | `deskrawl-steam`、`deskrawl-updater`、托盘热键、发布流程 | 篡改发布包被拒绝；可复现构建说明 |

## M1 curl 验收

```
curl -s -H "Host: 127.0.0.1:38417" http://127.0.0.1:38417/api/v1/ping            # 200，app=deskrawl_auto
curl -s -o NUL -w "%{http_code}" -H "Host: localhost:38417" http://127.0.0.1:38417/api/v1/ping   # 403
curl -s -o NUL -w "%{http_code}" -X POST -H "Host: 127.0.0.1:38417" http://127.0.0.1:38417/api/v1/shutdown   # 403（无令牌）
```
