//! 替换可执行文件所在目录中的文件、失败时恢复、重启与清理旧文件（`docs/m9-spec.md` 第 1.3 节
//! 第 5、6 步）。

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use semver::Version;

use crate::archive::is_bundle_file;
use crate::error::{UpdateError, io_error};

/// 旧文件的后缀前缀：`<名称>.old-<当前版本>`。
pub const OLD_MARKER: &str = ".old-";
/// 复制中的新文件的后缀前缀：`<名称>.new-<新版本>`。
pub const NEW_MARKER: &str = ".new-";

/// 安装结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// 替换或新增的文件名。
    pub files: Vec<String>,
    /// 改名保留的旧文件。
    pub backups: Vec<PathBuf>,
}

#[derive(Debug)]
enum Done {
    Renamed { target: PathBuf, backup: PathBuf },
    Placed { target: PathBuf },
}

fn suffixed(dir: &Path, name: &str, marker: &str, version: &Version) -> PathBuf {
    dir.join(format!("{name}{marker}{version}"))
}

/// 把 `staging` 中的 `files` 安装到 `install_dir`。
///
/// 每个文件：已有的目标先改名为 `<名称>.old-<current>`，新文件先复制为 `<名称>.new-<next>`
/// 再改名就位。任一步失败时按相反顺序撤销已完成的步骤，并在错误中说明恢复结果。
pub fn install_files(
    staging: &Path,
    files: &[String],
    install_dir: &Path,
    current: &Version,
    next: &Version,
) -> Result<Installed, UpdateError> {
    let mut done = Vec::new();
    let result = install_steps(staging, files, install_dir, current, next, &mut done);
    match result {
        Ok(()) => Ok(Installed {
            files: files.to_vec(),
            backups: done
                .into_iter()
                .filter_map(|step| match step {
                    Done::Renamed { backup, .. } => Some(backup),
                    Done::Placed { .. } => None,
                })
                .collect(),
        }),
        Err(reason) => {
            let rollback = roll_back(done);
            for name in files {
                let _ = fs::remove_file(suffixed(install_dir, name, NEW_MARKER, next));
            }
            Err(UpdateError::Install(match rollback {
                Ok(()) => format!("{reason}；已恢复原有文件"),
                Err(problems) => format!(
                    "{reason}；恢复原有文件时出错：{}。请检查 {}",
                    problems.join("；"),
                    install_dir.display()
                ),
            }))
        }
    }
}

fn install_steps(
    staging: &Path,
    files: &[String],
    install_dir: &Path,
    current: &Version,
    next: &Version,
    done: &mut Vec<Done>,
) -> Result<(), String> {
    let describe =
        |action: &str, path: &Path, e: io::Error| format!("{action} {} 失败：{e}", path.display());
    for name in files {
        if !is_bundle_file(name) {
            return Err(format!("{name} 不是发布包中的文件"));
        }
        let source = staging.join(name);
        let target = install_dir.join(name);
        let incoming = suffixed(install_dir, name, NEW_MARKER, next);
        fs::copy(&source, &incoming).map_err(|e| describe("复制", &incoming, e))?;
        // 替换原程序前先刷盘（Windows 上 FlushFileBuffers 需要写权限句柄），避免刚重命名后断电留下零字节文件。
        fs::OpenOptions::new()
            .write(true)
            .open(&incoming)
            .and_then(|file| file.sync_all())
            .map_err(|e| describe("刷盘", &incoming, e))?;
        if target.exists() {
            let backup = suffixed(install_dir, name, OLD_MARKER, current);
            match fs::remove_file(&backup) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(describe("删除遗留的", &backup, e)),
            }
            fs::rename(&target, &backup).map_err(|e| describe("改名", &target, e))?;
            done.push(Done::Renamed {
                target: target.clone(),
                backup,
            });
        }
        fs::rename(&incoming, &target).map_err(|e| describe("移入", &target, e))?;
        done.push(Done::Placed { target });
    }
    Ok(())
}

fn roll_back(done: Vec<Done>) -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    for step in done.into_iter().rev() {
        match step {
            Done::Placed { target } => {
                if let Err(e) = fs::remove_file(&target) {
                    problems.push(format!("删除 {} 失败：{e}", target.display()));
                }
            }
            Done::Renamed { target, backup } => {
                if let Err(e) = fs::rename(&backup, &target) {
                    problems.push(format!(
                        "把 {} 改回 {} 失败：{e}",
                        backup.display(),
                        target.display()
                    ));
                }
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// 是否为更新器生成的旧文件或未完成的新文件：`<发布包文件名>.old-<版本>` 或 `.new-<版本>`。
pub fn is_leftover(name: &str) -> bool {
    [OLD_MARKER, NEW_MARKER].iter().any(|marker| {
        name.split_once(marker)
            .is_some_and(|(base, version)| is_bundle_file(base) && Version::parse(version).is_ok())
    })
}

/// 删除 `install_dir` 中上一版本留下的文件（见 [`is_leftover`]）。返回已删除的文件与删除失败的原因。
///
/// 这些文件由更新器生成、可再生，不属于用户数据。刚退出的旧进程可能仍占用它的可执行文件，
/// 删除失败时留到下次启动再试。
pub fn remove_leftovers(install_dir: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let mut removed = Vec::new();
    let mut failed = Vec::new();
    let entries = match fs::read_dir(install_dir) {
        Ok(entries) => entries,
        Err(e) => return (removed, vec![format!("{}：{e}", install_dir.display())]),
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_leftover(&name) || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        match fs::remove_file(&path) {
            Ok(()) => removed.push(path),
            Err(e) => failed.push(format!("{}：{e}", path.display())),
        }
    }
    (removed, failed)
}

/// 以给定参数启动新进程，不等待它退出。
pub fn restart(program: &Path, args: &[OsString]) -> Result<(), UpdateError> {
    Command::new(program)
        .args(args)
        .spawn()
        .map(drop)
        .map_err(io_error(program))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftover_names() {
        assert!(is_leftover("deskrawl_auto.exe.old-0.1.0"));
        assert!(is_leftover("README.md.new-0.2.0-beta.1"));
        assert!(!is_leftover("deskrawl_auto.exe"));
        assert!(!is_leftover("notes.txt.old-0.1.0"));
        assert!(!is_leftover("deskrawl_auto.exe.old-latest"));
        assert!(!is_leftover("deskrawl_auto.exe.bak"));
    }
}
