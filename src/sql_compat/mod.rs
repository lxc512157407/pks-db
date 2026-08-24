//! SQL 兼容插件（基于 sqlparser-rs）——Plan34 S5-批B 薄转发层。
//!
//! 本体已迁 [`pks_sql_compat`]（crates/pks-sql-compat），此处仅保留
//! root 时代 `crate::sql_compat::X` 路径兼容（datafusion/mcp 消费点零改动）。
//!
//! 功能：将 SQL 查询转译为 DSQP 操作（sqlparser 解析 → translator 转译 →
//! PksDb 执行）。启用 feature：`sql-compat`。

pub use pks_sql_compat::*;
