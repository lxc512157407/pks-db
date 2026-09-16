//! PaxTable 列级聚合下推
//!
//! 在 PaxTable 层实现列级聚合，利用 zone_map 做块级裁剪（Min/Max 零扫描），
//! 利用 typed buffer 连续内存做 SIMD 友好的快速求和（Sum/Avg）。
//!
//! 所有聚合排除 deleted 行，包含 buffer 和 buffer_compact 中的未旋转行。

use crate::columnar_store::block::ColumnBlock;
use crate::columnar_store::types::ColumnValue;
use pks_common::value::CompactValue;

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
                best = pick_smaller(best, scan_block_min(col, block));
            } else if let Some(ref zm) = col.zone_map {
                // 快路径：zone_map 直接取 min
                best = pick_smaller(best, Some(zm.min.clone()));
            } else {
                // 无 zone_map，回退逐行
                best = pick_smaller(best, col.min_value());
            }
        }

        // buffer 行
        best = fold_value_buffer(best, *col_idx, &self.buffer, pick_smaller);
        // buffer_compact 行
        best = fold_compact_buffer(best, *col_idx, &self.buffer_compact, pick_smaller);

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
                best = pick_larger(best, scan_block_max(col, block));
            } else if let Some(ref zm) = col.zone_map {
                best = pick_larger(best, Some(zm.max.clone()));
            } else {
                best = pick_larger(best, col.max_value());
            }
        }

        // buffer 行
        best = fold_value_buffer(best, *col_idx, &self.buffer, pick_larger);
        // buffer_compact 行
        best = fold_compact_buffer(best, *col_idx, &self.buffer_compact, pick_larger);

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
        let (s, c) = sum_count_value_buffer(*col_idx, &self.buffer);
        total += s;
        count += c;

        // buffer_compact
        let (s, c) = sum_count_compact_buffer(*col_idx, &self.buffer_compact);
        total += s;
        count += c;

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
        total += super::pax_blocks::column_get_compact(col, i)
            .as_f64()
            .unwrap_or(0.0);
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
        total += super::pax_blocks::column_get_compact(col, i)
            .as_f64()
            .unwrap_or(0.0);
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
                Some(b) => {
                    if val < b {
                        val
                    } else {
                        b
                    }
                }
            });
        }
    }
    best.map(ColumnValue::F64)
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
                Some(b) => {
                    if val > b {
                        val
                    } else {
                        b
                    }
                }
            });
        }
    }
    best.map(ColumnValue::F64)
}

