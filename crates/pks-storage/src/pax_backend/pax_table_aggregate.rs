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

// ========================================================================
// 第十四批洼地清偿：聚合内部辅助直调（跳 deleted/null 语义 + 极值 + 择小）。
// ========================================================================
#[cfg(test)]
mod r25_aggregate_internals_tests {
    use super::*;
    use crate::columnar_store::ColumnValue;
    use crate::pax_backend::PaxBlock;

    fn col(vals: Vec<ColumnValue>) -> ColumnBlock {
        ColumnBlock::from_values(vals)
    }

    /// 块骨架：n 行，deleted 标记给定行。
    fn blk(n: usize, deleted_rows: &[usize]) -> PaxBlock {
        let mut deleted = vec![false; n];
        for &i in deleted_rows {
            deleted[i] = true;
        }
        PaxBlock {
            keys: (1..=n as i64).collect(),
            columns: Vec::new(),
            deleted,
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        }
    }

    #[test]
    fn r25_has_deleted_arms() {
        assert!(!block_has_deleted(&blk(3, &[])));
        assert!(block_has_deleted(&blk(3, &[1])));
    }

    /// sum/sum_count 跳 deleted 与 null 的四象限（216-249）。
    #[test]
    fn r25_sum_skip_deleted_and_null() {
        // 值 [1, 2, 3, 4]，deleted 行 0，null 行 2 → 参与聚合 [2, 4]
        let c = col(vec![
            ColumnValue::I64(1),
            ColumnValue::I64(2),
            ColumnValue::Null,
            ColumnValue::I64(4),
        ]);
        let b = blk(4, &[0]);
        let (total, count) = sum_count_block_skip_deleted(&c, &b);
        assert_eq!(count, 2, "deleted+null 都不计数");
        assert!((total - 6.0).abs() < 1e-9, "sum=2+4，实际 {total}");
        assert!((sum_block_skip_deleted(&c, &b) - 6.0).abs() < 1e-9);
        // 全 deleted → 0/0
        let b_all = blk(4, &[0, 1, 2, 3]);
        let (total, count) = sum_count_block_skip_deleted(&c, &b_all);
        assert_eq!((total, count), (0.0, 0));
    }

    /// scan_block_max：deleted/null 跳过 + 全空 None（279-294）。
    #[test]
    fn r25_scan_block_max_arms() {
        let c = col(vec![
            ColumnValue::I64(1),
            ColumnValue::I64(9),
            ColumnValue::Null,
            ColumnValue::I64(4),
        ]);
        let b = blk(4, &[1]); // 最大值行被删 → 4 胜出
        assert_eq!(scan_block_max(&c, &b), Some(ColumnValue::F64(4.0)));
        let b_all = blk(4, &[0, 1, 2, 3]);
        assert_eq!(scan_block_max(&c, &b_all), None, "全删无极值");
        let c_null = col(vec![ColumnValue::Null, ColumnValue::Null]);
        assert_eq!(scan_block_max(&c_null, &blk(2, &[])), None, "全 null 无极值");
    }

