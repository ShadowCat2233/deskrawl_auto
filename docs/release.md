# 发布流程

本文说明 `deskrawl_auto` Windows x64 发布包的制作、签名与校验（规范见 `app-spec.md` 第 4、6 节），以及应用内更新如何校验（`m9-spec.md` 第 1 节）。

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
   1. 运行全部质量门槛：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo test --workspace --locked`、`cargo build --release --workspace --locked`、`cargo deny check`、`node --test "crates/deskrawl-http/web-tests/*.test.mjs"`；
   2. `cargo build --release --locked` 构建 `deskrawl_auto.exe`、`deskrawl-adapt.exe` 与 `deskrawl_executor.dll`。构建目录是 `cargo metadata` 给出的 `target_directory` 下的 `package-release`，每次先删除再从头构建：cargo 按修改时间判断产物是否过期，构建目录与其他检出（例如 `git worktree`）共用时，可能把别的检出构建的可执行文件当作最新；
   3. 组装 `dist/deskrawl_auto-<版本>-windows-x64/`：三个构建产物（两个可执行文件与 `deskrawl_executor.dll`）、`deskrawl_executor.dll.sha256`（程序运行时加载执行器前核对其 SHA-256）、`LICENSE-MIT`、`LICENSE-APACHE`、`NOTICE`、`README.md`、`README.en.md`（若有）、`CHANGELOG.md` 与生成的 `THIRD_PARTY_LICENSES.md`；
   4. 打成 `dist/deskrawl_auto-<版本>-windows-x64.zip`；
   5. 写出 `dist/SHA256SUMS`，每行 `<SHA-256 小写十六进制><两个空格><文件名>`，UTF-8、LF 换行，覆盖 zip。

   任一步失败时脚本以非零退出码结束。每次运行先删除同版本的旧产物（含旧的 `SHA256SUMS.sig`）。`dist/` 已在 `.gitignore` 中，发布产物不入库。

3. 记下脚本最后打印的提交号、`rustc`/`cargo` 版本与 SHA-256，写进发布说明。

### THIRD_PARTY_LICENSES.md

由脚本根据 `cargo metadata --filter-platform x86_64-pc-windows-msvc` 生成，不得手写：

- 范围是两个可执行文件与 `deskrawl_executor.dll` 在 Windows 目标上的全部普通依赖与构建依赖（含过程宏，不含开发依赖与工作区自身的 crate）。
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

## 5. 应用内更新如何校验

应用内更新（`deskrawl-updater`，规范见 `m9-spec.md` 第 1 节）对同一组发布文件做与第 4 节相同的两步校验，并多做 zip 条目检查。发布时因此必须上传第 3 节的三个文件，文件名不能改。

**何时联网**：只有 `settings.update.repository` 填了 `owner/name`，且未使用 `--offline`、`settings.network.enabled` 为 `true` 时才会请求。默认仓库为空，不发出任何请求；`settings.update.auto_check`（默认关闭）开启后，启动 30 秒后检查一次，之后每 24 小时一次。请求不带 Cookie 与设备标识，`User-Agent` 为 `deskrawl_auto/<版本>`。

**检查**：

- 请求 `https://api.github.com/repos/<owner>/<name>/releases/latest`，响应不超过 1 MiB。草稿版、预发布版与不高于当前版本（语义化版本比较）的发布都不算新版本。
- 资产必须同时有 `deskrawl_auto-<版本>-windows-x64.zip`、`SHA256SUMS`、`SHA256SUMS.sig`，缺任何一个都报告“该版本不可安装”。资产声明的大小超过 64 MiB 时同样不可安装。

**下载**：

- 只用 HTTPS，证书由系统证书库验证（rustls）。
- 允许的主机只有 `github.com`、`objects.githubusercontent.com`、`release-assets.githubusercontent.com`。资产的下载地址必须是这些主机上不含用户名与密码的 HTTPS 地址；重定向同样只跟随指向这些主机的 HTTPS 地址，最多 5 次，指向其他主机或降级为 HTTP 时中止。
- 每个资产实际下载的字节数超过 64 MiB 时中止；检查与下载各自的总超时为 120 秒。
- 文件保存在 `<数据目录>\runtime\update\<版本>\`。

**校验**（任何一步失败都不安装，状态与日志中给出中文原因，已下载的文件保留供检查）：

1. 用程序内置的发布公钥（`SECURITY.md` 中的 `deskrawl-auto-release`，`0r6NZ9uK6IQGj7HeiMgK9XdNe6LUEUNACBNueBrUkkM=`）验证 `SHA256SUMS.sig`。签名内容与 `release-sign`/`release-verify` 相同（`deskrawl-release/v1\n` 前缀加 `SHA256SUMS` 原始字节，Ed25519 strict 验签），两者共用同一份实现。公钥编译进程序，不能通过设置或命令行替换。
2. 计算 zip 的 SHA-256，必须与 `SHA256SUMS` 中该文件名的记录一致。
3. 解压前检查全部条目：只接受 `deskrawl_auto-<版本>-windows-x64/` 目录及其中第 2 节第 3 步列出的文件名；拒绝绝对路径、反斜杠、冒号、`..`、空段、重复条目、更深的目录、符号链接与加密条目，必须包含 `deskrawl_auto.exe`。任一条目不合格时整个包被拒绝，暂存目录中不留文件。

**安装**（需要请求带 `{"saved": true}`，页面在确认对话框中提醒先保存手头工作）：

1. 对每个文件：新文件先复制为 `<名称>.new-<新版本>`，已有文件改名为 `<名称>.old-<当前版本>`，再把新文件改名就位。Windows 允许给运行中的可执行文件改名，因此不需要先退出。
2. 任一步失败时按相反顺序撤销：删除已就位的新文件，把 `.old-` 文件改回原名，并在错误中说明恢复结果。
3. 全部成功后优雅退出（与“退出”相同：保存窗口位置、释放数据目录锁），再以相同命令行参数启动新版本。
4. 新进程启动时删除安装目录中的 `<发布包文件名>.old-<版本>` 与 `.new-<版本>` 文件（只删除这种命名的文件；旧进程尚未完全退出时每 3 秒重试，最多 10 次），删除结果记入 `update` 分类日志。

## 6. 可复现构建

- **工具链**：`rust-toolchain.toml` 只固定通道（stable）与目标；发布说明记录实际的 `rustc -V` 与 `cargo -V`，复现时用 `rustup toolchain install <版本>` 并以 `cargo +<版本>` 构建。
- **依赖**：所有 cargo 命令都带 `--locked`，依赖版本与校验和完全取自已提交的 `Cargo.lock`。
- **zip**：条目按文件名的序数顺序写入，路径分隔符为 `/`，修改时间统一为当前提交的提交时间（UTC），不含构建机的文件时间与权限。同样的输入文件得到逐字节相同的 zip。
- **THIRD_PARTY_LICENSES.md**：依赖与文本按序数排序，只依赖 `Cargo.lock` 与本地 cargo 缓存中的 crate 内容。
- **构建环境**：可执行文件中会带有源码与依赖的绝对路径（panic 位置信息）以及 MSVC 链接器、Windows SDK 版本的影响，因此可执行文件的逐字节一致需要相同的仓库路径、`CARGO_HOME` 路径、工具链与 MSVC 版本。当前不保证跨机器逐字节一致；校验以维护者签名的 `SHA256SUMS` 为准。
