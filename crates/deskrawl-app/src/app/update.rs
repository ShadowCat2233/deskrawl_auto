//! 更新检查与安装（`docs/m9-spec.md` 第 1 节）的应用侧编排。
//!
//! 检查不占用耗时操作槽位（自动检查不应挡住连接与刷新）；安装占用槽位，保证安装与重启时没有
//! 写操作在进行。安装成功后记录重启请求并触发服务退出，由可执行文件在释放单实例锁后以相同参数
//! 启动新版本。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use deskrawl_updater::{Candidate, CheckOutcome, UpdateError, remove_leftovers};
use serde::Serialize;
use serde_json::{Value, json};

use super::{App, blocking};
use crate::error::AppError;

/// 启动后第一次自动检查的延迟。
pub const AUTO_CHECK_DELAY: Duration = Duration::from_secs(30);
/// 自动检查的间隔。
pub const AUTO_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// 清理上一版本文件的重试次数与间隔（旧进程可能还没完全退出）。
const CLEANUP_ATTEMPTS: u32 = 10;
const CLEANUP_RETRY: Duration = Duration::from_secs(3);

/// 更新状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    /// 尚未检查。
    Idle,
    /// 正在检查。
    Checking,
    /// 已是最新版本。
    UpToDate,
    /// 有可安装的新版本。
    Available,
    /// 最新版本不可安装（缺资产、资产过大等）。
    Unavailable,
    /// 正在下载与校验。
    Downloading,
    /// 正在替换文件。
    Installing,
    /// 安装完成，正在重启。
    Restarting,
    /// 检查或安装失败。
    Failed,
}

/// 应用内的更新状态。
#[derive(Debug, Clone)]
pub(super) struct UpdateState {
    status: UpdateStatus,
    message: Option<String>,
    last_check: Option<String>,
    latest: Option<String>,
    candidate: Option<Candidate>,
    restart: bool,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            status: UpdateStatus::Idle,
            message: None,
            last_check: None,
            latest: None,
            candidate: None,
            restart: false,
        }
    }
}

impl UpdateState {
    pub(super) fn status(&self) -> UpdateStatus {
        self.status
    }

    pub(super) fn available_version(&self) -> Option<String> {
        self.candidate.as_ref().map(|c| c.version.to_string())
    }

    fn busy(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Checking
                | UpdateStatus::Downloading
                | UpdateStatus::Installing
                | UpdateStatus::Restarting
        )
    }
}

fn offline_error() -> AppError {
    AppError::Disabled(UpdateError::Offline.to_string())
}

fn unconfigured_error() -> AppError {
    AppError::Disabled(UpdateError::NotConfigured.to_string())
}

impl App {
    /// `GET /api/v1/update` 的内容。
    pub fn update_json(&self) -> Value {
        let inner = self.inner();
        let update = &inner.update;
        let mut value = json!({
            "current": self.updater.current().to_string(),
            "repository": inner.settings.update.repository,
            "auto_check": inner.settings.update.auto_check,
            "last_check": update.last_check,
            "status": update.status,
            "message": update.message,
            "latest": update.latest,
        });
        if let (Some(candidate), Value::Object(map)) = (&update.candidate, &mut value) {
            map.insert(
                "available".to_owned(),
                json!({
                    "version": candidate.version.to_string(),
                    "notes": candidate.notes,
                    "published_at": candidate.published_at,
                }),
            );
        }
        value
    }

    fn publish_update(&self) {
        self.emit("update", self.update_json().to_string());
    }

    fn set_update(&self, edit: impl FnOnce(&mut UpdateState)) {
        edit(&mut self.inner().update);
        self.publish_update();
    }

    /// 在同一把锁内校验并切换到 `Checking` 状态，防止手动与自动检查并发竞态。
    fn begin_update_check(&self) -> Result<String, AppError> {
        if self.offline() {
            return Err(offline_error());
        }
        let repository = {
            let mut inner = self.inner();
            if inner.settings.update.repository.is_empty() {
                return Err(unconfigured_error());
            }
            if inner.update.busy() {
                return Err(AppError::Busy);
            }
            inner.update.status = UpdateStatus::Checking;
            inner.update.message = None;
            inner.settings.update.repository.clone()
        };
        self.publish_update();
        Ok(repository)
    }

