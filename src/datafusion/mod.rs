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

pub mod arrow_conv;
pub mod cache;
pub mod context;
pub mod pks_provider;
#[cfg(feature = "sql-compat")]
pub mod router;
#[cfg(feature = "sql-compat")]
pub mod router_utils;

pub use cache::{CacheStats, DataFusionCache};
pub use context::PksSessionContext;
pub use pks_provider::PksTableProvider;
#[cfg(feature = "sql-compat")]
pub use router::{PksSqlRouter, RouteResult};
