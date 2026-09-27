//! lib.rs 实现域（自 lib.rs 目录化拆分）。

#[cfg(feature = "sql-compat")]
pub mod ddl;
pub mod plugin;
