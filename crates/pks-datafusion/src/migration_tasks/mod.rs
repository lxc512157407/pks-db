//! 迁移任务管理 — 迁移生命周期管理（Plan3 五）
//!
//! 提供迁移任务的创建、查询、暂停、取消、断点续传能力。
//! 任务持久化到 `__migration_tasks` 系统表，支持：
//!   - 任务列表（按状态/时间筛选）
//!   - 任务详情（实时进度、统计）
//!   - 状态控制（暂停/恢复/取消）
//!   - 断点续传（记录 last_processed_row）
//!   - 审计日志（每次状态变更记录）
//!
//! # 任务状态机
//!
//! ```text
//! Pending → Running → (Paused → Running) → Completed
//!                    ↓                     ↓
//!                  Failed                Cancelled
//! ```

use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use crate::storage::pks_backend::CompactValue;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::datafusion::mapping_engine::FieldMapping;

fn default_field_mappings() -> Vec<FieldMapping> {
    Vec::new()
}

/// `__migration_tasks` 系统表名。
pub const SYS_MIGRATION_TASKS: &str = "__migration_tasks";

/// 全局 per-task 锁注册表——防止进度回调与暂停/取消之间的 TOCTOU 竞态。
///
/// 问题场景：`update_task_progress` 执行 read-modify-write 整行（含 status 字段），
/// 与用户 `update_task_status(Paused)` 并发时，进度回调会用旧的 status 覆盖 Paused。
///
/// 解决：所有 task 写操作在 read-modify-write 期间持有该 task 的 Mutex，
/// 保证串行化。锁按 task_id 惰性创建，完成任务可安全残留（条目很小）。
static TASK_LOCKS: once_cell::sync::Lazy<dashmap::DashMap<String, Mutex<()>>> =
    once_cell::sync::Lazy::new(dashmap::DashMap::new);

/// per-task 锁守卫——持有 DashMap slot 的 Ref 和 MutexGuard。
///
/// 必须同时持有两者：Ref 防止 entry 被删除，Guard 提供互斥。
/// Drop 顺序：先 drop Guard，再 drop Ref（struct 字段声明顺序保证）。
pub struct TaskLockGuard {
    _guard: parking_lot::MutexGuard<'static, ()>,
    _ref: dashmap::mapref::one::Ref<'static, String, Mutex<()>>,
}

fn task_lock(task_id: &str) -> TaskLockGuard {
    let r = TASK_LOCKS
        .entry(task_id.to_string())
        .or_insert_with(|| Mutex::new(()))
        .downgrade();
    // SAFETY: TASK_LOCKS 是 'static（Lazy 静态变量），entry 永不删除。
    let mutex_ref: &'static Mutex<()> =
        unsafe { std::mem::transmute::<&Mutex<()>, &'static Mutex<()>>(&*r) };
    TaskLockGuard {
        _guard: mutex_ref.lock(),
        _ref: r,
    }
}

/// 迁移任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// 待执行（已创建未启动）。
    Pending,
    /// 运行中。
    Running,
    /// 已暂停。
    Paused,
    /// 已完成。
    Completed,
    /// 失败。
    Failed,
    /// 已取消。
    Cancelled,
}

impl TaskStatus {
    /// 字符串表示（持久化用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::Running => "running",
            TaskStatus::Paused => "paused",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
        }
    }

    /// 从字符串解析。
    #[allow(clippy::should_implement_trait)] // 与 as_str 对称的固有方法，非 FromStr trait 语义
    pub fn from_str(s: &str) -> Self {
        match s {
            "running" => TaskStatus::Running,
            "paused" => TaskStatus::Paused,
            "completed" => TaskStatus::Completed,
            "failed" => TaskStatus::Failed,
            "cancelled" => TaskStatus::Cancelled,
            _ => TaskStatus::Pending,
        }
    }

    /// 是否为终态（不可再变更）。
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled
        )
    }
}

// ===== 迁移版本管理（Plan3 九）=====

// ===== 模块拆分（2026-09-26，自原 1889 行单文件按层拆出）=====
// 任务状态与锁（TaskStatus/TaskLockGuard）
// 版本模型：MigrationVersion/VersionStatus + versions CRUD
mod version_model;
// 回滚：RollbackResult/rollback_version
mod rollback;
// 任务模型：MigrationTask/TaskPerfConfig
mod task_model;
// 任务表实体与序列化
mod task_store;
// 任务 CRUD（create/get/list/update/fail/delete/recover）
mod task_crud;

pub use rollback::*;
pub use task_crud::*;
pub use task_model::*;
pub use task_store::*;
pub use version_model::*;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod migration_tasks_deep_tests;
#[cfg(test)]
mod migration_versions_deep_tests;
