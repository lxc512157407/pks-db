//! 行形态归一辅助（自 scan_impl.rs 1:1 下沉）：Decimal/F64 列 buffer 归一。

use super::*;
pub(super) use super::PaxTable;
impl super::PaxTable {
    /// plan28：Decimal 列的 buffer 行形态归一。
    ///
    /// 背景：block 旋转后行路径经 `typed_get_compact` 产出 `Decimal128` 变体，
    /// 而 buffer（未旋转）行是 JSON/CompactValue 的字符串或数字形态——同一列
    /// 两种形态会让 `$gt`/聚合/排序在攒批旋转前后语义漂移。此方法按 schema
    /// 把 Decimal 列统一为 `CompactValue::Decimal128`（脏值保持原样：写入侧
    /// 已置 null，此处不重复判脏）。
    pub(crate) fn decimal_col_scales(&self) -> Vec<(usize, u8)> {
        self.field_types
            .iter()
            .enumerate()
            .filter_map(|(i, ft)| match ft {
                FieldType::Decimal { scale, .. } => Some((i, *scale)),
                _ => None,
            })
            .collect()
    }

    /// F64 列下标（字符串→数值归一目标列，2026-09-13 DuckDB infinity_test）。
    pub(crate) fn f64_col_indexes(&self) -> Vec<usize> {
        self.field_types
            .iter()
            .enumerate()
            .filter(|(_, ft)| **ft == FieldType::F64)
            .map(|(i, _)| i)
            .collect()
    }

    /// 就地归一 F64 列的字符串值（含 ±inf，2026-09-13）：`INSERT INTO floats
    /// VALUES ('INF')` 的字符串无法在 JSON buffer 中数值化（serde_json 不承载
    /// 非有限浮点），读回时按列类型把合法 f64 文本直转 CompactValue::F64——
    /// "INF"/"inf"/"-INF"/"1.5" 均合法（Rust parse 原生支持 inf 形态）。
    /// 非 f64 文本保留原字符串（宽松口径，与 as_f64 §7.1 一致）。
    pub(crate) fn normalize_f64_string_row(f64_cols: &[usize], row: &mut Row) {
        for &idx in f64_cols {
            let Some(cv) = row.values.get_mut(idx) else {
                continue;
            };
            match cv {
                CompactValue::SmallStr(_) | CompactValue::String(_) => {
                    if let Some(f) = cv.as_str().and_then(|s| s.parse::<f64>().ok()) {
                        *cv = CompactValue::F64(f);
                    }
                }
                _ => {}
            }
        }
    }

    /// 就地归一一行（dec_cols 来自 `decimal_col_scales`）
    pub(crate) fn normalize_decimal_row(dec_cols: &[(usize, u8)], row: &mut Row) {
        for &(idx, scale) in dec_cols {
            let Some(cv) = row.values.get_mut(idx) else {
                continue;
            };
            match cv {
                CompactValue::Null | CompactValue::Decimal128(..) => {}
                CompactValue::I64(v) => {
                    // INSERT 数字字面量被 serde_json 物化为 i64（如 250 = 250.00@2）
                    *cv = CompactValue::Decimal128(*v as i128, scale);
                }
                CompactValue::U64(v) => {
                    *cv = CompactValue::Decimal128(*v as i128, scale);
                }
                CompactValue::F64(v) => {
                    // 近似：f64 → scale 位定点（INSERT JSON number 小数形态）
                    *cv = CompactValue::Decimal128((*v * 10_f64.powi(scale as i32)) as i128, scale);
                }
                other => {
                    if let Some(v) = other
                        .as_str()
                        .and_then(|s| {
                            pks_common::decimal::parse_decimal_to_i128(s, scale)
                        })
                    {
                        *other = CompactValue::Decimal128(v, scale);
                    }
                }
            }
        }
    }
}
