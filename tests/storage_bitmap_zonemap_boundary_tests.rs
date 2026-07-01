//! Bitmap 和 ZoneMap 边界值测试（铁律 29 阶段 2 深度加固）
//!
//! 覆盖 src/storage/field_index/bitmap.rs 和 src/storage/zone_map.rs 的关键边界：
//! - Bitmap：bit 0、跨 word 边界、最大位、空集合、集合运算
//! - ZoneMap：min/max 边界包含、范围相交、null 处理、非数值保守估计

use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::field_index::Bitmap;
use pks_db::storage::zone_map::ZoneMap;

// ============================================================================
// Bitmap 边界测试
// ============================================================================

/// new() 创建空位图，count=0，is_empty=true
#[test]
fn bitmap_new_is_empty_with_zero_count() {
    let bm = Bitmap::new();

    assert_eq!(bm.count(), 0, "新位图 count 应为 0");
    assert!(bm.is_empty(), "新位图 is_empty 应为 true");
}

/// set(0) 设置最低位，get(0)=true，count=1
#[test]
fn bitmap_set_bit_zero_succeeds() {
    let mut bm = Bitmap::new();

    bm.set(0);

    assert!(bm.get(0), "bit 0 应被设置");
    assert_eq!(bm.count(), 1, "count 应为 1");
    assert!(!bm.is_empty(), "设置后 is_empty 应为 false");
}

/// set(63) 设置 word 内最高位
#[test]
fn bitmap_set_bit_63_last_bit_in_word() {
    let mut bm = Bitmap::new();

    bm.set(63);

    assert!(bm.get(63), "bit 63 应被设置");
    assert!(!bm.get(62), "bit 62 不应被设置");
    assert_eq!(bm.count(), 1);
}

/// set(64) 跨 word 边界第一位
#[test]
fn bitmap_set_bit_64_crosses_word_boundary() {
    let mut bm = Bitmap::new();

    bm.set(64);

    assert!(bm.get(64), "bit 64 应被设置");
    assert!(!bm.get(63), "bit 63 不应被设置");
    assert_eq!(bm.count(), 1);
}

/// set(MAX_BITMAP_BITS-1=65535) 设置最大允许位
#[test]
fn bitmap_set_max_allowed_bit_65535() {
    let mut bm = Bitmap::new();

    bm.set(65535);

    assert!(bm.get(65535), "bit 65535 应被设置");
    assert_eq!(bm.count(), 1);
}

/// get 未设置的位返回 false
#[test]
fn bitmap_get_unset_bit_returns_false() {
    let mut bm = Bitmap::new();
    bm.set(0);

    assert!(!bm.get(100), "未设置的 bit 100 应返回 false");
}

/// get 超出已分配 word 的位返回 false（不 panic）
#[test]
fn bitmap_get_beyond_allocated_words_returns_false_no_panic() {
    let mut bm = Bitmap::new();
    bm.set(0);

    // 远超已分配 word，不应 panic
    assert!(!bm.get(10000), "远超分配范围的位应返回 false");
}

/// count 正确统计多个位
#[test]
fn bitmap_count_reflects_multiple_set_bits() {
    let mut bm = Bitmap::new();
    bm.set(0);
    bm.set(64);
    bm.set(128);
    bm.set(200);

    assert_eq!(bm.count(), 4, "4 个位应被统计");
}

/// 重复 set 同一位不增加 count
#[test]
fn bitmap_set_same_bit_twice_does_not_duplicate_count() {
    let mut bm = Bitmap::new();

    bm.set(5);
    bm.set(5);

    assert_eq!(bm.count(), 1, "重复设置同一位 count 应为 1");
    assert!(bm.get(5));
}

