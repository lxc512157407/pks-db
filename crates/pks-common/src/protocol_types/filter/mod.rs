//! Filter operations and parse_filter
//!
//! DSQP 协议过滤器解析模块，提供查询条件解析功能。
//!
//! 第十六拆（filter.rs 771 行 → 3 文件目录）：
//! - `op.rs`：FilterOp 枚举 + SpatialOpKind 枚举
//! - `parser.rs`：解析函数族（parse_filter / parse_*_op / try_*_op / build_simple_op）
//! - `tests.rs`：单元测试

use serde_json::Value;

// 重新导出更新操作解析函数
pub use super::update_operations::parse_update_operation;

pub use op::{FilterOp, MAX_FILTER_DEPTH, MAX_TOTAL_CONDITIONS};
pub use parser::parse_filter;

mod op;
mod parser;
#[cfg(test)]
mod tests;
