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
