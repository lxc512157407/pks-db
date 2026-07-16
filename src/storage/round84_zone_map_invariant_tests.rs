//! Round 84 ZoneMap 不变量测试（变异攻击）
//!
//! 靶子：may_contain / overlaps_range 的 f64 区间逻辑。
//! 两个函数都用 eps = EPSILON*100 容差处理浮点精度。
//! 攻击点：
//! - 容差方向：v >= min - eps && v <= max + eps（eps 符号翻转变异）
//! - 区间相交：min - eps <= hi + eps && max + eps >= lo - eps（<= vs < 变异）
//! - NaN 保守 true
//! - 非数值类型保守 true
//!
//! 铁律 17：精确断言；铁律 29 阶段 3：变异攻击。

use crate::storage::ZoneMap;
use crate::storage::columnar_store::ColumnValue;

fn zm(min: f64, max: f64) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::Float64(min),
        max: ColumnValue::Float64(max),
        null_count: 0,
        distinct_count: 0,
    }
}

// ==================== may_contain 区间内/边界/区间外 ====================

#[test]
fn may_contain_inside_range() {
    let z = zm(0.0, 100.0);
    assert!(z.may_contain(&ColumnValue::Float64(50.0)));
    assert!(z.may_contain(&ColumnValue::Float64(1.0)));
}

#[test]
fn may_contain_exact_lower_bound() {
    // v == min 精确边界：必须在容差内（杀死 >= 变异为 > 的变异）
    let z = zm(10.0, 20.0);
    assert!(
        z.may_contain(&ColumnValue::Float64(10.0)),
        "v == min 应 may_contain true"
    );
}

#[test]
fn may_contain_exact_upper_bound() {
    // v == max 精确边界
    let z = zm(10.0, 20.0);
    assert!(
        z.may_contain(&ColumnValue::Float64(20.0)),
        "v == max 应 may_contain true"
    );
}

#[test]
fn may_contain_far_below_range() {
    let z = zm(10.0, 20.0);
    assert!(
        !z.may_contain(&ColumnValue::Float64(-1000.0)),
        "远低于 min 应 false"
    );
    assert!(
        !z.may_contain(&ColumnValue::Float64(0.0)),
        "低于 min 且超 eps 应 false"
    );
}

#[test]
fn may_contain_far_above_range() {
    let z = zm(10.0, 20.0);
    assert!(
        !z.may_contain(&ColumnValue::Float64(1000.0)),
        "远高于 max 应 false"
    );
    assert!(
        !z.may_contain(&ColumnValue::Float64(30.0)),
        "高于 max 且超 eps 应 false"
    );
}

#[test]
fn may_contain_negative_range() {
    // 负数区间（杀死符号/方向相关的变异）
    let z = zm(-100.0, -10.0);
    assert!(z.may_contain(&ColumnValue::Float64(-50.0)));
    assert!(z.may_contain(&ColumnValue::Float64(-100.0)));
    assert!(z.may_contain(&ColumnValue::Float64(-10.0)));
    assert!(!z.may_contain(&ColumnValue::Float64(-200.0)));
    assert!(!z.may_contain(&ColumnValue::Float64(0.0)));
    assert!(!z.may_contain(&ColumnValue::Float64(50.0)));
}

#[test]
fn may_contain_nan_value_conservative_true() {
    let z = zm(0.0, 100.0);
    // NaN 比较全部 false，必须保守返回 true 避免假阴性（BUG-13 契约）
    assert!(z.may_contain(&ColumnValue::Float64(f64::NAN)));
}

#[test]
fn may_contain_nan_min_conservative_true() {
    let z = ZoneMap {
        min: ColumnValue::Float64(f64::NAN),
        max: ColumnValue::Float64(100.0),
        null_count: 0,
        distinct_count: 0,
    };
    assert!(
        z.may_contain(&ColumnValue::Float64(50.0)),
        "min 为 NaN 应保守 true"
    );
}

#[test]
fn may_contain_int_value_uses_f64_path() {
    // ColumnValue::Int64 走 as_f64 路径，应在数值区间内 true
    let z = zm(0.0, 100.0);
    assert!(z.may_contain(&ColumnValue::Int64(50)));
    assert!(!z.may_contain(&ColumnValue::Int64(200)));
}

#[test]
fn may_contain_null_with_nullcount() {
    let z = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(100.0),
        null_count: 5,
        distinct_count: 3,
    };
    assert!(
        z.may_contain(&ColumnValue::Null),
        "null_count>0 且 value 为 null 应 true"
    );
}

#[test]
fn may_contain_non_numeric_conservative_true() {
    let z = zm(0.0, 100.0);
    // String 走不到 f64 分支，保守 true
    assert!(z.may_contain(&ColumnValue::String("hello".into())));
    assert!(z.may_contain(&ColumnValue::Bool(true)));
}

// ==================== overlaps_range 区间相交逻辑 ====================

fn cv(f: f64) -> ColumnValue {
    ColumnValue::Float64(f)
}

#[test]
fn overlaps_range_fully_inside() {
    let z = zm(10.0, 20.0);
    assert!(z.overlaps_range(&cv(5.0), &cv(25.0))); // 查询区间完全包含 zm
    assert!(z.overlaps_range(&cv(12.0), &cv(18.0))); // 查询区间在 zm 内
}

#[test]
fn overlaps_range_partial_left() {
    // 查询区间 [5,15] 与 zm[10,20] 左侧重叠
    let z = zm(10.0, 20.0);
    assert!(z.overlaps_range(&cv(5.0), &cv(15.0)));
}

#[test]
fn overlaps_range_partial_right() {
    let z = zm(10.0, 20.0);
    assert!(z.overlaps_range(&cv(15.0), &cv(25.0)));
}

#[test]
fn overlaps_range_adjacent_touching() {
    // 查询区间恰好与 zm 边界相接（hi == min）：eps 容差下应重叠
    let z = zm(10.0, 20.0);
    assert!(
        z.overlaps_range(&cv(0.0), &cv(10.0)),
        "hi==min 应重叠（eps 容差）"
    );
    assert!(
        z.overlaps_range(&cv(20.0), &cv(30.0)),
        "lo==max 应重叠（eps 容差）"
    );
}

#[test]
fn overlaps_range_disjoint() {
    // 完全不相交
    let z = zm(10.0, 20.0);
    assert!(
        !z.overlaps_range(&cv(0.0), &cv(5.0)),
        "查询区间远低于应不重叠"
    );
    assert!(
        !z.overlaps_range(&cv(100.0), &cv(200.0)),
        "查询区间远高于应不重叠"
    );
}

#[test]
fn overlaps_range_nan_conservative_true() {
    let z = zm(10.0, 20.0);
    assert!(z.overlaps_range(&cv(f64::NAN), &cv(15.0)));
    assert!(z.overlaps_range(&cv(5.0), &cv(f64::NAN)));
}

#[test]
fn overlaps_range_inverted_query_still_safe() {
    // low > high 的退化查询区间：不应 panic，返回某确定值
    let z = zm(10.0, 20.0);
    let _ = z.overlaps_range(&cv(50.0), &cv(5.0));
    // 不 panic 即可（契约未定义，但不崩溃）
}