    /// pick_smaller 四象限（296-308）。
    #[test]
    fn r25_pick_smaller_matrix() {
        let v1 = Some(ColumnValue::I64(1));
        let v2 = Some(ColumnValue::I64(2));
        assert_eq!(pick_smaller(None, None), None);
        assert_eq!(pick_smaller(v1.clone(), None), v1.clone());
        assert_eq!(pick_smaller(None, v2.clone()), v2.clone());
        assert_eq!(pick_smaller(v1.clone(), v2.clone()), v1.clone(), "择小");
        assert_eq!(pick_smaller(v2, v1.clone()), v1, "择小");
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

// ═══ 深面批（plan41 洼地收敛轮 B）：五聚合 × buffer/buffer_compact/blocks 三域
// + deleted 行语义 + AggResult::as_f64 矩阵 ═══
#[cfg(test)]
mod pax_aggregate_deep_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn table(fields: Vec<(&str, FieldType)>) -> crate::pax_backend::PaxTable {
        let entity = EntityDef {
            table_name: "agg".into(),
            fields: fields
                .into_iter()
                .enumerate()
                .map(|(i, (name, field_type))| FieldDef {
                    name: name.into(),
                    field_type,
                    primary_key: i == 0,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::pax_backend::PaxTable::new(&entity)
    }

    fn i64_table() -> crate::pax_backend::PaxTable {
        table(vec![("id", FieldType::I64), ("v", FieldType::I64)])
    }

    #[test]
    fn count_across_blocks_and_both_buffers() {
        let mut t = i64_table();
        // blocks 域：flush 3 行
        t.insert_compact_batch((1..=3).map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)])).collect());
        t.flush_buffer_compact();
        // buffer_compact 域：2 行
        t.insert_compact_batch((4..=5).map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)])).collect());
        // buffer 域（Vec<Value> JSON 路径）：2 行
        let mut r6 = std::collections::HashMap::new();
        r6.insert("id".to_string(), serde_json::json!(6));
        r6.insert("v".to_string(), serde_json::json!(6));
        let mut r7 = std::collections::HashMap::new();
        r7.insert("id".to_string(), serde_json::json!(7));
        r7.insert("v".to_string(), serde_json::json!(7));
        t.insert_row(6, r6);
        t.insert_row(7, r7);
        assert_eq!(t.aggregate_count(), 7, "三域计数合计");
    }

    #[test]
    fn count_excludes_deleted() {
        let mut t = i64_table();
        t.insert_compact_batch((1..=5).map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)])).collect());
        t.flush_buffer_compact();
        // 删 2 行（buffer 命中直删路径）
        assert!(t.delete_row(1));
        assert!(t.delete_row(2));
        assert_eq!(t.aggregate_count(), 3, "删除行不计");
    }

    #[test]
    fn sum_over_blocks_and_compact_buffer() {
        let mut t = i64_table();
        t.insert_compact_batch(
            (1..=4).map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 10)])).collect(),
        );
        t.flush_buffer_compact();
        t.insert_compact_batch(vec![(5, vec![CompactValue::I64(5), CompactValue::I64(50)])]);
        assert_eq!(t.aggregate_sum("v"), Some(150.0), "10+20+30+40（块）+50（buffer_compact）");
    }

    #[test]
    fn sum_unknown_field_none() {
        let t = i64_table();
        assert_eq!(t.aggregate_sum("ghost"), None);
    }

    #[test]
    fn min_max_with_zone_map_fast_path() {
        let mut t = i64_table();
        t.insert_compact_batch(
            (1..=6).map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 7)])).collect(),
        );
        t.flush_buffer_compact();
        let min = t.aggregate_min("v").unwrap();
        let max = t.aggregate_max("v").unwrap();
        assert_eq!(min.as_i64(), Some(7));
        assert_eq!(max.as_i64(), Some(42));
    }

    #[test]
    fn min_max_excludes_deleted_rows() {
        let mut t = i64_table();
        t.insert_compact_batch(
            (1..=3).map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)])).collect(),
        );
        t.flush_buffer_compact();
        t.delete_row(1); // 删最小值行
        assert_eq!(t.aggregate_min("v").unwrap().as_i64(), Some(2), "删除行不参与 min");
    }

    #[test]
    fn avg_across_domains() {
        let mut t = i64_table();
        t.insert_compact_batch((1..=4).map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)])).collect());
        t.flush_buffer_compact();
        t.insert_compact_batch(vec![(5, vec![CompactValue::I64(5), CompactValue::I64(5)])]);
        // (1+2+3+4+5)/5 = 3
        assert_eq!(t.aggregate_avg("v"), Some(3.0));
    }

    #[test]
    fn avg_empty_none() {
        let t = i64_table();
        assert_eq!(t.aggregate_avg("v"), None, "空表无有效值 None");
    }

    #[test]
    fn f64_column_aggregates() {
        let mut t = table(vec![("id", FieldType::I64), ("f", FieldType::F64)]);
        t.insert_compact_batch(vec![
            (1, vec![CompactValue::I64(1), CompactValue::F64(1.5)]),
            (2, vec![CompactValue::I64(2), CompactValue::F64(2.5)]),
            (3, vec![CompactValue::I64(3), CompactValue::F64(0.5)]),
        ]);
        t.flush_buffer_compact();
        assert_eq!(t.aggregate_sum("f"), Some(4.5));
        assert_eq!(t.aggregate_avg("f"), Some(1.5));
        assert_eq!(t.aggregate_min("f").unwrap().as_f64(), Some(0.5));
        assert_eq!(t.aggregate_max("f").unwrap().as_f64(), Some(2.5));
    }

    #[test]
    fn str_column_sum_zero_but_count_alive() {
        // Str 列 sum_numeric=0（非数值），但 count 正常——语义锁定
        let mut t = table(vec![("id", FieldType::I64), ("s", FieldType::String)]);
        let ss = |s: &str| CompactValue::SmallStr(pks_common::value::SmallStr::new(s).unwrap());
        t.insert_compact_batch(vec![
            (1, vec![CompactValue::I64(1), ss("a")]),
            (2, vec![CompactValue::I64(2), ss("b")]),
        ]);
        t.flush_buffer_compact();
        assert_eq!(t.aggregate_count(), 2);
        assert_eq!(t.aggregate_sum("s"), Some(0.0), "非数值列 sum=0（宽松语义）");
    }

    #[test]
    fn agg_result_as_f64_matrix() {
        assert_eq!(AggResult::Sum(2.5).as_f64(), Some(2.5));
        assert_eq!(AggResult::Count(7).as_f64(), Some(7.0));
        assert_eq!(AggResult::Avg(None).as_f64(), None);
        assert_eq!(AggResult::Avg(Some(1.25)).as_f64(), Some(1.25));
        assert_eq!(AggResult::Min(None).as_f64(), None);
        assert_eq!(AggResult::Min(Some(ColumnValue::I64(9))).as_f64(), Some(9.0));
        assert_eq!(AggResult::Max(Some(ColumnValue::F64(1.5))).as_f64(), Some(1.5));
    }

    #[test]
    fn aggregate_json_buffer_domain() {
        // buffer（Vec<Value>）域的聚合（insert_row JSON 路径）
        let mut t = i64_table();
        for (k, v) in [(1i64, 10i64), (2, 20)] {
            let mut r = std::collections::HashMap::new();
            r.insert("id".to_string(), serde_json::json!(k));
            r.insert("v".to_string(), serde_json::json!(v));
            t.insert_row(k, r);
        }
        assert_eq!(t.aggregate_count(), 2, "buffer 行计数");
        assert_eq!(t.aggregate_sum("v"), Some(30.0), "buffer 行求和");
        assert_eq!(t.aggregate_min("v").unwrap().as_i64(), Some(10));
    }
}
