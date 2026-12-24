# 更新日志 / Changelog

本文件记录项目的所有重要变更，格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- M0 规范：架构、本机 API、GAP、隐私、洁净室流程与决策记录。
- Cargo workspace（Rust 2024、resolver 3）、工具链固定、rustfmt/clippy 配置与禁止 `unwrap`/`expect`/`panic` 的 lint。
- 社区文件：双许可证（MIT OR Apache-2.0）、README、贡献指南（DCO、Conventional Commits）、行为准则、安全策略、NOTICE、issue 与 PR 模板。
- GitHub Actions：格式、clippy、测试、release 构建、`cargo deny` 与 DCO 检查；`deny.toml`。
- `deskrawl-http`：只绑定 `127.0.0.1` 的本机 HTTP 服务；按顺序执行的 Host、Origin、令牌、请求体大小与 JSON 校验；统一安全响应头与错误格式；内嵌首页与静态资源；`GET /api/v1/ping`、`POST /api/v1/shutdown`；单实例探测函数 `probe`。
- 覆盖 `docs/api.md` 第 3–8 节每条规则的单元与集成测试；手动验收用的 `serve` 示例。
- `deskrawl-store`（M2）：数据目录按命令行参数、`DESKRAWL_AUTO_DATA_DIR`、`FOLDERID_LocalAppData` 顺序解析并创建目录结构；以共享模式 0 持有 `.lock` 的单写者锁。
- `deskrawl-store`：固定文档 `settings`/`rules`/`managed`（JSON）与 `trust`（TOML）的读取与原子写（同目录临时文件、`sync_all`、`MoveFileExW` 替换）；损坏文件原样保留并报告可用备份；`schema` 过新时拒绝写入。
- `deskrawl-store`：替换前逐字节备份、与最新备份去重、从不自动删除；备份列表、占用统计与带 ID 校验的恢复；可注入的逐版本迁移表。
- `deskrawl-store`：按 UTC 日期分文件的 JSONL 操作日志，敏感字段递归脱敏，支持按分类、文本、时间上界与条数查询并跳过损坏行。
- `deskrawl-game`（M3a，只读文件、不打开游戏进程）：经注册表与 `libraryfolders.vdf` 定位 Steam 游戏安装；带边界检查的 PE32+ 解析（节、RVA/VA 换算、导出、导入、`.pdata`）。
- `deskrawl-game`：IL2CPP metadata v39 解析（变长索引宽度、各节记录长度校验、常量解码），在 `GameAssembly.dll` 中唯一定位 `Il2CppMetadataRegistration` 取得字段偏移与类型大小，并对全部类型做偏移自检。
- `deskrawl-game`：按字段结构与引用关系识别 8 个逻辑类型（`docs/game-types.md`）；`generate_layouts` 输出 `layouts.json`/`enums.json` 所需数据，并对两个游戏文件流式计算 SHA-256（前后核对大小与修改时间）。
- `deskrawl-game` 的 `dump` 示例，以及仅在设置 `DESKRAWL_GAME_DIR` 时运行的真实文件集成测试。
- `deskrawl-game`（M3b，只读读取运行中的游戏）：按映像名查找游戏进程，只以 `PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION` 打开；经 PEB 加载器链表列出模块；核对进程与 `GameAssembly.dll` 位于安装目录内，且内存中的 PE 头与磁盘文件一致；`MemoryReader` trait 及 Win32 实现。
- `deskrawl-game`：用 iced-x86 反汇编 IL2CPP 导出函数推导运行时结构偏移；由类型信息引用槽或对象类指针定位逻辑类型的运行时类，并与 M3a 逐项核对（类名、token、实例大小、字段名、所属类与偏移），不一致时中止。
- `deskrawl-game`：`ObscuredFloat` 词条数值的解码与完整性校验（推导过程见 `docs/game-types.md`）。
- `deskrawl-game`：第 3.3 节结构的背包与仓库快照：读后逐段比对原始字节，变化时最多重试 3 次，否则报 `SnapshotChanged`；单格失败只记入该格子。
- `deskrawl-game` 的 `snapshot`、`compare_reference`、`obscured_analysis` 示例；模拟内存单元测试，以及仅在 `DESKRAWL_GAME_LIVE=1` 时运行的实机集成测试。
