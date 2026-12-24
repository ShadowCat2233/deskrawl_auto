# 安全策略 / Security Policy

## 报告漏洞 / Reporting a vulnerability

请**不要**在公开 issue 中报告安全问题。请使用本仓库的 GitHub 私密安全通告（Security → Advisories → Report a vulnerability）提交，内容尽量包括：影响范围、复现步骤、受影响版本或提交。维护者确认后会在通告中与你协作修复与披露。

Please do **not** report security issues in public issues. Use the repository's private GitHub Security Advisory form (Security → Advisories → Report a vulnerability) and include the impact, reproduction steps and the affected version or commit. Maintainers will coordinate the fix and disclosure with you in the advisory.

## 支持的版本 / Supported versions

项目处于 pre-alpha 阶段，只有 `main` 分支接受安全修复。

During pre-alpha, only the `main` branch receives security fixes.

| 版本 / Version | 支持 / Supported |
| --- | --- |
| `main` | 是 / yes |
| 其他 / other | 否 / no |

## 威胁模型说明 / Threat model notes

本机 HTTP 服务（见 [`docs/api.md`](docs/api.md)）的设计边界：

- 服务只监听 `127.0.0.1`，不对局域网开放。
- 每次启动生成 32 字节随机会话令牌，只通过首页 HTML 下发。令牌配合 `Host` 与 `Origin` 校验，用于防御**网页**发起的跨站请求与 DNS 重绑定。
- 令牌**不能**防御本机其他进程：同一台电脑上以当前用户身份运行的程序可以读取首页拿到令牌，或直接与游戏进程交互。这类本机恶意程序不在本项目的防护范围内。

The local HTTP service (see [`docs/api.md`](docs/api.md)) has these boundaries:

- It listens on `127.0.0.1` only and is never exposed to the local network.
- A random 32-byte session token is generated on every start and delivered only through the index page HTML. Together with `Host` and `Origin` checks, it defends against cross-site requests and DNS rebinding initiated by **web pages**.
- The token does **not** defend against other local processes: any program running as the same user can fetch the index page and read the token. Malicious local software is outside this project's threat model.