    /// 开始一次更新检查（`POST /api/v1/update/check`）。在同一锁内校验并切换状态，防止并发竞态。
    pub fn start_update_check(self: &Arc<Self>) -> Result<Value, AppError> {
        let repository = self.begin_update_check()?;
        let app = Arc::clone(self);
        tokio::spawn(async move { app.run_update_check(&repository).await });
        Ok(self.update_json())
    }

    async fn run_update_check(&self, repository: &str) {
        let result = self.updater.check(repository, self.offline()).await;
        let now = deskrawl_adapt::time::now_rfc3339();
        let (event, message) = match &result {
            Ok(CheckOutcome::Available(candidate)) => (
                "update_available",
                format!("发现新版本 {}", candidate.version),
            ),
            Ok(CheckOutcome::UpToDate { .. }) => (
                "update_up_to_date",
                format!("已是最新版本（{}）", self.updater.current()),
            ),
            Ok(CheckOutcome::Unavailable { reason, .. }) => ("update_unavailable", reason.clone()),
            Err(error) => ("update_check_failed", format!("检查更新失败：{error}")),
        };
        self.set_update(|update| {
            update.last_check = Some(now);
            update.message = Some(message.clone());
            match result {
                Ok(CheckOutcome::Available(candidate)) => {
                    update.status = UpdateStatus::Available;
                    update.latest = Some(candidate.version.to_string());
                    update.candidate = Some(candidate);
                }
                Ok(CheckOutcome::UpToDate { latest }) => {
                    update.status = UpdateStatus::UpToDate;
                    update.latest = latest.map(|v| v.to_string());
                    update.candidate = None;
                }
                Ok(CheckOutcome::Unavailable { version, .. }) => {
                    update.status = UpdateStatus::Unavailable;
                    update.latest = Some(version.to_string());
                    update.candidate = None;
                }
                Err(_) => update.status = UpdateStatus::Failed,
            }
        });
        self.log(
            "update",
            event,
            message,
            json!({ "repository": repository, "current": self.updater.current().to_string() }),
        );
    }

    /// 开始下载、校验并安装已发现的新版本（`POST /api/v1/update/install`），返回操作 ID。
    pub fn start_update_install(self: &Arc<Self>) -> Result<String, AppError> {
        if self.offline() {
            return Err(offline_error());
        }
        if super::lock(&self.managed)
            .machine()
            .state
            .status
            .is_active()
        {
            return Err(AppError::Busy);
        }
        let install_dir = self
            .executable
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .ok_or_else(|| AppError::Internal("无法确定当前可执行文件所在目录".to_owned()))?;
        let candidate = {
            let inner = self.inner();
            if inner.update.busy() {
                return Err(AppError::Busy);
            }
            inner.update.candidate.clone()
        };
        let Some(candidate) = candidate else {
            return Err(AppError::NoUpdate(
                "请先检查更新；只有发现可安装的新版本后才能安装".to_owned(),
            ));
        };
        let op = self.begin("update_install")?;
        {
            let mut inner = self.inner();
            if inner.update.busy() {
                drop(inner);
                self.finish(&op.id, Err("更新任务冲突".to_owned()));
                return Err(AppError::Busy);
            }
            inner.update.status = UpdateStatus::Downloading;
            inner.update.message = Some(format!("正在下载并校验 {}", candidate.version));
        }
        self.publish_update();
        let app = Arc::clone(self);
        let id = op.id.clone();
        tokio::spawn(async move {
            let result = app.run_update_install(&candidate, install_dir).await;
            let restart = result.is_ok();
            app.finish(&id, result);
            if restart {
                app.shutdown.trigger();
            }
        });
        Ok(op.id)
    }

