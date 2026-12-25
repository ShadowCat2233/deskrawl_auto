//! 命令行参数（`docs/gap-spec.md` 第 9、10.2 节）。

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

/// deskrawl_auto 适配包（GAP v1）工具。
///
/// 退出码：0 成功；1 校验失败；2 参数错误；3 I/O 错误。
#[derive(Debug, Parser)]
#[command(name = "deskrawl-adapt", version, about, long_about = None)]
pub struct Cli {
    /// 子命令。
    #[command(subcommand)]
    pub command: Command,
}

/// 子命令。
#[derive(Debug, Subcommand)]
pub enum Command {
    /// 生成 Ed25519 私钥文件（拒绝覆盖已有文件），公钥打印到标准输出。
    Keygen {
        /// 私钥文件路径。
        #[arg(long)]
        out: PathBuf,
    },
    /// 从本机游戏文件生成未签名的包目录。
    Generate {
        /// 游戏安装目录。
        #[arg(long)]
        game: PathBuf,
        /// 输出目录（必须不存在或为空）。
        #[arg(long)]
        out: PathBuf,
        /// 包 ID，默认 deskrawl-<game.build 或 local>-<metadata 哈希前 12 位>。
        #[arg(long)]
        id: Option<String>,
        /// 修订号。
        #[arg(long, default_value_t = 1)]
        revision: u64,
    },
    /// 把包目录打成确定性的 zip。
    Pack {
        /// 包目录。
        dir: PathBuf,
        /// 输出 zip。
        #[arg(long)]
        out: PathBuf,
    },
    /// 为 zip 中的 manifest 签名。
    Sign {
        /// 输入 zip。
        zip: PathBuf,
        /// 私钥文件。
        #[arg(long)]
        key: PathBuf,
        /// 签名者 ID（写入 signatures/<key-id>.sig）。
        #[arg(long)]
        key_id: String,
        /// 另存为该文件；不指定时原子替换输入文件。
        #[arg(long)]
        out: Option<PathBuf>,
        /// 替换同一 key-id 的已有签名。
        #[arg(long)]
        replace: bool,
    },
    /// 执行加载校验第 1–5 步，给出 --game 时执行第 6 步。
    Verify {
        /// 来源：zip 路径、包目录、file:<zip>、dir:<目录> 或 https://...
        source: String,
        #[command(flatten)]
        trust: TrustArgs,
        /// 游戏安装目录；给出时核对游戏文件指纹。
        #[arg(long)]
        game: Option<PathBuf>,
        /// 跳过签名验证（第 3 步），输出中标注“未验证签名”。
        #[arg(long)]
        local: bool,
        /// 输出机器可读 JSON。
        #[arg(long)]
        json: bool,
    },
    /// 打印包摘要、签名者及其是否在信任库中、各类型字段数量。
    Inspect {
        /// 来源：zip 路径、包目录、file:<zip>、dir:<目录> 或 https://...
        source: String,
        #[command(flatten)]
        trust: TrustArgs,
        /// 输出机器可读 JSON。
        #[arg(long)]
        json: bool,
    },
    /// 比较两个包的 manifest 与 data 内容。
    Diff {
        /// 旧包。
        a: String,
        /// 新包。
        b: String,
        /// 输出机器可读 JSON。
        #[arg(long)]
        json: bool,
    },
    /// 管理信任库。
    Trust {
        /// 信任库操作。
        #[command(subcommand)]
        action: TrustAction,
    },
    /// 为发布文件（SHA256SUMS）签名，与适配包签名使用不同的定义域。
    ReleaseSign {
        /// 私钥文件。
        #[arg(long)]
        key: PathBuf,
        /// 被签名的文件。
        #[arg(long = "in")]
        input: PathBuf,
        /// 输出的签名文件（单行 base64）。
        #[arg(long)]
        out: PathBuf,
    },
    /// 用发布公钥验证发布文件的签名。
    ReleaseVerify {
        /// Ed25519 公钥（32 字节的 base64）。
        #[arg(long)]
        public_key: String,
        /// 被签名的文件。
        #[arg(long = "in")]
        input: PathBuf,
        /// 签名文件。
        #[arg(long)]
        sig: PathBuf,
    },
}

/// 信任库文件位置参数。
#[derive(Debug, Clone, Args)]
pub struct TrustArgs {
    /// 信任库文件，默认 <数据目录>\config\trust.toml。
    #[arg(long)]
    pub trust: Option<PathBuf>,
    /// 数据目录（绝对路径），用于确定默认信任库位置。
    #[arg(long, conflicts_with = "trust")]
    pub data_dir: Option<PathBuf>,
}

/// 信任库操作。
#[derive(Debug, Subcommand)]
pub enum TrustAction {
    /// 列出信任的公钥。
    List {
        #[command(flatten)]
        trust: TrustArgs,
        /// 输出机器可读 JSON。
        #[arg(long)]
        json: bool,
    },
    /// 添加公钥（需要 --yes 或交互确认）。
    Add {
        #[command(flatten)]
        trust: TrustArgs,
        /// 签名者 ID。
        #[arg(long)]
        id: String,
        /// Ed25519 公钥（32 字节的 base64）。
        #[arg(long)]
        public_key: String,
        /// 说明。
        #[arg(long, default_value = "")]
        label: String,
        /// 不询问，直接添加。
        #[arg(long)]
        yes: bool,
    },
    /// 移除公钥。
    Remove {
        #[command(flatten)]
        trust: TrustArgs,
        /// 签名者 ID。
        id: String,
        /// 不询问，直接移除（与 SECURITY.md 撤销示例一致）。
        #[arg(long)]
        yes: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn security_md_trust_remove_command_parses() {
        let cli = Cli::try_parse_from([
            "deskrawl-adapt",
            "trust",
            "remove",
            "deskrawl-auto-project",
            "--yes",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::Trust {
                action: TrustAction::Remove { ref id, yes: true, .. }
            } if id == "deskrawl-auto-project"
        ));
    }

    #[test]
    fn command_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_examples_from_the_spec() {
        let cli = Cli::try_parse_from([
            "deskrawl-adapt",
            "sign",
            "p.zip",
            "--key",
            "k.key",
            "--key-id",
            "alice",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::Sign {
                replace: false,
                out: None,
                ..
            }
        ));
        let cli = Cli::try_parse_from([
            "deskrawl-adapt",
            "verify",
            "p.zip",
            "--trust",
            "t.toml",
            "--game",
            "D:\\Deskrawl",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::Verify { local: false, .. }));
        let cli = Cli::try_parse_from([
            "deskrawl-adapt",
            "release-sign",
            "--key",
            "k.key",
            "--in",
            "SHA256SUMS",
            "--out",
            "SHA256SUMS.sig",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::ReleaseSign { .. }));
        let cli = Cli::try_parse_from([
            "deskrawl-adapt",
            "release-verify",
            "--public-key",
            "AAAA",
            "--in",
            "SHA256SUMS",
            "--sig",
            "SHA256SUMS.sig",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::ReleaseVerify { .. }));
        assert!(
            Cli::try_parse_from([
                "deskrawl-adapt",
                "verify",
                "p.zip",
                "--trust",
                "t.toml",
                "--data-dir",
                "C:\\d"
            ])
            .is_err()
        );
    }
}
