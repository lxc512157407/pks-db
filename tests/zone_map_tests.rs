//! ZoneMap 覆盖率驱动集成测试
//!
//! 覆盖目标：`src/storage/zone_map.rs`
//!   - `ZoneMap::may_contain(&ColumnValue) -> bool`
//!   - `ZoneMap::overlaps_range(&low, &high) -> bool`
//!   - `fmt::Debug`（含私有 `debug_column_value` 的长串截断分支）
//!
//! 维度：正常路径 / 边界值（端点、相切）/ 错误路径（非数值保守降级）/ 跨类型比较 / null 语义 / proptest 不变量。
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言 + 行为命名）。
//!
//! 关键语义：
//!   - `may_contain`：null_count>0 且值为 null → true；否则 min/max/value 均数值时按闭区间判定；否则保守返回 true。
//!   - `overlaps_range`：low/high/min/max 均数值时按 `min<=hi && max>=lo` 判定；否则保守返回 true。

use proptest::prelude::*;

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::zone_map::ZoneMap;

/// 构造数值 ZoneMap [min, max]，null_count=0
fn numeric_map(min: f64, max: f64) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::Float64(min),
        max: ColumnValue::Float64(max),
        null_count: 0,
        distinct_count: 0,
    }
}

// ════════════════════════════════════════════════════════════════
// may_contain — null 提前返回分支
// ════════════════════════════════════════════════════════════════

/// null_count>0 且查询 null 值 → 提前返回 true（line 46-48 分支）
#[test]
fn may_contain_null_value_when_null_count_positive() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(10.0),
        null_count: 3,
        distinct_count: 5,
    };

    assert!(
        zm.may_contain(&ColumnValue::Null),
        "有 null 且查 null 必为 true"
    );
}

/// null_count==0 且查询 null 值 → 跳过数值块 → 保守 true（fallback 分支）
#[test]
fn may_contain_null_value_falls_back_to_true() {
    let zm = numeric_map(0.0, 10.0);

    // Null 非数值 → 跳过数值判定 → 保守返回 true
    assert!(zm.may_contain(&ColumnValue::Null));
}

// ════════════════════════════════════════════════════════════════
// may_contain — 数值闭区间判定
// ════════════════════════════════════════════════════════════════

/// 数值在区间内 → true
#[test]
fn may_contain_numeric_inside_range() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.may_contain(&ColumnValue::Float64(15.0)));
}

/// 数值低于下界 → false
#[test]
fn may_contain_numeric_below_min() {
    let zm = numeric_map(10.0, 20.0);

    assert!(!zm.may_contain(&ColumnValue::Float64(5.0)));
}

/// 数值高于上界 → false
#[test]
fn may_contain_numeric_above_max() {
    let zm = numeric_map(10.0, 20.0);

    assert!(!zm.may_contain(&ColumnValue::Float64(25.0)));
}

/// 数值等于下界（闭区间含端点）→ true
#[test]
fn may_contain_numeric_at_min_boundary() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.may_contain(&ColumnValue::Float64(10.0)), "闭区间含 min");
}

/// 数值等于上界（闭区间含端点）→ true
#[test]
fn may_contain_numeric_at_max_boundary() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.may_contain(&ColumnValue::Float64(20.0)), "闭区间含 max");
}

/// 跨类型 Int64 值 vs Float64 区间（as_f64 双向转换）
#[test]
fn may_contain_cross_type_int_value_in_float_range() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.may_contain(&ColumnValue::Int64(15)));
    assert!(!zm.may_contain(&ColumnValue::Int64(5)));
}

// ════════════════════════════════════════════════════════════════
// may_contain — 非数值保守降级（fallback true）
// ════════════════════════════════════════════════════════════════

/// 被测值为非数值（String）→ as_f64 None → 保守 true
#[test]
fn may_contain_non_numeric_value_falls_back_true() {
    let zm = numeric_map(10.0, 20.0);

    assert!(
        zm.may_contain(&ColumnValue::String("hello".into())),
        "非数值保守为 true"
    );
}

/// min 为非数值 → (Some(v), Some(min)) 绑定失败 → 保守 true
#[test]
fn may_contain_non_numeric_min_falls_back_true() {
    let zm = ZoneMap {
        min: ColumnValue::String("a".into()),
        max: ColumnValue::Float64(20.0),
        null_count: 0,
        distinct_count: 0,
    };

    assert!(zm.may_contain(&ColumnValue::Float64(15.0)));
}

/// max 为非数值（min 数值）→ 第二个 let Some(max) 失败 → 保守 true
#[test]
fn may_contain_non_numeric_max_falls_back_true() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(10.0),
        max: ColumnValue::Bool(true),
        null_count: 0,
        distinct_count: 0,
    };

    assert!(zm.may_contain(&ColumnValue::Float64(15.0)));
}

// ════════════════════════════════════════════════════════════════
// overlaps_range — 数值区间交集判定
// ════════════════════════════════════════════════════════════════