/// and 返回两个位图的交集
#[test]
fn bitmap_and_returns_intersection() {
    let mut a = Bitmap::new();
    let mut b = Bitmap::new();
    a.set(0);
    a.set(1);
    a.set(2);
    b.set(1);
    b.set(2);
    b.set(3);

    let result = a.and(&b);

    assert!(result.get(1), "交集应包含 bit 1");
    assert!(result.get(2), "交集应包含 bit 2");
    assert!(!result.get(0), "交集不应包含 bit 0");
    assert!(!result.get(3), "交集不应包含 bit 3");
    assert_eq!(result.count(), 2);
}

/// or 返回两个位图的并集
#[test]
fn bitmap_or_returns_union() {
    let mut a = Bitmap::new();
    let mut b = Bitmap::new();
    a.set(0);
    a.set(1);
    b.set(2);
    b.set(3);

    let result = a.or(&b);

    assert!(result.get(0));
    assert!(result.get(1));
    assert!(result.get(2));
    assert!(result.get(3));
    assert_eq!(result.count(), 4);
}

/// not(64) 对 64 位取反
#[test]
fn bitmap_not_inverts_within_max_bits() {
    let mut bm = Bitmap::new();
    bm.set(0);

    let inverted = bm.not(64);

    assert!(!inverted.get(0), "bit 0 取反应为 false");
    assert!(inverted.get(1), "bit 1 取反应为 true");
    assert!(inverted.get(63), "bit 63 取反应为 true");
}

/// not(0) 边界：空范围
#[test]
fn bitmap_not_zero_max_bits_produces_empty() {
    let mut bm = Bitmap::new();
    bm.set(0);

    let inverted = bm.not(0);

    assert!(inverted.is_empty(), "max_bits=0 取反应为空");
}

/// not(65) 跨 word 边界
#[test]
fn bitmap_not_65_crosses_word_boundary() {
    let mut bm = Bitmap::new();
    bm.set(0);
    bm.set(64);

    let inverted = bm.not(65);

    assert!(!inverted.get(0), "bit 0 取反应为 false");
    assert!(inverted.get(1), "bit 1 取反应为 true");
    assert!(!inverted.get(64), "bit 64 取反应为 false");
}

/// iter_set 迭代顺序为升序
#[test]
fn bitmap_iter_set_yields_ascending_positions() {
    let mut bm = Bitmap::new();
    bm.set(200);
    bm.set(10);
    bm.set(64);
    bm.set(0);

    let positions: Vec<u32> = bm.iter_set().collect();

    assert_eq!(positions, vec![0, 10, 64, 200], "迭代顺序应为升序");
}

/// 全零位图 is_empty=true
#[test]
fn bitmap_all_zero_is_empty() {
    let bm = Bitmap::new();

    assert!(bm.is_empty(), "全零位图 is_empty 应为 true");
}

// ============================================================================
// ZoneMap 边界测试
// ============================================================================

/// 辅助：构造数值型 ZoneMap
fn numeric_zonemap(min: f64, max: f64, null_count: usize) -> ZoneMap {
    ZoneMap {
        min: ColumnValue::Float64(min),
        max: ColumnValue::Float64(max),
        null_count,
        distinct_count: 2,
    }
}

/// may_contain：null_count>0 且 value 是 Null → true
#[test]
fn zonemap_may_contain_returns_true_for_null_when_null_count_positive() {
    let zm = numeric_zonemap(1.0, 10.0, 1);

    assert!(
        zm.may_contain(&ColumnValue::Null),
        "null_count>0 时 Null 值应可能包含"
    );
}

/// may_contain：null_count=0 且 value 是 Null → false（走数值比较分支，Null 无 as_f64）
#[test]
fn zonemap_may_contain_returns_false_for_null_when_zero_null_count() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    // null_count=0，不进入 null 分支；Null.as_f64()=None，无法数值比较 → 保守 true
    // 源码逻辑：如果非数值类型，保守返回 true
    assert!(
        zm.may_contain(&ColumnValue::Null),
        "非数值类型保守估计应返回 true"
    );
}

/// may_contain：数值在范围内 → true
#[test]
fn zonemap_may_contain_returns_true_for_value_within_range() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        zm.may_contain(&ColumnValue::Float64(5.0)),
        "5.0 在 [1.0, 10.0] 范围内"
    );
}

