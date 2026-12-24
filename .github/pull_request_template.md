## 变更说明 / Summary

<!-- 这个 PR 做了什么、为什么。一个 PR 只处理一个主题。 -->
<!-- What does this PR change and why? One topic per PR. -->

## 关联 / Related

<!-- issue 或 docs/ 章节 / issues or docs/ sections -->

## 检查清单 / Checklist

- [ ] 每个提交都有 DCO 签名（`git commit -s`）。 / Every commit is signed off (DCO).
- [ ] PR 标题与提交信息遵循 Conventional Commits。 / Title and commits follow Conventional Commits.
- [ ] 本地已通过质量门槛： / Quality gates pass locally:
  - [ ] `cargo fmt --all --check`
  - [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
  - [ ] `cargo test --workspace --locked`
  - [ ] `cargo build --release --workspace --locked`
  - [ ] `cargo deny check`
- [ ] 洁净室声明：本 PR 只依据本仓库 `docs/`、已有代码与公开第三方资料完成，未参考任何其他助手项目的源码、页面、资源或数据。 / Clean-room attestation: this PR is based only on this repository's `docs/`, existing code and public third-party documentation; no other assistant project's code, pages, assets or data were consulted.
