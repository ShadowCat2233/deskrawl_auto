//! `deskrawl-adapt`：适配包（GAP v1）命令行工具。

mod cli;
mod commands;
mod diff;
mod exit;
mod trust_file;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::Cli;

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(if error.use_stderr() { exit::USAGE } else { 0 });
        }
    };
    match commands::run(cli.command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if error.downcast_ref::<exit::AlreadyReported>().is_none() {
                eprintln!("错误：{}", describe(&error));
            }
            ExitCode::from(exit::code_of(&error))
        }
    }
}

/// 错误链拼成一行；库错误的 Display 往往已包含其来源，重复的部分只保留一次。
fn describe(error: &anyhow::Error) -> String {
    let mut text = String::new();
    for cause in error.chain() {
        let part = cause.to_string();
        if text.contains(&part) {
            continue;
        }
        if !text.is_empty() {
            text.push('：');
        }
        text.push_str(&part);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_skips_repeated_sources() {
        let io = std::io::Error::other("磁盘错误");
        let error = anyhow::Error::new(deskrawl_adapt::AdaptError::Io {
            path: std::path::PathBuf::from("a.zip"),
            source: io,
        })
        .context("读取 a.zip 失败");
        assert_eq!(
            describe(&error),
            "读取 a.zip 失败：读写 a.zip 失败：磁盘错误"
        );
    }
}
