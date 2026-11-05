//! DataFusion 集成插件（feature `datafusion-integration`）
//!
//! ## 设计定位（docs/plan-datafusion-integration.md）
//!
//! 本模块是 **可选插件**，与 `crate::sql_compat` 平行，**不修改 PKS-DB 底层存储/执行核心**：
//! - 只读复用 `PksDb` 现有公开访问器（[`PksDb::storage`](crate::engine::PksDb::storage)、
//!   [`PksDb::entity_graph`](crate::engine::PksDb::entity_graph)），通过 `StorageBackend` trait 读数据。
//! - 存储与查询解耦：DataFusion 仅作为存储层之上的只读查询消费者。
//!
//! ## 双路由（DSQP / DataFusion）
//!
//! - 简单 SQL（能转译为 DSQP）→ 继续走 [`PksDb`](crate::engine::PksDb) 的 DSQP 直译执行路径。
//! - 复杂 SQL（JOIN / 子查询 / 聚合等，无法转译 DSQP）→ 经 [`router`] 兜底到 DataFusion 执行。
//!
//! ## 子模块
//!
//! - [`arrow_conv`]：`FieldType`/`CompactValue`/`Row` → Arrow 类型转换（纯函数）。
//! - [`pks_provider`]：`PksTableProvider`（impl `TableProvider`），适配 PKS 存储为 DataFusion 数据源。
//! - [`context`]：`PksSessionContext`，封装 DataFusion `SessionContext` 并注册 PKS 表。
//! - [`router`]：`PksSqlRouter`，DSQP / DataFusion 双路由（需同时启用 `sql-compat`）。

// Plan34 别名区：域内文件 root 时代 crate:: 路径零改动
// engine/sql_compat/protocol → crate re-export；net_guard → pks_obs 模块
pub use pks_engine as engine;
pub use pks_protocol as protocol;
pub use pks_obs::net_guard;
// auth → pks_auth（pks_provider 消费 owner_read_filter/current_principal 面）
pub use pks_auth as auth;
// error/entity → pks_common；storage → pks_storage（columnar_store）+ pks_common 合成门面（pks_backend）
pub use pks_common::error;
pub use pks_common::entity;
pub mod storage {
    /// BATCH-15 九期后续：zone 剪枝进程内开关（值对拍用）。
    /// 默认启用；`set_zone_prune(false)` 后 provider 产空 hint 表（行为
    /// 等价剪枝不存在）。OnceLock 线程安全、无 env unsafe、静态无并发翻转。
    pub fn zone_prune_disabled() -> bool {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ZONE_PRUNE_OFF: AtomicBool = AtomicBool::new(false);
        ZONE_PRUNE_OFF.load(Ordering::Relaxed)
    }

    /// 值对拍双跑的"关"臂调用；测试结束须 `set_zone_prune(true)` 复原。
    pub fn set_zone_prune(enabled: bool) {
        use std::sync::atomic::{AtomicBool, Ordering};
        static ZONE_PRUNE_OFF: AtomicBool = AtomicBool::new(false);
        ZONE_PRUNE_OFF.store(!enabled, Ordering::Relaxed);
    }

    pub mod pks_backend {
        pub use pks_common::storage_backend::*;
        pub use pks_common::value::{CompactValue, Row};
        // plan37：无锁并行流需要真实 PaxBackend（downcast）与 LazyChunkStream
        pub use pks_storage::pax_backend::pax_lazy_stream;
        pub use pks_storage::pax_backend::PaxBackend;
        /// C-2 深化：GIN 候选率仪表快照（provider 侧取基线/终值，
        /// EXPLAIN ANALYZE 逐 plan 归因剪枝率）。
        pub use pks_storage::pax_backend::utils::gin_prune_snapshot;
        pub mod types {
            pub use pks_common::value::{CompactValue, Row, SmallStr};
        }
        pub mod decimal {
            pub use pks_common::decimal::*;
        }
    }
    pub use pks_storage::columnar_store;
}
// datafusion 自指（域内 crate::datafusion::X 路径）
pub mod datafusion {
    pub use crate::*;
}
#[cfg(feature = "sql-compat")]
pub use pks_sql_compat as sql_compat;

