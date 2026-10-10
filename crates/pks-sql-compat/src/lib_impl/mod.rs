//! lib.rs 实现域（自 lib.rs 目录化拆分）。

#[cfg(feature = "sql-compat")]
pub mod ddl;
#[cfg(feature = "sql-compat")]
pub mod dml_enh;
#[cfg(feature = "sql-compat")]
pub mod merge;
#[cfg(all(test, feature = "datafusion-integration"))]
pub mod compat_integration_tests;
#[cfg(feature = "sql-compat")]
pub mod update_semantics;
pub mod plugin;