/// 查询区间与 [min,max] 有交集 → true
#[test]
fn overlaps_range_intersecting() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(&ColumnValue::Float64(15.0), &ColumnValue::Float64(25.0)));
}

/// 查询区间完全低于 min（high < min）→ false
#[test]
fn overlaps_range_entirely_below_min() {
    let zm = numeric_map(10.0, 20.0);

    assert!(!zm.overlaps_range(&ColumnValue::Float64(0.0), &ColumnValue::Float64(5.0)));
}

/// 查询区间完全高于 max（low > max）→ false
#[test]
fn overlaps_range_entirely_above_max() {
    let zm = numeric_map(10.0, 20.0);

    assert!(!zm.overlaps_range(&ColumnValue::Float64(25.0), &ColumnValue::Float64(30.0)));
}

/// 查询区间 == [min,max] → true
#[test]
fn overlaps_range_equals_map_range() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(&ColumnValue::Float64(10.0), &ColumnValue::Float64(20.0)));
}

/// 查询区间包含 [min,max]（更宽）→ true
#[test]
fn overlaps_range_contains_map_range() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(&ColumnValue::Float64(0.0), &ColumnValue::Float64(30.0)));
}

/// 查询区间在 [min,max] 内部 → true
#[test]
fn overlaps_range_inside_map_range() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(&ColumnValue::Float64(12.0), &ColumnValue::Float64(18.0)));
}

/// 端点相切：high == min → true（min <= hi 成立）
#[test]
fn overlaps_range_touching_at_min() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(&ColumnValue::Float64(5.0), &ColumnValue::Float64(10.0)));
}

/// 端点相切：low == max → true（max >= lo 成立）
#[test]
fn overlaps_range_touching_at_max() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(&ColumnValue::Float64(20.0), &ColumnValue::Float64(25.0)));
}

/// 跨类型：Int64 low/high vs Float64 map
#[test]
fn overlaps_range_cross_type_int_bounds() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(&ColumnValue::Int64(15), &ColumnValue::Int64(25)));
    assert!(!zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(5)));
}

// ════════════════════════════════════════════════════════════════
// overlaps_range — 非数值保守降级（fallback true）
// ════════════════════════════════════════════════════════════════

/// low 非数值 → 保守 true
#[test]
fn overlaps_range_non_numeric_low_falls_back_true() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(
        &ColumnValue::String("x".into()),
        &ColumnValue::Float64(15.0)
    ));
}

/// high 非数值 → 保守 true
#[test]
fn overlaps_range_non_numeric_high_falls_back_true() {
    let zm = numeric_map(10.0, 20.0);

    assert!(zm.overlaps_range(&ColumnValue::Float64(15.0), &ColumnValue::Bool(false)));
}

/// map.min 非数值 → 保守 true
#[test]
fn overlaps_range_non_numeric_map_min_falls_back_true() {
    let zm = ZoneMap {
        min: ColumnValue::String("a".into()),
        max: ColumnValue::Float64(20.0),
        null_count: 0,
        distinct_count: 0,
    };

    assert!(zm.overlaps_range(&ColumnValue::Float64(15.0), &ColumnValue::Float64(25.0)));
}

/// map.max 非数值 → 保守 true
#[test]
fn overlaps_range_non_numeric_map_max_falls_back_true() {
    let zm = ZoneMap {
        min: ColumnValue::Float64(10.0),
        max: ColumnValue::Null,
        null_count: 0,
        distinct_count: 0,
    };

    assert!(zm.overlaps_range(&ColumnValue::Float64(15.0), &ColumnValue::Float64(25.0)));
}

// ════════════════════════════════════════════════════════════════
// Debug impl + 私有 debug_column_value（长串截断分支）
// ════════════════════════════════════════════════════════════════

/// Debug 输出包含全部 4 个字段（数值 min/max）
#[test]
fn debug_renders_all_fields_for_numeric() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(1),
        max: ColumnValue::Int64(9),
        null_count: 2,
        distinct_count: 7,
    };
    let s = format!("{zm:?}");

    assert!(s.contains("ZoneMap"), "应含结构体名");
    assert!(s.contains("min"), "应含 min 字段");
    assert!(s.contains("max"), "应含 max 字段");
    assert!(s.contains("null_count"), "应含 null_count 字段");
    assert!(s.contains("distinct_count"), "应含 distinct_count 字段");
    assert!(s.contains("2"), "null_count=2 应出现");
}

/// 短字符串 min/max（<=64 字符）→ 直接 {:?}，无截断标记
#[test]
fn debug_short_string_not_truncated() {
    let zm = ZoneMap {
        min: ColumnValue::String("short".into()),
        max: ColumnValue::Float64(1.0),
        null_count: 0,
        distinct_count: 0,
    };
    let s = format!("{zm:?}");

    assert!(s.contains("short"), "短串应原样出现");
    assert!(!s.contains("...(chars="), "短串不应触发截断标记");
}