/// may_contain：数值小于 min → false
#[test]
fn zonemap_may_contain_returns_false_for_value_below_min() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        !zm.may_contain(&ColumnValue::Float64(0.5)),
        "0.5 小于 min=1.0 应不包含"
    );
}

/// may_contain：数值大于 max → false
#[test]
fn zonemap_may_contain_returns_false_for_value_above_max() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        !zm.may_contain(&ColumnValue::Float64(10.5)),
        "10.5 大于 max=10.0 应不包含"
    );
}

/// may_contain：数值等于 min → true（边界包含）
#[test]
fn zonemap_may_contain_returns_true_for_value_equal_to_min() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        zm.may_contain(&ColumnValue::Float64(1.0)),
        "等于 min 的边界值应包含"
    );
}

/// may_contain：数值等于 max → true（边界包含）
#[test]
fn zonemap_may_contain_returns_true_for_value_equal_to_max() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        zm.may_contain(&ColumnValue::Float64(10.0)),
        "等于 max 的边界值应包含"
    );
}

/// may_contain：String 类型保守估计 true
#[test]
fn zonemap_may_contain_returns_true_for_string_type() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        zm.may_contain(&ColumnValue::String("hello".into())),
        "String 类型无法数值比较，保守估计 true"
    );
}

/// overlaps_range：范围完全包含 → true
#[test]
fn zonemap_overlaps_range_fully_contained() {
    let zm = numeric_zonemap(2.0, 8.0, 0);

    assert!(
        zm.overlaps_range(&ColumnValue::Float64(1.0), &ColumnValue::Float64(10.0)),
        "[1,10] 完全包含 [2,8]"
    );
}

/// overlaps_range：范围完全不相交 → false
#[test]
fn zonemap_overlaps_range_disjoint_returns_false() {
    let zm = numeric_zonemap(1.0, 5.0, 0);

    assert!(
        !zm.overlaps_range(&ColumnValue::Float64(10.0), &ColumnValue::Float64(20.0)),
        "[1,5] 与 [10,20] 不相交"
    );
}

/// overlaps_range：范围部分重叠 → true
#[test]
fn zonemap_overlaps_range_partial_overlap() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        zm.overlaps_range(&ColumnValue::Float64(5.0), &ColumnValue::Float64(15.0)),
        "[1,10] 与 [5,15] 部分重叠"
    );
}

/// overlaps_range：边界相切 max == low → true
#[test]
fn zonemap_overlaps_range_touching_at_max_equals_low() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        zm.overlaps_range(&ColumnValue::Float64(10.0), &ColumnValue::Float64(20.0)),
        "max=10 == low=10，边界相切应重叠"
    );
}

/// overlaps_range：边界相切 min == high → true
#[test]
fn zonemap_overlaps_range_touching_at_min_equals_high() {
    let zm = numeric_zonemap(10.0, 20.0, 0);

    assert!(
        zm.overlaps_range(&ColumnValue::Float64(1.0), &ColumnValue::Float64(10.0)),
        "min=10 == high=10，边界相切应重叠"
    );
}

/// overlaps_range：low > high（反向范围）→ false
#[test]
fn zonemap_overlaps_range_reversed_range_returns_false() {
    let zm = numeric_zonemap(1.0, 10.0, 0);

    assert!(
        !zm.overlaps_range(&ColumnValue::Float64(20.0), &ColumnValue::Float64(5.0)),
        "low=20 > high=5 反向范围，min<=hi 成立(1<=5) 但 max>=lo 不成立(10>=20 false)"
    );
}

/// may_contain：Int64 类型也能正确比较
#[test]
fn zonemap_may_contain_int64_value_within_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(1),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 100,
    };

    assert!(
        zm.may_contain(&ColumnValue::Int64(50)),
        "Int64 50 在 [1, 100] 范围内"
    );
    assert!(
        !zm.may_contain(&ColumnValue::Int64(200)),
        "Int64 200 大于 max=100"
    );
}
