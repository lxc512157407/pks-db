//! PaxTable 列级聚合下推
//!
//! 在 PaxTable 层实现列级聚合，利用 zone_map 做块级裁剪（Min/Max 零扫描），
//! 利用 typed buffer 连续内存做 SIMD 友好的快速求和（Sum/Avg）。
//!
//! 所有聚合排除 deleted 行，包含 buffer 和 buffer_compact 中的未旋转行。

use crate::storage::columnar_store::block::ColumnBlock;
use crate::storage::columnar_store::types::ColumnValue;
use crate::storage::pks_backend::CompactValue;

/// 聚合结果——统一返回类型
#[derive(Debug, Clone)]
pub enum AggResult {
    /// 计数（COUNT / COUNT_NON_NULL）
    Count(usize),
    /// 求和（SUM），返回 f64 统一表示
    Sum(f64),
    /// 平均值（AVG），None 表示无有效值
    Avg(Option<f64>),
    /// 最小值，None 表示无有效值
    Min(Option<ColumnValue>),
    /// 最大值，None 表示无有效值
    Max(Option<ColumnValue>),
}

impl AggResult {
    /// 以 f64 提取数值结果（Sum 直接返回，Count 转为 f64，Avg/Min/Max 返回 None）
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            AggResult::Sum(v) => Some(*v),
            AggResult::Count(n) => Some(*n as f64),
            AggResult::Avg(v) => *v,
            AggResult::Min(v) => v.as_ref().and_then(|cv| cv.as_f64()),
            AggResult::Max(v) => v.as_ref().and_then(|cv| cv.as_f64()),
        }
    }
}

impl super::PaxTable {
    // ════════════════════════════════════════════════════════════════
    // COUNT(*) — O(1)，直接读 total_rows 减去 deleted 计数
    // ════════════════════════════════════════════════════════════════

    /// 总行数（排除已删除行，包含 buffer 中未旋转行）
    pub fn aggregate_count(&self) -> usize {
        let block_count: usize = self
            .blocks
            .iter()
            .map(|b| b.row_count - b.deleted.iter().filter(|&&d| d).count())
            .sum();
        block_count + self.buffer.len() + self.buffer_compact.len()
    }

    // ════════════════════════════════════════════════════════════════
    // SUM — 遍历 typed buffer 直接求和，零 CompactValue 物化
    // ════════════════════════════════════════════════════════════════

    /// 列求和（数值列：I64/F64），跳过 deleted 行和 null 值
    pub fn aggregate_sum(&self, field_name: &str) -> Option<f64> {
        let col_idx = self.field_index.get(field_name)?;
        let mut total = 0.0f64;

        for block in &self.blocks {
            if *col_idx >= block.columns.len() {
                continue;
            }
            let col = &block.columns[*col_idx];
            if block_has_deleted(block) {
                total += sum_block_skip_deleted(col, block);
            } else {
                total += col.sum_numeric();
            }
        }

        // buffer（Vec<Value>）中的行
        for (_, vals) in &self.buffer {
            if let Some(v) = vals.get(*col_idx) {
                total += value_to_f64(v);
            }
        }

        // buffer_compact（CompactValue）中的行
        for (_, cvs) in &self.buffer_compact {
            if let Some(cv) = cvs.get(*col_idx) {
                total += compact_to_f64(cv);
            }
        }

        Some(total)
    }

    // ════════════════════════════════════════════════════════════════
    // MIN — 块级 zone_map 裁剪 + 行级回退
    // ════════════════════════════════════════════════════════════════

    /// 列最小值
    ///
    /// 快路径：I64/F64 列优先用 zone_map.min 做块级归约（零扫描），
    /// 有 deleted 行时回退到逐行扫描。
    pub fn aggregate_min(&self, field_name: &str) -> Option<ColumnValue> {
        let col_idx = self.field_index.get(field_name)?;
        let mut best: Option<ColumnValue> = None;

        for block in &self.blocks {
            if *col_idx >= block.columns.len() {
                continue;
            }
            let col = &block.columns[*col_idx];

            if block_has_deleted(block) {
                // 有 deleted 行：必须逐行扫描
                let block_min = scan_block_min(col, block);
                best = pick_smaller(best, block_min);
            } else {
                // 快路径：zone_map 直接取 min
                if let Some(ref zm) = col.zone_map {
                    best = pick_smaller(best, Some(zm.min.clone()));
                } else {
                    // 无 zone_map，回退逐行
                    let block_min = col.min_value();
                    best = pick_smaller(best, block_min);
                }
            }
        }

        // buffer 行
        for (_, vals) in &self.buffer {
            if let Some(v) = vals.get(*col_idx) {
                if !v.is_null() {
                    if let Some(f) = v.as_f64() {
                        best = pick_smaller(best, Some(ColumnValue::F64(f)));
                    }
                }
            }
        }

        // buffer_compact 行
        for (_, cvs) in &self.buffer_compact {
            if let Some(cv) = cvs.get(*col_idx) {
                if !cv.is_null() {
                    if let Some(f) = cv.as_f64() {
                        best = pick_smaller(best, Some(ColumnValue::F64(f)));
                    }
                }
            }
        }

        best
    }

    // ════════════════════════════════════════════════════════════════
    // MAX — 块级 zone_map 裁剪 + 行级回退
    // ════════════════════════════════════════════════════════════════

