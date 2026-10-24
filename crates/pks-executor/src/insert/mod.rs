//! DsqpExecutor INSERT/UPSERT 域（insert.rs 目录化 1:1 下沉）。

/// 插入模块 - 负责处理 Insert 和 Upsert 操作
///
/// 职责：
/// 1. 数据验证和转换
/// 2. 自动生成主键（ID）
/// 3. 调用存储后端写入数据
/// 4. 触发自动索引（向量/文本）
///
/// 设计原则：
/// - 单一职责：只负责写入，不关心查询
/// - 自动化：ID 生成和索引自动完成
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
#[cfg(feature = "fulltext")]
use crate::storage::bm25::TextPostingIndex;
use serde_json::{Value, json};
use std::collections::HashMap;


mod insert_indexes;
mod insert_main;
mod insert_persist;
mod insert_row_prep;
mod insert_upsert;

pub use insert_main::*;
pub use insert_upsert::*;
#[cfg(test)]
mod insert_deep_tests;

#[cfg(test)]
mod plan70_bool_coerce_tests;

#[cfg(test)]
mod insert_upsert_deep_tests;

#[cfg(test)]
mod nopk_dual_channel_tests;

