//! `PksSessionContext` — 封装 DataFusion `SessionContext`，把 PKS 表注册进去并执行 SQL。
//!
//! 只读复用 `PksDb` 的 `storage()` / `entity_graph()` 公开访问器，不改核心。
//! 调方拿到 `Vec<RecordBatch>`（Arrow 列存结果），可自行转换为 JSON 或其它格式。
//!
//! ## 外部数据源注册（plans/2.dashboard数据导入导出.md）
//!
//! 除 PKS 本地表外，还可注册外部数据源（CSV/Parquet/JSON 文件、PostgreSQL/MySQL 数据库）
//! 为 DataFusion catalog，让 SQL 能像查本地表一样查外部数据。详见：
//! - [`PksSessionContext::register_external_file`]
//! - [`PksSessionContext::register_external_db`]
//! - [`PksSessionContext::infer_external_schema`]

use crate::datafusion::foreign_provider::{
    ExternalSourceKind, ForeignTableMeta, ForeignTableProvider,
};
use crate::datafusion::pks_provider::PksTableProvider;
use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::storage::pks_backend::StorageBackend;
use datafusion::catalog::TableProvider;
use datafusion::execution::session_state::{SessionState, SessionStateBuilder};
use datafusion::prelude::SessionContext;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

#[cfg(feature = "sql-compat")]
use crate::sql_compat::functions::*;

/// PKS 的 DataFusion 会话上下文。

pub struct PksSessionContext {
    ctx: SessionContext,
    storage: Arc<dyn StorageBackend>,
    entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
    /// 外部表元数据注册表：DataFusion 注册名 → 元数据句柄。
    ///
    /// QueryRouter 通过此表判断哪些是外部表（用于路由决策和按需复制触发）。
    foreign_tables: Arc<dashmap::DashMap<String, Arc<RwLock<ForeignTableMeta>>>>,
    /// 外部表 provider 包装器注册表：DataFusion 注册名 → ForeignTableProvider 句柄。
    ///
    /// 本地化完成后由 router 调 `ForeignTableProvider::swap_to_local()` 把内部 provider
    /// 从外部源（ListingTable/Postgres…）替换为 PKS 本地表 provider，后续查询即走 DSQP 快路径。
    /// 与 `foreign_tables` 一一对应（同一注册名）。
    foreign_providers: Arc<dashmap::DashMap<String, Arc<ForeignTableProvider>>>,
    /// 视图注册表（2026-09-29，CREATE VIEW 持久化）：视图名 → 完整 CREATE VIEW 文本。
    /// 由 `PksDb.views` 克隆而来（Arc 共享），会话启动时据其重注册进 DF catalog，
    /// 使持久化视图跨重启可见可查。
    views: Arc<dashmap::DashMap<String, String>>,
    /// 视图是否已在本会话重注册（一次性守卫，避免每次查询重复注册）。
    views_bootstrapped: Arc<AtomicBool>,
}

mod ctor;
pub use ctor::*;
mod information_schema_ext;
mod pg_catalog_ext;
mod external;
mod external_lifecycle;
mod external_meta;
mod external_register;
pub use external::*;
pub use external_lifecycle::*;
pub use external_meta::*;
pub use external_register::*;
#[cfg(feature = "datafusion-integration")]
pub(crate) use external::parse_conn_str_params;
pub(crate) use external::mask_error;
mod session;
pub use session::*;

#[cfg(test)]
mod conn_str_tests;
#[cfg(test)]
mod copy_arrow_e2e_tests;
#[cfg(test)]
mod delete_rewrite_probe;
#[cfg(test)]
mod context_foreign_meta_tests;
#[cfg(test)]
mod mask_error_tests;
#[cfg(test)]
mod context_foreign_lifecycle_r15e_tests;
#[cfg(test)]
mod b49_bit_bridge_scope_tests;
#[cfg(test)]
mod dedup_uppercase_from_regression_tests;
#[cfg(test)]
mod frame_exclude_e2e_tests;
