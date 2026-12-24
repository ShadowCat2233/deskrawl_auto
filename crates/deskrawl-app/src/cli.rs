//! 命令行参数（`docs/app-spec.md` 第 1.1 节）。

use std::path::PathBuf;

use clap::Parser;
use deskrawl_http::DEFAULT_PORT;

/// deskrawl_auto：Deskrawl 背包整理助手。
#[derive(Debug, Parser)]
#[command(name = "deskrawl_auto", version)]
pub struct Cli {
    /// 本机服务端口；0 表示由系统分配。
    #[arg(long, value_name = "端口", default_value_t = DEFAULT_PORT)]
    pub port: u16,

    /// 数据目录（绝对路径）；未指定时依次使用环境变量与本地应用数据目录。
    #[arg(long, value_name = "路径")]
    pub data_dir: Option<PathBuf>,

    /// 游戏安装目录，覆盖自动定位。
    #[arg(long, value_name = "路径")]
    pub game_dir: Option<PathBuf>,

    /// 只运行本机服务，不创建窗口；首页地址打印到标准输出。
    #[arg(long)]
    pub no_window: bool,

    /// 本次运行禁止一切远程请求（覆盖设置）。
    #[arg(long)]
    pub offline: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let cli = Cli::try_parse_from(["deskrawl_auto"]).unwrap();
        assert_eq!(cli.port, DEFAULT_PORT);
        assert!(cli.data_dir.is_none() && cli.game_dir.is_none());
        assert!(!cli.no_window && !cli.offline);
    }

    #[test]
    fn parses_all_flags() {
        let cli = Cli::try_parse_from([
            "deskrawl_auto",
            "--port",
            "0",
            "--data-dir",
            "C:\\d",
            "--game-dir",
            "C:\\g",
            "--no-window",
            "--offline",
        ])
        .unwrap();
        assert_eq!(cli.port, 0);
        assert_eq!(cli.data_dir, Some(PathBuf::from("C:\\d")));
        assert_eq!(cli.game_dir, Some(PathBuf::from("C:\\g")));
        assert!(cli.no_window && cli.offline);
    }

    #[test]
    fn rejects_unknown_flag() {
        assert!(Cli::try_parse_from(["deskrawl_auto", "--hidden"]).is_err());
    }
}