fn pick_smaller(a: Option<ColumnValue>, b: Option<ColumnValue>) -> Option<ColumnValue> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (Some(x), Some(y)) => {
            let fa = x.as_f64().unwrap_or(f64::NAN);
            let fb = y.as_f64().unwrap_or(f64::NAN);
            if fa < fb || fa.is_nan() {
                Some(x)
            } else {
                Some(y)
            }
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
            if fa > fb || fb.is_nan() {
                Some(x)
            } else {
                Some(y)
            }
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

// ════════════════════════════════════════════════════════════════════════
// buffer / buffer_compact 归约辅助（MIN/MAX/AVG 共用）
// ════════════════════════════════════════════════════════════════════════

/// 归约 buffer（Vec<Value>）中的非 null 数值到 best（MIN/MAX 共用，pick 决定方向）。
///
/// 跳过越界行和 null 值，取 as_f64 有效值，与原内联循环语义一致。
fn fold_value_buffer(
    mut best: Option<ColumnValue>,
    col_idx: usize,
    buffer: &[(i64, Vec<serde_json::Value>)],
    pick: fn(Option<ColumnValue>, Option<ColumnValue>) -> Option<ColumnValue>,
) -> Option<ColumnValue> {
    for (_, vals) in buffer {
        let Some(v) = vals.get(col_idx) else {
            continue;
        };
        if v.is_null() {
            continue;
        }
        if let Some(f) = v.as_f64() {
            best = pick(best, Some(ColumnValue::F64(f)));
        }
    }
    best
}

/// 归约 buffer_compact（CompactValue）中的非 null 数值到 best（MIN/MAX 共用）。
fn fold_compact_buffer(
    mut best: Option<ColumnValue>,
    col_idx: usize,
    buffer: &[(i64, Vec<CompactValue>)],
    pick: fn(Option<ColumnValue>, Option<ColumnValue>) -> Option<ColumnValue>,
) -> Option<ColumnValue> {
    for (_, cvs) in buffer {
        let Some(cv) = cvs.get(col_idx) else {
            continue;
        };
        if cv.is_null() {
            continue;
        }
        if let Some(f) = cv.as_f64() {
            best = pick(best, Some(ColumnValue::F64(f)));
        }
    }
    best
}

/// 累加 buffer（Vec<Value>）中非 null 数值的 (sum, count)（AVG 用）。
fn sum_count_value_buffer(
    col_idx: usize,
    buffer: &[(i64, Vec<serde_json::Value>)],
) -> (f64, usize) {
    let mut total = 0.0f64;
    let mut count = 0usize;
    for (_, vals) in buffer {
        let Some(v) = vals.get(col_idx) else {
            continue;
        };
        if v.is_null() {
            continue;
        }
        total += value_to_f64(v);
        count += 1;
    }
    (total, count)
}

/// 累加 buffer_compact（CompactValue）中非 null 数值的 (sum, count)（AVG 用）。
fn sum_count_compact_buffer(col_idx: usize, buffer: &[(i64, Vec<CompactValue>)]) -> (f64, usize) {
    let mut total = 0.0f64;
    let mut count = 0usize;
    for (_, cvs) in buffer {
        let Some(cv) = cvs.get(col_idx) else {
            continue;
        };
        if cv.is_null() {
            continue;
        }
        total += compact_to_f64(cv);
        count += 1;
    }
    (total, count)
}

#[cfg(test)]
mod pax_aggregate_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn table_3rows() -> crate::pax_backend::PaxTable {
        let entity = EntityDef {
            table_name: "agg_t".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::F64, ..Default::default() },
            ],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        t.insert_compact_batch(vec![
            (1, vec![CompactValue::I64(1), CompactValue::F64(10.0)]),
            (2, vec![CompactValue::I64(2), CompactValue::F64(20.0)]),
            (3, vec![CompactValue::I64(3), CompactValue::F64(30.0)]),
        ]);
        t
    }

    #[test]
    fn agg_result_as_f64_variants() {
        assert_eq!(AggResult::Sum(2.5).as_f64(), Some(2.5));
        assert_eq!(AggResult::Count(7).as_f64(), Some(7.0));
        assert_eq!(AggResult::Avg(None).as_f64(), None);
        assert_eq!(AggResult::Avg(Some(1.5)).as_f64(), Some(1.5));
        assert_eq!(
            AggResult::Min(Some(ColumnValue::I64(3))).as_f64(),
            Some(3.0)
        );
    }

    #[test]
    fn count_includes_buffer_rows() {
        let t = table_3rows();
        assert_eq!(t.aggregate_count(), 3, "buffer 未旋转行计入 count");
    }

    #[test]
    fn sum_over_f64_column() {
        let t = table_3rows();
        assert_eq!(t.aggregate_sum("v"), Some(60.0));
        // 未知列 → None
        assert_eq!(t.aggregate_sum("ghost"), None);
    }

    #[test]
    fn min_max_over_columns() {
        let t = table_3rows();
        let min_v = t.aggregate_min("v").expect("min");
        let max_v = t.aggregate_max("v").expect("max");
        assert_eq!(min_v.as_f64(), Some(10.0));
        assert_eq!(max_v.as_f64(), Some(30.0));
    }

    #[test]
    fn avg_divides_by_count() {
        let t = table_3rows();
        assert_eq!(t.aggregate_avg("v"), Some(20.0));
    }
}
