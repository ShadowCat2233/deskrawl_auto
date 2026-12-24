# 发布流程

本文说明 `deskrawl_auto` Windows x64 发布包的制作、签名与校验（规范见 `app-spec.md` 第 4、6 节）。

## 1. 准备

- Windows x64，Windows PowerShell 5.1 或更新版本。
- Rust 工具链按 `rust-toolchain.toml` 选择（stable、`x86_64-pc-windows-msvc`，含 rustfmt 与 clippy），以及 MSVC 构建工具。
- `cargo-deny`（`cargo install cargo-deny --locked`）与 Node.js 24（只用于运行前端测试，不安装任何 npm 包）。
- 工作区干净：没有未提交的改动与未忽略的新文件。脚本开始时和发布构建之后各检查一次。

## 2. 制作发布包

1. 更新根 `Cargo.toml` 中 `[workspace.package]` 的 `version` 与 `CHANGELOG.md`（把 `[Unreleased]` 改为版本号与日期），提交。
2. 在仓库根目录运行：

   ```
   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-release.ps1
   ```

   脚本依次：
   1. 运行全部质量门槛：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked`、`cargo build --release --workspace --locked`、`cargo deny check licenses bans sources`、`node --test "crates/deskrawl-http/web-tests/*.test.mjs"`；
   2. `cargo build --release --locked` 构建 `deskrawl_auto.exe` 与 `deskrawl-adapt.exe`。构建目录是 `cargo metadata` 给出的 `target_directory` 下的 `package-release`，每次先删除再从头构建：cargo 按修改时间判断产物是否过期，构建目录与其他检出（例如 `git worktree`）共用时，可能把别的检出构建的可执行文件当作最新；
   3. 组装 `dist/deskrawl_auto-<版本>-windows-x64/`：两个可执行文件、`LICENSE-MIT`、`LICENSE-APACHE`、`README.md`、`README.en.md`（若有）、`CHANGELOG.md` 与生成的 `THIRD_PARTY_LICENSES.md`；
   4. 打成 `dist/deskrawl_auto-<版本>-windows-x64.zip`；
   5. 写出 `dist/SHA256SUMS`，每行 `<SHA-256 小写十六进制><两个空格><文件名>`，UTF-8、LF 换行，覆盖 zip。

   任一步失败时脚本以非零退出码结束。每次运行先删除同版本的旧产物（含旧的 `SHA256SUMS.sig`）。`dist/` 已在 `.gitignore` 中，发布产物不入库。

3. 记下脚本最后打印的提交号、`rustc`/`cargo` 版本与 SHA-256，写进发布说明。

### THIRD_PARTY_LICENSES.md

由脚本根据 `cargo metadata --filter-platform x86_64-pc-windows-msvc` 生成，不得手写：

- 范围是两个可执行文件在 Windows 目标上的全部普通依赖与构建依赖（含过程宏，不含开发依赖与工作区自身的 crate）。
- 每个依赖列出名称、版本、许可证表达式与仓库地址。
- 许可证全文取自本地 cargo 缓存中各 crate 随附的 `LICENSE*`、`LICENCE*`、`COPYING*`、`UNLICENSE*`、`NOTICE*` 文件、`LICENSES/` 目录与 `license-file` 字段；内容相同的文本只列一次，并注明适用的依赖。
- crate 没有随附任何许可证文件时：MIT 依赖使用 MIT 标准文本，版权人取 `Cargo.toml` 的 `authors`，没有 `authors` 时以“<crate> contributors（仓库地址）”注明，并在“适用于”一行标出；其他许可证直接报错，不生成发布包。维护者发布前应对照上游仓库核对这些条目，必要时补充正确的版权行。

## 3. 签名（维护者）

脚本不签名，发布私钥不在构建机器的默认位置。维护者在保管私钥的机器上：

```
deskrawl-adapt release-sign --key <发布私钥文件> --in dist\SHA256SUMS --out dist\SHA256SUMS.sig
deskrawl-adapt release-verify --public-key 0r6NZ9uK6IQGj7HeiMgK9XdNe6LUEUNACBNueBrUkkM= --in dist\SHA256SUMS --sig dist\SHA256SUMS.sig
```

签名内容为 `deskrawl-release/v1\n` 前缀加 `SHA256SUMS` 的原始字节（Ed25519），与适配包签名互不通用。发布公钥见 `SECURITY.md`。

发布时上传三个文件：zip、`SHA256SUMS`、`SHA256SUMS.sig`。

## 4. 用户如何校验下载

顺序很重要：先确认 `SHA256SUMS` 来自维护者，再用它核对 zip。

1. **验证签名**。用一份可信的 `deskrawl-adapt`（自行从源码构建，或之前已验证过的版本；不要用刚下载、尚未验证的 zip 里的那份）：

   ```
   deskrawl-adapt release-verify --public-key 0r6NZ9uK6IQGj7HeiMgK9XdNe6LUEUNACBNueBrUkkM= --in SHA256SUMS --sig SHA256SUMS.sig
   ```

   退出码为 0 才继续。公钥以 `SECURITY.md` 为准。

2. **核对 SHA-256**。在 PowerShell 中：

   ```
   (Get-FileHash .\deskrawl_auto-<版本>-windows-x64.zip -Algorithm SHA256).Hash.ToLower()
   ```

   结果必须与 `SHA256SUMS` 中该文件名对应的值完全一致。

两步都通过后再解压运行。

## 5. 可复现构建

- **工具链**：`rust-toolchain.toml` 只固定通道（stable）与目标；发布说明记录实际的 `rustc -V` 与 `cargo -V`，复现时用 `rustup toolchain install <版本>` 并以 `cargo +<版本>` 构建。
- **依赖**：所有 cargo 命令都带 `--locked`，依赖版本与校验和完全取自已提交的 `Cargo.lock`。
- **zip**：条目按文件名的序数顺序写入，路径分隔符为 `/`，修改时间统一为当前提交的提交时间（UTC），不含构建机的文件时间与权限。同样的输入文件得到逐字节相同的 zip。
- **THIRD_PARTY_LICENSES.md**：依赖与文本按序数排序，只依赖 `Cargo.lock` 与本地 cargo 缓存中的 crate 内容。
- **构建环境**：可执行文件中会带有源码与依赖的绝对路径（panic 位置信息）以及 MSVC 链接器、Windows SDK 版本的影响，因此可执行文件的逐字节一致需要相同的仓库路径、`CARGO_HOME` 路径、工具链与 MSVC 版本。当前不保证跨机器逐字节一致；校验以维护者签名的 `SHA256SUMS` 为准。