pub mod arrow_conv;
#[cfg(feature = "sql-compat")]
pub mod cache;
pub mod context;
pub mod copy_engine;
pub mod file_reader;
pub mod foreign_provider;
pub mod mapping_engine;
pub mod migration_executor;
pub mod migration_scheduler;
pub mod migration_tasks;
pub mod pks_provider;
pub mod pks_scan_exec;
pub mod dml_safe_cse;
pub mod recursive_depth_guard;
pub mod semi_join_build_side;
pub mod projection_in_subquery;
pub mod mysql_type_bridge;
#[cfg(feature = "sql-compat")]
pub mod pg_json_agg;
#[cfg(feature = "sql-compat")]
pub mod pg_row_json;
pub mod read_csv_table_fn;
pub mod read_arrow_table_fn;
pub mod read_parquet_table_fn;
pub mod read_json_table_fn;
pub mod check_estimated_rows_table_fn;
#[cfg(feature = "sql-compat")]
pub mod regexp_match_all_table_fn;
#[cfg(feature = "sql-compat")]
pub mod router;
#[cfg(feature = "sql-compat")]
pub mod router_projection;
#[cfg(feature = "sql-compat")]
pub mod router_utils;
pub mod txn_session_registry;
pub mod verification;

#[cfg(feature = "sql-compat")]
pub use cache::{CacheStats, DataFusionCache};
pub use context::PksSessionContext;
pub use copy_engine::{
    CopyEngine, CopyStats, SYS_FOREIGN_TABLES, WriteMode, ensure_foreign_tables_table,
    load_foreign_tables, persist_foreign_table_meta,
};
pub use file_reader::PreviewResult;
pub use file_reader::validate_import_path;
pub use foreign_provider::{ExternalSourceKind, ForeignTableMeta, ForeignTableProvider};
pub use mapping_engine::{
    FieldMapping, MappingEngine, MappingResult, MappingTemplate, RiskLevel, SYS_MAPPING_TEMPLATES,
    SourceFieldInfo, TransformRule, apply_mapping_with_defaults, delete_template,
    ensure_mapping_templates_table, list_templates, load_template, record_template_use,
    save_template,
};
pub use migration_executor::MigrationExecutor;
pub use migration_scheduler::{
    SYS_MIGRATION_SCHEDULES, ScheduleRule, create_schedule, cron_match, delete_schedule,
    ensure_schedules_table, get_schedule, list_schedules, start_scheduler, trigger_schedule_by_id,
    update_schedule,
};
pub use migration_tasks::{
    MigrationTask, MigrationVersion, RollbackResult, SYS_MIGRATION_TASKS, SYS_MIGRATION_VERSIONS,
    TaskPerfConfig, TaskStatus, create_task, create_version, delete_task, ensure_versions_table,
    fail_task, generate_task_id, get_task, get_version, list_tasks, list_versions,
    migration_tasks_entity_def, recover_orphan_tasks, rollback_version, update_task_progress,
    update_task_status,
};
pub use pks_provider::PksTableProvider;
#[cfg(feature = "sql-compat")]
pub use router::{ForeignLocalizationInfo, PksSqlRouter, RouteResult};
pub use verification::{
    SampleComparison, SampleStatus, VerificationReport, VerificationStatus, verify_migration,
};

/// SQL 标识符安全引用（DataFusion 标准 SQL 用双引号包裹标识符）。
///
/// 处理 `schema.table` 形式：分别引用两段，输出 `"schema"."table"`。
/// 转义内嵌双引号（`"` → `""`）。
pub fn quote_ident(ident: &str) -> String {
    ident
        .split('.')
        .map(quote_single_ident)
        .collect::<Vec<_>>()
        .join(".")
}

/// 引用单个标识符段（不含 `.`）。
fn quote_single_ident(seg: &str) -> String {
    let needs_quote = seg.is_empty()
        || seg.contains('"')
        || seg.contains(' ')
        || seg
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
        || seg.chars().any(|c| !c.is_ascii_alphanumeric() && c != '_');
    if needs_quote {
        format!("\"{}\"", seg.replace('"', "\"\""))
    } else {
        seg.into()
    }
}