    /// 列最大值
    pub fn aggregate_max(&self, field_name: &str) -> Option<ColumnValue> {
        let col_idx = self.field_index.get(field_name)?;
        let mut best: Option<ColumnValue> = None;

        for block in &self.blocks {
            if *col_idx >= block.columns.len() {
                continue;
            }
            let col = &block.columns[*col_idx];

            if block_has_deleted(block) {
                let block_max = scan_block_max(col, block);
                best = pick_larger(best, block_max);
            } else {
                if let Some(ref zm) = col.zone_map {
                    best = pick_larger(best, Some(zm.max.clone()));
                } else {
                    let block_max = col.max_value();
                    best = pick_larger(best, block_max);
                }
            }
        }

        // buffer 行
        for (_, vals) in &self.buffer {
            if let Some(v) = vals.get(*col_idx) {
                if !v.is_null() {
                    if let Some(f) = v.as_f64() {
                        best = pick_larger(best, Some(ColumnValue::F64(f)));
                    }
                }
            }
        }

        for (_, cvs) in &self.buffer_compact {
            if let Some(cv) = cvs.get(*col_idx) {
                if !cv.is_null() {
                    if let Some(f) = cv.as_f64() {
                        best = pick_larger(best, Some(ColumnValue::F64(f)));
                    }
                }
            }
        }

        best
    }

    // ════════════════════════════════════════════════════════════════
    // AVG — SUM / (COUNT - NULL_COUNT)
    // ════════════════════════════════════════════════════════════════

    /// 列平均值
    pub fn aggregate_avg(&self, field_name: &str) -> Option<f64> {
        let col_idx = self.field_index.get(field_name)?;
        let mut total = 0.0f64;
        let mut count = 0usize;

        for block in &self.blocks {
            if *col_idx >= block.columns.len() {
                continue;
            }
            let col = &block.columns[*col_idx];
            if block_has_deleted(block) {
                let (s, c) = sum_count_block_skip_deleted(col, block);
                total += s;
                count += c;
            } else {
                total += col.sum_numeric();
                count += col.count_non_null();
            }
        }

        // buffer
        for (_, vals) in &self.buffer {
            if let Some(v) = vals.get(*col_idx) {
                if !v.is_null() {
                    total += value_to_f64(v);
                    count += 1;
                }
            }
        }

        for (_, cvs) in &self.buffer_compact {
            if let Some(cv) = cvs.get(*col_idx) {
                if !cv.is_null() {
                    total += compact_to_f64(cv);
                    count += 1;
                }
            }
        }

        if count == 0 {
            None
        } else {
            Some(total / count as f64)
        }
    }
}

// ════════════════════════════════════════════════════════════════════════
// 内部辅助函数
// ════════════════════════════════════════════════════════════════════════

#[inline]
fn block_has_deleted(block: &super::PaxBlock) -> bool {
    block.deleted.iter().any(|&d| d)
}

/// 逐行求和，跳过 deleted 行和 null 值
fn sum_block_skip_deleted(col: &ColumnBlock, block: &super::PaxBlock) -> f64 {
    let mut total = 0.0f64;
    for (i, row_deleted) in block.deleted.iter().enumerate() {
        if *row_deleted {
            continue;
        }
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        total += super::pax_blocks::column_get_compact(col, i).as_f64().unwrap_or(0.0);
    }
    total
}

/// 逐行求和 + 计数，跳过 deleted 和 null
fn sum_count_block_skip_deleted(col: &ColumnBlock, block: &super::PaxBlock) -> (f64, usize) {
    let mut total = 0.0f64;
    let mut count = 0usize;
    for (i, row_deleted) in block.deleted.iter().enumerate() {
        if *row_deleted {
            continue;
        }
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        total += super::pax_blocks::column_get_compact(col, i).as_f64().unwrap_or(0.0);
        count += 1;
    }
    (total, count)
}

/// 逐行扫描最小值（跳过 deleted 和 null）
fn scan_block_min(col: &ColumnBlock, block: &super::PaxBlock) -> Option<ColumnValue> {
    let mut best: Option<f64> = None;
    for (i, row_deleted) in block.deleted.iter().enumerate() {
        if *row_deleted {
            continue;
        }
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        let cv = super::pax_blocks::column_get_compact(col, i);
        if let Some(val) = cv.as_f64() {
            best = Some(match best {
                None => val,
                Some(b) => if val < b { val } else { b },
            });
        }
    }
    best.map(|v| ColumnValue::F64(v))
}

/// 逐行扫描最大值（跳过 deleted 和 null）
fn scan_block_max(col: &ColumnBlock, block: &super::PaxBlock) -> Option<ColumnValue> {
    let mut best: Option<f64> = None;
    for (i, row_deleted) in block.deleted.iter().enumerate() {
        if *row_deleted {
            continue;
        }
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        let cv = super::pax_blocks::column_get_compact(col, i);
        if let Some(val) = cv.as_f64() {
            best = Some(match best {
                None => val,
                Some(b) => if val > b { val } else { b },
            });
        }
    }
    best.map(|v| ColumnValue::F64(v))
}

fn pick_smaller(a: Option<ColumnValue>, b: Option<ColumnValue>) -> Option<ColumnValue> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (Some(x), Some(y)) => {
            let fa = x.as_f64().unwrap_or(f64::NAN);
            let fb = y.as_f64().unwrap_or(f64::NAN);
            if fa < fb || fa.is_nan() { Some(x) } else { Some(y) }
        }
    }
}

fn pick_larger(a: Option<ColumnValue>, b: Option<ColumnValue>) -> Option<ColumnValue> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (Some(x), Some(y)) => {
            let fa = x.as_f64().unwrap_or(f64::NAN);
            let fb = y.as_f64().unwrap_or(f64::NAN);
            if fa > fb || fb.is_nan() { Some(x) } else { Some(y) }
        }
    }
}

#[inline]
fn value_to_f64(v: &serde_json::Value) -> f64 {
    match v {
        serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

#[inline]
fn compact_to_f64(cv: &CompactValue) -> f64 {
    cv.as_f64().unwrap_or(0.0)
}