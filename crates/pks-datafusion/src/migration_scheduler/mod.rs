//! 迁移调度器（Plan3 七）—— 定时触发迁移任务的 cron 调度器。
//!
//! ## 设计
//!
//! 调度规则持久化到 `__migration_schedules` 系统表。一个后台 tick 循环
//! （`MigrationScheduler::start`，在 tokio::spawn 中运行）每分钟检查所有启用的
//! 调度规则，匹配当前时间则触发对应的迁移任务。
//!
//! ## Cron 表达式（简化版）
//!
//! 支持 5 字段标准 cron：`分 时 日 月 周`，每字段支持：
//! - `*`：任意值
//! - `N`：固定值（如 `30`）
//! - `*/N`：步进（如 `*/15` = 每 15 分钟）
//! - `N-M`：范围（如 `9-17`）
//!
//! 不支持：列表（`1,3,5`）、L/W/# 等扩展语法。
//!
//! ## 触发流程
//!
//! ```text
//! tick (每 60s)
//!   │
//!   ├─ 遍历所有 enabled 调度规则
//!   ├─ cron_match(rule.cron, now)?
//!   │    ├─ 匹配 → 创建 MigrationTask(Pending) + spawn MigrationExecutor.execute_import
//!   │    └─ 不匹配 → 跳过
//!   └─ 更新 rule.last_run_at
//! ```

use crate::datafusion::mapping_engine::stable_str_key;
use crate::datafusion::migration_executor::MigrationExecutor;
use crate::datafusion::migration_tasks::{
    MigrationTask, TaskStatus, create_task, generate_task_id, update_task_status,
};
use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use crate::net_guard::validate_safe_url;
use crate::storage::pks_backend::CompactValue;
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// `__migration_schedules` 系统表名。
pub const SYS_MIGRATION_SCHEDULES: &str = "__migration_schedules";

/// 调度规则。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleRule {
    /// 规则 ID（唯一标识）。
    pub rule_id: String,
    /// 规则名称（展示用）。
    pub name: String,
    /// Cron 表达式（5 字段：分 时 日 月 周）。
    pub cron: String,
    /// 源文件路径。
    pub source: String,
    /// 源格式（csv/parquet/json/xlsx）。
    pub format: String,
    /// 目标 PKS 表名。
    pub target_table: String,
    /// 写入模式（append/overwrite/upsert）。
    pub write_mode: String,
    /// 是否启用。
    pub enabled: bool,
    /// 最后执行时间（RFC3339）。
    #[serde(default)]
    pub last_run_at: Option<String>,
    /// 创建时间（RFC3339）。
    pub created_at: String,
    /// 增量同步：是否只复制上次执行后变化的数据。
    #[serde(default)]
    pub incremental: bool,
    /// 增量同步时间戳字段名（如 updated_at / last_modified）。
    #[serde(default)]
    pub timestamp_field: Option<String>,
    /// 上次增量同步时间点（RFC3339），用于 WHERE timestamp_field > last_sync_time。
    #[serde(default)]
    pub last_sync_time: Option<String>,
    /// 失败重试：最大重试次数（0 = 不重试）。
    #[serde(default)]
    pub max_retries: i32,
    /// 失败重试：首次重试等待秒数（指数退避基数）。
    #[serde(default)]
    pub retry_backoff_secs: i32,
    /// 通知 webhook URL（完成后 POST JSON，空 = 不通知）。
    #[serde(default)]
    pub notify_url: Option<String>,
}

// ===== 模块拆分（2026-09-26，自原 1001 行单文件按层拆出）=====
// ScheduleRule 类型 + 实体定义
mod rule_entity;
// CRUD（create/get/list/delete/update + trigger + webhook）
mod crud;
// cron 表达式解析与匹配
mod cron;
// 调度循环（start_scheduler/tick/trigger_from_schedule）
mod scheduler_loop;
// 序列化（rule_to_values/values_to_rule/hash_key）
mod codec;

pub use cron::*;
pub(crate) use codec::*;
pub use crud::*;
pub use rule_entity::*;
pub use scheduler_loop::*;

#[cfg(test)]
mod tests;
