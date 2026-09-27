//! 路由器辅助函数
//!
//! 提供表名提取、缓存失效、SQL复杂度检测等辅助功能。

use sqlparser::ast::{
    CopySource, Expr, FromTable, GroupByExpr, ObjectName, SelectItem, SetExpr, Statement,
    TableFactor, TableObject, TableVersion, Value, ValueWithSpan,
};

// ===== 模块拆分（2026-09-26，自原 714 行单文件按层拆出）=====
mod entry;
mod pitr;
mod invalidation;
mod complexity;

pub use entry::*;
pub use invalidation::*;
pub use complexity::*;
pub use pitr::*;

#[cfg(test)]
mod tests;