    async fn run_update_install(
        &self,
        candidate: &Candidate,
        install_dir: PathBuf,
    ) -> Result<String, String> {
        let version = candidate.version.to_string();
        let result = self.install_steps(candidate, install_dir).await;
        let (event, message) = match &result {
            Ok(message) => ("update_installed", message.clone()),
            Err(message) => ("update_install_failed", message.clone()),
        };
        self.set_update(|update| match &result {
            Ok(message) => {
                update.status = UpdateStatus::Restarting;
                update.message = Some(message.clone());
                update.restart = true;
            }
            Err(message) => {
                update.status = UpdateStatus::Failed;
                update.message = Some(message.clone());
            }
        });
        self.log(
            "update",
            event,
            message,
            json!({ "version": version, "current": self.updater.current().to_string() }),
        );
        result
    }

    async fn install_steps(
        &self,
        candidate: &Candidate,
        install_dir: PathBuf,
    ) -> Result<String, String> {
        let prepared = self
            .updater
            .prepare(candidate, self.offline())
            .await
            .map_err(|e| format!("更新未安装：{e}；已下载的文件保留在更新目录中"))?;
        self.set_update(|update| {
            update.status = UpdateStatus::Installing;
            update.message = Some(format!("正在安装 {}", prepared.version));
        });
        let updater = self.updater.clone();
        let installed = blocking(move || {
            updater
                .install(&prepared, &install_dir)
                .map_err(|e| AppError::Internal(e.to_string()))
        })
        .await
        .map_err(|e| match e {
            AppError::Internal(reason) => format!("更新未安装：{reason}"),
            other => format!("更新未安装：{other}"),
        })?;
        Ok(format!(
            "已安装 {}（替换 {} 个文件），正在重新启动",
            candidate.version,
            installed.files.len()
        ))
    }

    /// 安装成功、需要以相同参数重新启动。
    pub fn restart_requested(&self) -> bool {
        self.inner().update.restart
    }

    /// 启动自动检查任务（启动 30 秒后一次，之后每 24 小时一次）；服务退出时结束。
    /// 运行中把 `auto_check` 从关改为开时，30 秒后检查一次。需要在 tokio 运行时中调用。
    pub fn spawn_update_checker(self: &Arc<Self>) {
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let mut enabled = app.inner().settings.update.auto_check;
            let mut due = tokio::time::Instant::now() + AUTO_CHECK_DELAY;
            loop {
                tokio::select! {
                    () = app.shutdown.triggered() => break,
                    () = app.update_wake.notified() => {
                        let now_enabled = app.inner().settings.update.auto_check;
                        if now_enabled && !enabled {
                            due = tokio::time::Instant::now() + AUTO_CHECK_DELAY;
                        }
                        enabled = now_enabled;
                        continue;
                    }
                    () = tokio::time::sleep_until(due) => {}
                }
                due = tokio::time::Instant::now() + AUTO_CHECK_INTERVAL;
                if !enabled {
                    continue;
                }
                if let Ok(repository) = app.begin_update_check() {
                    app.run_update_check(&repository).await;
                }
            }
        });
    }

    /// 后台删除上一版本留下的 `*.old-*` 与 `*.new-*` 文件；旧进程可能仍在退出，失败时重试。
    pub fn spawn_leftover_cleanup(self: &Arc<Self>) {
        let Some(dir) = self
            .executable
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
        else {
            return;
        };
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let mut removed_total = Vec::new();
            for attempt in 1..=CLEANUP_ATTEMPTS {
                let target = dir.clone();
                let Ok((removed, failed)) = blocking(move || Ok(remove_leftovers(&target))).await
                else {
                    return;
                };
                removed_total.extend(removed);
                if failed.is_empty() || attempt == CLEANUP_ATTEMPTS {
                    if !removed_total.is_empty() || !failed.is_empty() {
                        let names: Vec<String> = removed_total
                            .iter()
                            .filter_map(|p| p.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .collect();
                        app.log(
                            "update",
                            "leftovers_removed",
                            format!(
                                "已删除上一版本留下的 {} 个文件{}",
                                names.len(),
                                if failed.is_empty() {
                                    String::new()
                                } else {
                                    format!("；{} 个无法删除：{}", failed.len(), failed.join("；"))
                                }
                            ),
                            json!({ "removed": names, "failed": failed }),
                        );
                    }
                    return;
                }
                tokio::select! {
                    () = app.shutdown.triggered() => return,
                    () = tokio::time::sleep(CLEANUP_RETRY) => {}
                }
            }
        });
    }
}
