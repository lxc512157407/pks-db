//! SQL 过滤器提取模块
//!
//! 提供从SQL表达式中提取过滤条件的功能，
//! 将WHERE条件转换为DSQP兼容的过滤器格式。

// 子模块经 `use super::*` 复用以下导入（json 宏在 value_extract/entry 使用）
#[allow(unused_imports)]
use serde_json::json;
#[allow(unused_imports)]
use sqlparser::ast::{BinaryOperator, Expr};
#[allow(unused_imports)]
use std::collections::HashMap;

// ===== 模块拆分（2026-09-26，自原 755 行单文件按层拆出）=====
// 入口（extract_filters_from_query/expr + translate_expr_to_filters + translate_plain_expr）
mod entry;
// 二元算子提取（binary family + hex 解码）
mod binop;
// 值提取（extract_expr_value + extract_column_name）
mod value_extract;

pub use binop::*;
pub use entry::*;
pub use value_extract::*;

#[cfg(test)]
mod tests;
