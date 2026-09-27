//! 列存表 (Columnar Table) — 表定义与数据操作
//!
//! 包含表模式定义、列存表的 CRUD 操作、
//! 向量化扫描、过滤、聚合计算等功能。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::block::{BLOCK_SIZE, ColumnBlock};
use super::types::Encoding;
use super::types::{Aggregation, ColumnType, ColumnValue, compare_values};
use super::zone_map::ZoneMap;

/// 默认 flush 间隔：100ms
/// 高并发时 100ms 攒大批量（高效），低并发时 100ms 攒小批量（低延迟）
/// 自动适配批量大小，只需一个变量
pub(crate) const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_millis(100);

/// 列过滤谓词：(列名, 谓词函数)
pub type ColumnFilter<'a> = (String, Box<dyn Fn(&ColumnValue) -> bool + 'a>);

// ========================================================================
// 表模式定义
// ========================================================================

/// 列存表定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnarSchema {
    pub table_name: String,
    pub columns: Vec<ColumnDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub col_type: ColumnType,
    pub nullable: bool,
    /// VECTOR 列的权威维度（plan59：dim 由列 schema 表达——`column_value.rs` Vector
    /// 变体注释的落点）。非 VECTOR 列恒 `None`；VECTOR 列建表时必填（>0），
    /// 插入校验按此定维。serde 默认缺省 = None，旧序列化 schema 反序列化兼容。
    #[serde(default)]
    pub dim: Option<u32>,
}

/// 块统计信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockStats {
    pub row_count: usize,
    pub encoding: Encoding,
    pub zone_map: Option<ZoneMap>,
}
// ========================================================================
// 列存表
// ========================================================================

/// 列存表
pub struct ColumnarTable {
    pub schema: ColumnarSchema,
    /// 列名 → 列块列表
    columns: HashMap<String, Vec<ColumnBlock>>,
    /// 当前行数
    row_count: usize,
    /// 写缓冲（列格式：每列一个 Vec，flush 时零转置直接取走）
    write_buffer_cols: Vec<Vec<ColumnValue>>,
    /// buffer 中当前行数
    buffer_row_count: usize,
    /// 上次 flush 时间点
    last_flush: Instant,
    /// flush 间隔（可配置，默认100ms）
    flush_interval: Duration,
}

// ========================================================================
// 第十四批洼地清偿：insert_batch_compact 并行批写（空批早退 / 越界值忽略 /
// 多 chunk 转置合并 / get_column 视图）。
// ========================================================================

mod table_query;
mod table_write;

#[cfg(test)]
mod r25_insert_batch_compact_tests;
#[cfg(test)]
mod columnar_table_tests;
