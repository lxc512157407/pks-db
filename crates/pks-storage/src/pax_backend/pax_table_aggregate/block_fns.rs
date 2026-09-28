use super::*;

#[inline]
pub(crate) fn block_has_deleted(block: &crate::pax_backend::pax_blocks::PaxBlock) -> bool {
    block.deleted.iter().any(|&d| d)
}

/// 逐行求和，跳过 deleted 行和 null 值
pub(crate) fn sum_block_skip_deleted(
    col: &ColumnBlock,
    block: &crate::pax_backend::pax_blocks::PaxBlock,
) -> f64 {
    let mut total = 0.0f64;
    for (i, row_deleted) in block.deleted.iter().enumerate() {
        if *row_deleted {
            continue;
        }
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        total += crate::pax_backend::pax_blocks::column_get_compact(col, i)
            .as_f64()
            .unwrap_or(0.0);
    }
    total
}

/// 逐行求和 + 计数，跳过 deleted 和 null
pub(crate) fn sum_count_block_skip_deleted(
    col: &ColumnBlock,
    block: &crate::pax_backend::pax_blocks::PaxBlock,
) -> (f64, usize) {
    let mut total = 0.0f64;
    let mut count = 0usize;
    for (i, row_deleted) in block.deleted.iter().enumerate() {
        if *row_deleted {
            continue;
        }
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        total += crate::pax_backend::pax_blocks::column_get_compact(col, i)
            .as_f64()
            .unwrap_or(0.0);
        count += 1;
    }
    (total, count)
}

/// 逐行扫描最小值（跳过 deleted 和 null）
pub(crate) fn scan_block_min(
    col: &ColumnBlock,
    block: &crate::pax_backend::pax_blocks::PaxBlock,
) -> Option<ColumnValue> {
    let mut best: Option<f64> = None;
    for (i, row_deleted) in block.deleted.iter().enumerate() {
        if *row_deleted {
            continue;
        }
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        let cv = crate::pax_backend::pax_blocks::column_get_compact(col, i);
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
pub(crate) fn scan_block_max(
    col: &ColumnBlock,
    block: &crate::pax_backend::pax_blocks::PaxBlock,
) -> Option<ColumnValue> {
    let mut best: Option<f64> = None;
    for (i, row_deleted) in block.deleted.iter().enumerate() {
        if *row_deleted {
            continue;
        }
        if col.null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        let cv = crate::pax_backend::pax_blocks::column_get_compact(col, i);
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

pub(crate) fn pick_smaller(a: Option<ColumnValue>, b: Option<ColumnValue>) -> Option<ColumnValue> {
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

pub(crate) fn pick_larger(a: Option<ColumnValue>, b: Option<ColumnValue>) -> Option<ColumnValue> {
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
pub(crate) fn value_to_f64(v: &serde_json::Value) -> f64 {
    match v {
        serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

#[inline]
pub(crate) fn compact_to_f64(cv: &CompactValue) -> f64 {
    cv.as_f64().unwrap_or(0.0)
}

// ════════════════════════════════════════════════════════════════════════
// buffer / buffer_compact 归约辅助（MIN/MAX/AVG 共用）
// ════════════════════════════════════════════════════════════════════════

/// 归约 buffer（Vec<Value>）中的非 null 数值到 best（MIN/MAX 共用，pick 决定方向）。
///
/// 跳过越界行和 null 值，取 as_f64 有效值，与原内联循环语义一致。
pub(crate) fn fold_value_buffer(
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
pub(crate) fn fold_compact_buffer(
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
pub(crate) fn sum_count_value_buffer(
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
pub(crate) fn sum_count_compact_buffer(
    col_idx: usize,
    buffer: &[(i64, Vec<CompactValue>)],
) -> (f64, usize) {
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
