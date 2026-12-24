use crate::document::{DocumentKind, DocumentValue};
use crate::error::StoreError;

/// 一步迁移 `vN -> vN+1`：纯函数，结果必须把 `schema` 设为 `N+1`。
pub type MigrationFn = fn(DocumentValue) -> Result<DocumentValue, MigrationError>;

/// 迁移步骤报告的错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct MigrationError {
    message: String,
}

impl MigrationError {
    /// 以说明文字构造。
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// 各文档的有序迁移表。
///
/// 所有文档的初始版本为 1；第 `i` 步（从 0 起）把 `v(i+1)` 迁移到 `v(i+2)`，
/// 因此当前版本 = 1 + 步骤数。
#[derive(Debug, Clone, Default)]
pub struct MigrationTable {
    steps: [Vec<MigrationFn>; 4],
}

impl MigrationTable {
    /// 本程序内置的迁移表。本里程碑各文档当前版本均为 1，迁移表为空。
    pub fn builtin() -> Self {
        Self::default()
    }

    /// 替换某文档的迁移步骤，主要供测试注入。
    #[must_use]
    pub fn with_steps(mut self, kind: DocumentKind, steps: Vec<MigrationFn>) -> Self {
        self.steps[kind.index()] = steps;
        self
    }

    /// 某文档的当前 schema 版本。
    pub fn current_schema(&self, kind: DocumentKind) -> u32 {
        u32::try_from(self.steps[kind.index()].len())
            .unwrap_or(u32::MAX - 1)
            .saturating_add(1)
    }

    /// 从 `from` 依次迁移到当前版本；`from` 已是当前版本时原样返回。
    pub(crate) fn migrate(
        &self,
        kind: DocumentKind,
        mut value: DocumentValue,
        from: u32,
    ) -> Result<DocumentValue, StoreError> {
        let current = self.current_schema(kind);
        let steps = &self.steps[kind.index()];
        let mut version = from.max(1);
        while version < current {
            let failure = |reason: String| StoreError::Migration {
                kind,
                from: version,
                reason,
            };
            let step = usize::try_from(version - 1)
                .ok()
                .and_then(|i| steps.get(i))
                .ok_or_else(|| failure("缺少迁移步骤".to_owned()))?;
            let next = version + 1;
            value = step(value).map_err(|e| failure(e.to_string()))?;
            if value.format() != kind.format() {
                return Err(failure("迁移结果的格式与文档不符".to_owned()));
            }
            if value.schema() != Some(u64::from(next)) {
                return Err(failure(format!("迁移结果的 schema 不是 {next}")));
            }
            version = next;
        }
        Ok(value)
    }
}
