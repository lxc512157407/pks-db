//! SQL → DsqpRequest 转译器
//!
//! 将 sqlparser-rs 的 Statement 转换为 PKS-DB 的 DsqpRequest。
//! 支持简单 CRUD 操作，复杂查询暂不支持。

// 重新导出过滤器提取模块（translator_filters 在 mod.rs 中声明为 sql_compat 直接子模块）
use crate::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};
use sqlparser::ast::{DataType, ExactNumberInfo, Expr, Query, SetExpr, Statement, Value};
use std::collections::HashMap;

/// SQL 类型（sqlparser `DataType`）→ PKS-DB `FieldType`（#16 类型 DDL）。
///
/// 存储层（FieldType 枚举 / Arrow 双向转译 / ExtendedValue 运行时值 / bitcask 写入编码）
/// 对所有类型已实现，唯一缺口就是本转译 + CREATE TABLE 列解析。
/// 映射规则对齐 `plans/1.数据库字段映射.md` §1.1 FieldType→Arrow 表与 §1.2 反向推断。

// ===== 模块拆分（2026-09-26，自原 1647 行单文件按层拆出）=====
// SQL 类型 → PKS FieldType 映射
mod type_map;
// 入口：translate_statement_to_dsqp(_with_schema) 与表名提取
mod entry;
// SELECT 家族（投影/分页/排序）
mod translate_select;
// DML 家族（INSERT/UPDATE/DELETE/VALUES）
mod translate_dml;

pub use entry::*;
pub use type_map::*;
pub(crate) use translate_dml::*;
pub(crate) use translate_select::*;

#[cfg(test)]
mod tests;
