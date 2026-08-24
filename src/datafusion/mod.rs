//! DataFusion 集成插件（feature `datafusion-integration`）——Plan34 S5-批C 薄转发层。
//!
//! 本体已迁 [`pks_datafusion`]（crates/pks-datafusion），此处仅保留 root 时代
//! `crate::datafusion::X` 路径兼容（mcp/cli/bin 消费点零改动）。
//!
//! ## 设计定位（docs/plan-datafusion-integration.md）
//!
//! 可选插件，与 `crate::sql_compat` 平行，**不修改底层存储/执行核心**：
//! 只读复用 `PksDb` 公开访问器（storage()/entity_graph()），存储与查询解耦。
//! 双路由：简单 SQL→DSQP 直译；复杂 SQL（JOIN/子查询/聚合）→ DataFusion 兜底。

pub use pks_datafusion::*;
