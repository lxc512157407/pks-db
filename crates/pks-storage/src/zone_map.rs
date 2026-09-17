//! Zone Map — 列级统计信息
//!
//! 基于列块的 min/max 统计信息（L3 + Parquet 共有优化），
//! 用于加速过滤查询时的数据块剪枝。
//!
//! 本模块作为 storage 层统一 ZoneMap 实现，
//! 供 columnar_store、pax_backend、filter_optimizer 等模块共享。

use crate::columnar_store::ColumnValue;
use serde::{Deserialize, Serialize};
use std::fmt;

/// 数值家族严格提取（zone map 区间判定专用）。
///
/// `ColumnValue::as_f64` 会把 Bool 经 `as_i64` 强转成 0/1——跨家族区间
/// 判定产生荒谬序（如 max=Bool(true)→1.0 拒绝 F64(15)→假阴性误剪）。
/// Bool 家族在此按非数值处理（保守降级不剪枝）；Str 的 parse 兼容
/// （"3.14" 数值串列）与时间戳数值化等既定语义保持不变。
fn as_numeric(v: &ColumnValue) -> Option<f64> {
    match v {
        ColumnValue::Bool(_) => None,
        other => other.as_f64(),
    }
}

/// Zone Map：列块的 min/max 统计信息
#[derive(Clone, Serialize, Deserialize)]
pub struct ZoneMap {
    pub min: ColumnValue,
    pub max: ColumnValue,
    pub null_count: usize,
    pub distinct_count: usize,
}

impl fmt::Debug for ZoneMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZoneMap")
            .field("min", &debug_column_value(&self.min))
            .field("max", &debug_column_value(&self.max))
            .field("null_count", &self.null_count)
            .field("distinct_count", &self.distinct_count)
            .finish()
    }
}

fn debug_column_value(value: &ColumnValue) -> String {
    match value {
        ColumnValue::Str(s) if s.chars().count() > 64 => {
            let prefix: String = s.chars().take(64).collect();
            format!("{}...(chars={})", prefix, s.chars().count())
        }
        _ => format!("{value:?}"),
    }
}

impl ZoneMap {
    /// 检查是否可能包含指定值
    /// BUG-13: NaN 比较全部返回 false，导致假阴性。修复：检测到 NaN 保守返回 true。
    /// BUG-FIX: 浮点边界比较使用 epsilon 容差，避免 0.1+0.2 ≠ 0.3 导致假阴性。
    /// BUG-FIX: 字符串列补字典序 min/max 判定——此前 Str 落到保守 `true`
    /// （字符串 zone map 从不剪枝，owner 等值/`$in` 过滤全靠逐行兜底）。
    /// compute_zone_map 本就维护 Str 的字典序 min/max（非 mixed_family 块），
    /// 这里按 `min <= v <= max` 判定；Bool（数值语义模糊）与其它家族保持保守。
    pub fn may_contain(&self, value: &ColumnValue) -> bool {
        if self.null_count > 0 && value.is_null() {
            return true;
        }
        // 字符串家族：字典序区间判定（compute_zone_map 的 Str min/max）。
        // 注意绑定顺序与元组一致：(zone_min, zone_max, 查询值)——此前把
        // self.min 绑到 `v`、value 绑到 `max`，导致区间内字符串全部误判
        // 不含（假阴性=误剪数据）。
        if let (ColumnValue::Str(min), ColumnValue::Str(max), ColumnValue::Str(v)) =
            (&self.min, &self.max, value)
        {
            return v.as_str() >= min.as_str() && v.as_str() <= max.as_str();
        }
        // BUG-13: 检测 NaN，保守返回 true
        if let (Some(v), Some(min), Some(max)) =
            (as_numeric(value), as_numeric(&self.min), as_numeric(&self.max))
        {
            // 如果任何值是 NaN，保守返回 true（假阴性是严重错误）
            if v.is_nan() || min.is_nan() || max.is_nan() {
                return true;
            }
            // 使用 epsilon 容差避免浮点精度问题（如 0.1+0.2 ≠ 0.3）
            let eps = f64::EPSILON * 100.0;
            return v >= min - eps && v <= max + eps;
        }
        true // 保守估计
    }