/// 长字符串 min（>64 字符）→ 截断为前 64 字符 + ...(chars=N)
#[test]
fn debug_long_string_truncated_with_char_count() {
    let long: String = "x".repeat(70); // 70 个字符 > 64
    let zm = ZoneMap {
        min: ColumnValue::String(long),
        max: ColumnValue::Float64(1.0),
        null_count: 0,
        distinct_count: 0,
    };
    let s = format!("{zm:?}");

    assert!(s.contains("...(chars=70)"), "长串应附 chars 计数");
    // 前 64 个 'x' 应出现（截断前缀）
    let prefix: String = "x".repeat(64);
    assert!(s.contains(&prefix), "截断前缀（前 64 字符）应出现");
}

/// 多字节字符按 char 计数截断（非按字节）
#[test]
fn debug_long_multibyte_string_counts_chars_not_bytes() {
    // 每个 '中' 是 3 字节；22 个 '中' = 66 字节但 22 chars（< 64，不截断）
    let mid: String = "中".repeat(22);
    let zm_short = ZoneMap {
        min: ColumnValue::String(mid),
        max: ColumnValue::Float64(1.0),
        null_count: 0,
        distinct_count: 0,
    };
    assert!(
        !format!("{zm_short:?}").contains("...(chars="),
        "22 chars 不应截断"
    );

    // 70 个 '中' = 70 chars（> 64，截断）
    let long: String = "中".repeat(70);
    let zm_long = ZoneMap {
        min: ColumnValue::String(long),
        max: ColumnValue::Float64(1.0),
        null_count: 0,
        distinct_count: 0,
    };
    assert!(
        format!("{zm_long:?}").contains("...(chars=70)"),
        "70 chars 应截断"
    );
}

// ════════════════════════════════════════════════════════════════
// proptest — 不变量验证
// ════════════════════════════════════════════════════════════════

/// 不变量：数值 ZoneMap 上，may_contain(v) ⟺ v ∈ [min, max]
#[test]
fn proptest_may_contain_equals_closed_range_membership() {
    proptest!(|(min in -1000.0f64..1000.0, max in -1000.0f64..1000.0, v in -1000.0f64..1000.0)| {
        // 保证 min <= max（构造合法 ZoneMap）
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let zm = numeric_map(lo, hi);

        let got = zm.may_contain(&ColumnValue::Float64(v));
        let expected = v >= lo && v <= hi;
        prop_assert_eq!(got, expected, "may_contain 必须等于闭区间归属判定");
    });
}

/// 不变量：数值 ZoneMap 上，overlaps_range(l,h) ⟺ min<=h && max>=l
#[test]
fn proptest_overlaps_equals_interval_intersection() {
    proptest!(|(min in -500.0f64..500.0, max in -500.0f64..500.0, l in -500.0f64..500.0, h in -500.0f64..500.0)| {
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let (ql, qh) = if l <= h { (l, h) } else { (h, l) };
        let zm = numeric_map(lo, hi);

        let got = zm.overlaps_range(&ColumnValue::Float64(ql), &ColumnValue::Float64(qh));
        let expected = lo <= qh && hi >= ql;
        prop_assert_eq!(got, expected);
    });
}

/// 不变量：[min,max] 必与自身重叠
#[test]
fn proptest_range_always_overlaps_itself() {
    proptest!(|(min in -1000.0f64..1000.0, max in -1000.0f64..1000.0)| {
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let zm = numeric_map(lo, hi);

        prop_assert!(zm.overlaps_range(&ColumnValue::Float64(lo), &ColumnValue::Float64(hi)));
    });
}

/// 不变量：may_contain 对 min 与 max 端点同时为 true（闭区间）
#[test]
fn proptest_endpoints_always_contained() {
    proptest!(|(min in -1000.0f64..1000.0, max in -1000.0f64..1000.0)| {
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let zm = numeric_map(lo, hi);

        prop_assert!(zm.may_contain(&ColumnValue::Float64(lo)), "min 端点必含");
        prop_assert!(zm.may_contain(&ColumnValue::Float64(hi)), "max 端点必含");
    });
}

/// 不变量：查询区间完全在 min 之下或完全在 max 之上 → 不重叠
#[test]
fn proptest_disjoint_ranges_never_overlap() {
    proptest!(|(min in -500.0f64..500.0, max in -500.0f64..500.0)| {
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let zm = numeric_map(lo, hi);

        // 完全低于：[lo-100, lo-1]（保证非空且在 min 之下）
        prop_assert!(!zm.overlaps_range(
            &ColumnValue::Float64(lo - 100.0),
            &ColumnValue::Float64(lo - 1.0),
        ));
        // 完全高于：[hi+1, hi+100]
        prop_assert!(!zm.overlaps_range(
            &ColumnValue::Float64(hi + 1.0),
            &ColumnValue::Float64(hi + 100.0),
        ));
    });
}
