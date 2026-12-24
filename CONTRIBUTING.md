# 贡献指南 / Contributing

感谢你愿意参与 `deskrawl_auto`。提交前请完整阅读本文件。

Thank you for contributing to `deskrawl_auto`. Please read this document in full before submitting changes.

## 洁净室规则 / Clean-room rule

本项目以洁净室方式实现，流程见 [`docs/clean-room.md`](docs/clean-room.md)。概要：

- 实现代码只能依据本仓库 `docs/` 与已有代码，以及公开的第三方资料（Rust、Windows、Unity/IL2CPP 官方或社区公开文档、crate 文档）。
- 不得打开、搜索、复制或引用其他助手项目的源码、页面、界面文字、图片、资源或数据文件。
- 规范存在空白时，在 issue 中提问，由规范组补写 `docs/`，不要自行参考外部项目。
- 界面、图标、文案必须原创；第三方开源资源须许可兼容并登记在 `NOTICE`。

The implementation may only be based on this repository's `docs/` and existing code, plus public third-party documentation. Do not open, search, copy or reference source code, pages, UI text, images, assets or data files of any other assistant project. If the specification has a gap, ask in an issue instead of consulting other projects.

## DCO 签名 / Developer Certificate of Origin

每个提交都必须包含 `Signed-off-by:` 行，表示你同意 [Developer Certificate of Origin 1.1](https://developercertificate.org/)。使用 `-s` 参数即可自动添加：

Every commit must carry a `Signed-off-by:` trailer certifying the [DCO 1.1](https://developercertificate.org/). Use `-s`:

```
git commit -s -m "feat(http): add something"
```

签名姓名与邮箱须与提交作者一致。CI 会检查 PR 中的每个提交。忘记签名时可用 `git rebase --signoff <base>` 补上。

The name and email must match the commit author. CI checks every commit in a pull request; fix missing sign-offs with `git rebase --signoff <base>`.

## 提交与 PR / Commits and pull requests

- 提交信息遵循 [Conventional Commits](https://www.conventionalcommits.org/)：`feat`、`fix`、`docs`、`test`、`refactor`、`chore`、`ci`、`build`、`perf`，可带作用域，例如 `fix(http): ...`。
- 每个 PR 只处理一个主题；PR 标题同样使用 Conventional Commits 格式。
- 提交保持小而可审查，每个提交都应能独立通过质量门槛。
- 新增依赖必须通过 `cargo deny check`（许可证与来源）。

- Use Conventional Commits for commit messages and PR titles.
- One topic per pull request.
- Keep commits small and reviewable; every commit should pass the quality gates on its own.
- New dependencies must pass `cargo deny check`.

## 质量门槛 / Quality gates

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --workspace --locked
cargo deny check
node --test "crates/deskrawl-http/web-tests/*.test.mjs"
```

前端是原生 JS 与 CSS（`crates/deskrawl-http/web/`），没有构建步骤，也不引入 npm 依赖；纯函数放在 `logic.js`，用 Node 24 自带的 `node:test` 测试。

The frontend is plain JS and CSS without a build step or npm dependencies; pure functions live in `logic.js` and are tested with Node 24's built-in `node:test`.

## 编码约定 / Coding conventions

详见 [`docs/architecture.md`](docs/architecture.md)：错误类型使用 `thiserror`；非测试代码不得 `unwrap()`、`expect()`、`panic!`；不留 `TODO`、`todo!()`、`unimplemented!()` 或占位实现；注释只说明代码无法表达的约束，用中文书写；用户可见文案使用简体中文。

See [`docs/architecture.md`](docs/architecture.md) for the full conventions.