    /// 检查是否与范围有交集
    /// BUG-13: NaN 边界导致假阴性。修复：检测到 NaN 保守返回 true。
    /// BUG-FIX: 浮点边界比较使用 epsilon 容差。
    pub fn overlaps_range(&self, low: &ColumnValue, high: &ColumnValue) -> bool {
        // BUG-13: 检测 NaN，保守返回 true
        if let (Some(lo), Some(hi), Some(min), Some(max)) = (
            as_numeric(low),
            as_numeric(high),
            as_numeric(&self.min),
            as_numeric(&self.max),
        ) {
            // 如果任何值是 NaN，保守返回 true（假阴性是严重错误）
            if lo.is_nan() || hi.is_nan() || min.is_nan() || max.is_nan() {
                return true;
            }
            // 使用 epsilon 容差避免浮点精度问题
            let eps = f64::EPSILON * 100.0;
            return min - eps <= hi + eps && max + eps >= lo - eps;
        }
        true
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod zone_map_tests {
    use super::*;
    use crate::columnar_store::ColumnValue;

    fn i(v: i64) -> ColumnValue { ColumnValue::I64(v) }
    fn f(v: f64) -> ColumnValue { ColumnValue::F64(v) }
    fn s(v: &str) -> ColumnValue { ColumnValue::Str(v.into()) }
    fn b(v: bool) -> ColumnValue { ColumnValue::Bool(v) }

    fn int_map(lo: i64, hi: i64) -> ZoneMap {
        ZoneMap { min: i(lo), max: i(hi), null_count: 0, distinct_count: 10 }
    }

    /// may_contain：闭区间边界含端点
    #[test]
    fn may_contain_int_closed_interval() {
        let zm = int_map(10, 100);
        assert!(zm.may_contain(&i(50)));
        assert!(zm.may_contain(&i(10)), "下端点含");
        assert!(zm.may_contain(&i(100)), "上端点含");
        assert!(!zm.may_contain(&i(9)), "下界外剪枝");
        assert!(!zm.may_contain(&i(101)), "上界外剪枝");
    }

    /// may_contain：null_count>0 且查询 null → true
    #[test]
    fn may_contain_null_when_zone_has_nulls() {
        let zm = ZoneMap { min: i(10), max: i(100), null_count: 3, distinct_count: 10 };
        assert!(zm.may_contain(&ColumnValue::Null));
    }

    /// may_contain：NaN 保守 true（BUG-13）
    #[test]
    fn may_contain_nan_conservative() {
        let zm = ZoneMap { min: f(0.0), max: f(1.0), null_count: 0, distinct_count: 5 };
        assert!(zm.may_contain(&f(f64::NAN)));
    }

    /// may_contain：浮点 epsilon 容差（0.1+0.2 vs 0.3）
    #[test]
    fn may_contain_float_epsilon() {
        let zm = ZoneMap { min: f(0.1 + 0.2), max: f(1.0), null_count: 0, distinct_count: 5 };
        assert!(zm.may_contain(&f(0.3)), "epsilon 容差防假阴性误剪");
    }

    /// may_contain：字符串字典序区间
    #[test]
    fn may_contain_string_lexicographic() {
        let zm = ZoneMap { min: s("apple"), max: s("orange"), null_count: 0, distinct_count: 5 };
        assert!(zm.may_contain(&s("banana")));
        assert!(zm.may_contain(&s("apple")));
        assert!(zm.may_contain(&s("azure")), "apple < azure < orange 字典序区间内");
        assert!(!zm.may_contain(&s("pear")), "pear > orange 区间外");
        assert!(!zm.may_contain(&s("ant")), "ant < apple 区间外");
    }

    /// may_contain：Bool 保守 true（跨家族不剪枝）
    #[test]
    fn may_contain_bool_conservative() {
        let zm = ZoneMap { min: b(false), max: b(true), null_count: 0, distinct_count: 2 };
        assert!(zm.may_contain(&b(true)));
    }

    /// overlaps_range：交集判定矩阵
    #[test]
    fn overlaps_range_matrix() {
        let zm = int_map(10, 50);
        assert!(zm.overlaps_range(&i(30), &i(70)), "右延相交");
        assert!(zm.overlaps_range(&i(5), &i(20)), "左延相交");
        assert!(zm.overlaps_range(&i(10), &i(50)), "完全包含");
        assert!(!zm.overlaps_range(&i(60), &i(100)), "右侧不相交");
        assert!(!zm.overlaps_range(&i(1), &i(5)), "左侧不相交");
    }

    /// overlaps_range：NaN 边界保守 true
    #[test]
    fn overlaps_range_nan_conservative() {
        let zm = ZoneMap { min: f(0.0), max: f(10.0), null_count: 0, distinct_count: 5 };
        assert!(zm.overlaps_range(&f(f64::NAN), &f(5.0)));
    }
}
