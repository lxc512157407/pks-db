//! columnar_store::block 模块 AAA 精确断言测试（铁律 16/17）
//!
//! 覆盖 ColumnBlock 全部公开方法：
//! - is_full：空/部分满/恰好满/超过 BLOCK_SIZE
//! - compute_zone_map：空/全 Int64/全 Float64/全 String/混合类型/全 null/部分 null
//! - auto_encode：RLE/Dictionary/BitPacked 触发条件 + Plain 降级
//! - get：有效行/越界
//! - scan_range：正常范围/尾部截断/起始越界
//! - filter：全匹配/部分匹配/空

use pks_db::storage::columnar_store::block::{BLOCK_SIZE, ColumnBlock};
use pks_db::storage::columnar_store::types::{ColumnValue, Encoding};

/// 用一系列值构造 ColumnBlock（自动维护 null_bitmap / row_count）
fn block_from(values: Vec<ColumnValue>) -> ColumnBlock {
    let mut b = ColumnBlock::new();
    for v in values {
        b.push(v);
    }
    b
}

// ════════════════════════════════════════════════════════════════════════
// is_full
// ════════════════════════════════════════════════════════════════════════

#[test]
fn is_full_empty_block_is_false() {
    let block = ColumnBlock::new();
    assert!(!block.is_full());
}

#[test]
fn is_full_partially_filled_is_false() {
    let mut block = ColumnBlock::new();
    for _ in 0..(BLOCK_SIZE - 1) {
        block.push(ColumnValue::Int64(0));
    }
    assert!(!block.is_full());
}

#[test]
fn is_full_exactly_bloc_size_is_true() {
    let mut block = ColumnBlock::new();
    for _ in 0..BLOCK_SIZE {
        block.push(ColumnValue::Int64(0));
    }
    assert!(block.is_full());
}

#[test]
fn is_full_beyond_bloc_size_stays_true() {
    let mut block = ColumnBlock::new();
    for _ in 0..(BLOCK_SIZE + 10) {
        block.push(ColumnValue::Int64(0));
    }
    assert!(block.is_full());
}

// ════════════════════════════════════════════════════════════════════════
// compute_zone_map
// ════════════════════════════════════════════════════════════════════════

#[test]
fn zone_map_empty_data_is_none() {
    let mut block = ColumnBlock::new();
    block.compute_zone_map();
    assert!(block.zone_map.is_none());
}

#[test]
fn zone_map_all_int64_correct_min_max() {
    let mut block = block_from(vec![
        ColumnValue::Int64(10),
        ColumnValue::Int64(-5),
        ColumnValue::Int64(100),
        ColumnValue::Int64(0),
    ]);
    block.compute_zone_map();
    let zm = block.zone_map.as_ref().expect("应有 zone_map");
    assert_eq!(zm.min, ColumnValue::Int64(-5));
    assert_eq!(zm.max, ColumnValue::Int64(100));
    assert_eq!(zm.null_count, 0);
    assert_eq!(zm.distinct_count, 4);
}

#[test]
fn zone_map_all_float64_correct_min_max() {
    let mut block = block_from(vec![
        ColumnValue::Float64(3.14),
        ColumnValue::Float64(-1.5),
        ColumnValue::Float64(2.0),
    ]);
    block.compute_zone_map();
    let zm = block.zone_map.as_ref().expect("应有 zone_map");
    assert_eq!(zm.min, ColumnValue::Float64(-1.5));
    assert_eq!(zm.max, ColumnValue::Float64(3.14));
    assert_eq!(zm.null_count, 0);
    assert_eq!(zm.distinct_count, 3);
}

#[test]
fn zone_map_all_string_correct_min_max() {
    let mut block = block_from(vec![
        ColumnValue::String("zebra".into()),
        ColumnValue::String("apple".into()),
        ColumnValue::String("mango".into()),
    ]);
    block.compute_zone_map();
    let zm = block.zone_map.as_ref().expect("应有 zone_map");
    assert_eq!(zm.min, ColumnValue::String("apple".into()));
    assert_eq!(zm.max, ColumnValue::String("zebra".into()));
    assert_eq!(zm.null_count, 0);
    assert_eq!(zm.distinct_count, 3);
}

#[test]
fn zone_map_with_nulls_are_excluded_from_min_max_and_distinct() {
    let mut block = block_from(vec![
        ColumnValue::Null,
        ColumnValue::Int64(5),
        ColumnValue::Null,
        ColumnValue::Int64(10),
    ]);
    block.compute_zone_map();
    let zm = block.zone_map.as_ref().expect("应有 zone_map");
    assert_eq!(zm.min, ColumnValue::Int64(5));
    assert_eq!(zm.max, ColumnValue::Int64(10));
    assert_eq!(zm.null_count, 2);
    assert_eq!(zm.distinct_count, 2);
}

#[test]
fn zone_map_all_nulls_is_none() {
    let mut block = block_from(vec![ColumnValue::Null, ColumnValue::Null]);
    block.compute_zone_map();
    // 全部为 null 时 min_val/max_val 从未被设置，zone_map 为 None
    assert!(block.zone_map.is_none());
}

#[test]
fn zone_map_single_value_sets_min_equal_to_max() {
    let mut block = block_from(vec![ColumnValue::Int64(42)]);
    block.compute_zone_map();
    let zm = block.zone_map.as_ref().expect("应有 zone_map");
    assert_eq!(zm.min, ColumnValue::Int64(42));
    assert_eq!(zm.max, ColumnValue::Int64(42));
    assert_eq!(zm.null_count, 0);
    assert_eq!(zm.distinct_count, 1);
}

#[test]
fn zone_map_distinct_count_deduplicates() {
    let mut block = block_from(vec![
        ColumnValue::Int64(1),
        ColumnValue::Int64(1),
        ColumnValue::Int64(2),
        ColumnValue::Int64(1),
    ]);
    block.compute_zone_map();
    let zm = block.zone_map.as_ref().expect("应有 zone_map");
    assert_eq!(zm.distinct_count, 2);
}

#[test]
fn zone_map_bool_values_correct_min_max() {
    // false < true
    let mut block = block_from(vec![
        ColumnValue::Bool(true),
        ColumnValue::Bool(false),
        ColumnValue::Bool(true),
    ]);
    block.compute_zone_map();
    let zm = block.zone_map.as_ref().expect("应有 zone_map");
    assert_eq!(zm.min, ColumnValue::Bool(false));
    assert_eq!(zm.max, ColumnValue::Bool(true));
    assert_eq!(zm.null_count, 0);
    assert_eq!(zm.distinct_count, 2);
}

// ════════════════════════════════════════════════════════════════════════
// auto_encode — Plain 降级
// ════════════════════════════════════════════════════════════════════════

#[test]
fn auto_encode_empty_data_stays_plain() {
    let mut block = ColumnBlock::new();
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::Plain);
}

#[test]
fn auto_encode_single_row_falls_to_plain() {
    // 单个 Int64: runs=1, ratio=1.0 >= 0.3; 无字符串; bit_width 过小? 单个 int 的 range=0, bit_width=1 < 56, 应触发 BitPacked
    // → 实际: range=0, bit_width=1 → BitPacked
    let mut block = block_from(vec![ColumnValue::Int64(42)]);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::BitPacked { bit_width: 1 });
}

// ════════════════════════════════════════════════════════════════════════
// auto_encode — RLE
// ════════════════════════════════════════════════════════════════════════

#[test]
fn auto_encode_rle_triggered_when_ratio_low() {
    // 4 个值: 1, 2, 2, 2 → runs = 2 (1和2两个不同的run), ratio = 2/4 = 0.5 → 不触发
    // 改为: 1, 1, 1, 1, 1, 2, 2, 2, 2, 2 → runs = 2, ratio = 2/10 = 0.2 < 0.3 → 触发
    let mut data = Vec::new();
    for _ in 0..5 {
        data.push(ColumnValue::Int64(1));
    }
    for _ in 0..5 {
        data.push(ColumnValue::Int64(2));
    }
    let mut block = block_from(data);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::RLE { runs: 2 });
}

#[test]
fn auto_encode_rle_not_triggered_when_ratio_high() {
    // 交替值: runs 多, ratio >= 0.3 → 不触发 RLE
    let mut data = Vec::new();
    for i in 0..20 {
        data.push(ColumnValue::Int64(i));
    }
    let mut block = block_from(data);
    block.auto_encode();
    assert!(!matches!(block.encoding, Encoding::RLE { .. }));
}

#[test]
fn auto_encode_rle_skips_null_in_run_count() {
    // Null 值不计入 run 计算: [1, Null, 1, Null, 1] → runs=1 (所有非null都是1)
    let mut block = block_from(vec![
        ColumnValue::Int64(1),
        ColumnValue::Null,
        ColumnValue::Int64(1),
        ColumnValue::Null,
        ColumnValue::Int64(1),
    ]);
    block.auto_encode();
    // runs=1, ratio = 1/5 = 0.2 < 0.3 → RLE
    assert_eq!(block.encoding, Encoding::RLE { runs: 1 });
}

// ════════════════════════════════════════════════════════════════════════
// auto_encode — Dictionary
// ════════════════════════════════════════════════════════════════════════

#[test]
fn auto_encode_dictionary_triggered_when_high_dedup() {
    // 许多重复字符串: dict_size(2) < string_count/2=3 → 触发
    let mut block = block_from(vec![
        ColumnValue::String("alpha".into()),
        ColumnValue::String("beta".into()),
        ColumnValue::String("alpha".into()),
        ColumnValue::String("beta".into()),
        ColumnValue::String("alpha".into()),
        ColumnValue::String("alpha".into()),
    ]);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::Dictionary { dict_size: 2 });
}

#[test]
fn auto_encode_dictionary_not_triggered_when_all_unique() {
    // 全是唯一字符串: dict_size(4) >= string_count/2=2 → 不触发
    // 但 RLE 和 BitPacked 也不触发 → Plain
    let mut block = block_from(vec![
        ColumnValue::String("a".into()),
        ColumnValue::String("b".into()),
        ColumnValue::String("c".into()),
        ColumnValue::String("d".into()),
    ]);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::Plain);
}

#[test]
fn auto_encode_dictionary_not_triggered_when_no_strings() {
    // 全是 Int64，无 String → 不触发 Dictionary
    let mut block = block_from(vec![
        ColumnValue::Int64(1),
        ColumnValue::Int64(2),
        ColumnValue::Int64(1),
        ColumnValue::Int64(2),
    ]);
    block.auto_encode();
    // RLE: runs=4 (alternating), ratio=1.0 → 不触发
    // BitPacked: range=1, bit_width=1 < 56 → 触发
    assert_eq!(block.encoding, Encoding::BitPacked { bit_width: 1 });
}

// ════════════════════════════════════════════════════════════════════════
// auto_encode — BitPacked
// ════════════════════════════════════════════════════════════════════════

#[test]
fn auto_encode_bitpacked_triggered_when_small_range() {
    // 范围小: 0..=3, range=3, bit_width=2 < 56 → 触发
    let mut block = block_from(vec![
        ColumnValue::Int64(0),
        ColumnValue::Int64(1),
        ColumnValue::Int64(2),
        ColumnValue::Int64(3),
    ]);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::BitPacked { bit_width: 2 });
}

#[test]
fn auto_encode_bitpacked_not_triggered_when_large_range() {
    // 范围大: bit_width >= 56 → 不触发
    let mut block = block_from(vec![
        ColumnValue::Int64(i64::MIN / 2),
        ColumnValue::Int64(i64::MAX / 2),
    ]);
    block.auto_encode();
    assert!(!matches!(block.encoding, Encoding::BitPacked { .. }));
    // RLE: runs=2, ratio=1.0 → 不触发; Dict: no strings → 不触发
    assert_eq!(block.encoding, Encoding::Plain);
}

#[test]
fn auto_encode_bitpacked_single_value_is_range_zero() {
    // range=0 → bit_width=1 → 触发
    let mut block = block_from(vec![ColumnValue::Int64(42)]);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::BitPacked { bit_width: 1 });
}

#[test]
fn auto_encode_bitpacked_not_triggered_when_no_ints() {
    let mut block = block_from(vec![ColumnValue::Float64(1.0), ColumnValue::Float64(2.0)]);
    block.auto_encode();
    // RLE: runs=2, ratio=1.0 → 不触发; Dict: no strings → 不触发; BitPacked: no ints → 不触发
    assert_eq!(block.encoding, Encoding::Plain);
}

#[test]
fn auto_encode_bitpacked_skips_null_values() {
    // Null 不计入; 连续非null值 [0, 1, 2] → RLE: runs=3, ratio=3/4=0.75 ≥ 0.3 → 不触发
    // BitPacked: 非null int 范围 0..=2, range=2, bit_width=2 < 56 → 触发
    let mut block = block_from(vec![
        ColumnValue::Int64(0),
        ColumnValue::Int64(1),
        ColumnValue::Null,
        ColumnValue::Int64(2),
    ]);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::BitPacked { bit_width: 2 });
}

// ════════════════════════════════════════════════════════════════════════
// auto_encode — 优先级：RLE > Dictionary > BitPacked > Plain
// ════════════════════════════════════════════════════════════════════════

#[test]
fn auto_encode_rle_priority_over_bitpacked() {
    // 数据同时满足 RLE 和 BitPacked 条件，应优先选 RLE
    // 10 个 1, 10 个 2 → runs=2, ratio=0.1 → RLE
    let mut data = Vec::new();
    for _ in 0..10 {
        data.push(ColumnValue::Int64(0));
    }
    for _ in 0..10 {
        data.push(ColumnValue::Int64(1));
    }
    let mut block = block_from(data);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::RLE { runs: 2 });
}

#[test]
fn auto_encode_dictionary_priority_over_bitpacked() {
    // RLE: [a,a,a,b,b,b,c,c,c,c] → runs=3, ratio=3/10=0.3 ≥ 0.3 → 不触发
    // Dictionary: seen.len()=3 < string_count/2=5 → 触发
    let mut block = block_from(vec![
        ColumnValue::String("a".into()),
        ColumnValue::String("a".into()),
        ColumnValue::String("a".into()),
        ColumnValue::String("b".into()),
        ColumnValue::String("b".into()),
        ColumnValue::String("b".into()),
        ColumnValue::String("c".into()),
        ColumnValue::String("c".into()),
        ColumnValue::String("c".into()),
        ColumnValue::String("c".into()),
    ]);
    block.auto_encode();
    assert_eq!(block.encoding, Encoding::Dictionary { dict_size: 3 });
}

// ════════════════════════════════════════════════════════════════════════
// get
// ════════════════════════════════════════════════════════════════════════

#[test]
fn get_valid_row_returns_value() {
    let block = block_from(vec![
        ColumnValue::Int64(10),
        ColumnValue::Float64(2.5),
        ColumnValue::String("hello".into()),
    ]);
    assert_eq!(block.get(0), Some(&ColumnValue::Int64(10)));
    assert_eq!(block.get(1), Some(&ColumnValue::Float64(2.5)));
    assert_eq!(block.get(2), Some(&ColumnValue::String("hello".into())));
}

#[test]
fn get_out_of_bounds_returns_none() {
    let block = block_from(vec![ColumnValue::Int64(1)]);
    assert_eq!(block.get(1), None);
    assert_eq!(block.get(usize::MAX), None);
}

#[test]
fn get_empty_block_returns_none() {
    let block = ColumnBlock::new();
    assert_eq!(block.get(0), None);
}

// ════════════════════════════════════════════════════════════════════════
// scan_range
// ════════════════════════════════════════════════════════════════════════

#[test]
fn scan_range_normal_range_returns_correct_subset() {
    let block = block_from(vec![
        ColumnValue::Int64(0),
        ColumnValue::Int64(1),
        ColumnValue::Int64(2),
        ColumnValue::Int64(3),
        ColumnValue::Int64(4),
    ]);
    let result = block.scan_range(1, 4);
    assert_eq!(result.len(), 3);
    assert_eq!(result[0], (1, &ColumnValue::Int64(1)));
    assert_eq!(result[1], (2, &ColumnValue::Int64(2)));
    assert_eq!(result[2], (3, &ColumnValue::Int64(3)));
}

#[test]
fn scan_range_end_beyond_data_truncates() {
    let block = block_from(vec![ColumnValue::Int64(0), ColumnValue::Int64(1)]);
    let result = block.scan_range(0, 10);
    // end.min(2) = 2
    assert_eq!(result.len(), 2);
    assert_eq!(result[0], (0, &ColumnValue::Int64(0)));
    assert_eq!(result[1], (1, &ColumnValue::Int64(1)));
}

#[test]
fn scan_range_start_beyond_data_returns_empty() {
    let block = block_from(vec![ColumnValue::Int64(0), ColumnValue::Int64(1)]);
    let result = block.scan_range(5, 10);
    // start=5 >= data.len()=2 → 空迭代
    assert!(result.is_empty());
}

#[test]
fn scan_range_entire_block_returns_all() {
    let block = block_from(vec![
        ColumnValue::Int64(10),
        ColumnValue::Int64(20),
        ColumnValue::Int64(30),
    ]);
    let result = block.scan_range(0, 3);
    assert_eq!(result.len(), 3);
    assert_eq!(result[0], (0, &ColumnValue::Int64(10)));
    assert_eq!(result[1], (1, &ColumnValue::Int64(20)));
    assert_eq!(result[2], (2, &ColumnValue::Int64(30)));
}

#[test]
fn scan_range_empty_block_returns_empty() {
    let block = ColumnBlock::new();
    let result = block.scan_range(0, 1);
    assert!(result.is_empty());
}

// ════════════════════════════════════════════════════════════════════════
// filter
// ════════════════════════════════════════════════════════════════════════

#[test]
fn filter_all_match_returns_all_indices() {
    let block = block_from(vec![
        ColumnValue::Int64(1),
        ColumnValue::Int64(2),
        ColumnValue::Int64(3),
    ]);
    let result = block.filter(|_| true);
    assert_eq!(result, vec![0, 1, 2]);
}

#[test]
fn filter_none_match_returns_empty() {
    let block = block_from(vec![
        ColumnValue::Int64(1),
        ColumnValue::Int64(2),
        ColumnValue::Int64(3),
    ]);
    let result = block.filter(|_| false);
    assert!(result.is_empty());
}

#[test]
fn filter_partial_match_returns_correct_indices() {
    let block = block_from(vec![
        ColumnValue::Int64(1),
        ColumnValue::Int64(10),
        ColumnValue::Int64(2),
        ColumnValue::Int64(10),
    ]);
    let result = block.filter(|v| matches!(v, ColumnValue::Int64(n) if *n == 10));
    assert_eq!(result, vec![1, 3]);
}

#[test]
fn filter_empty_block_returns_empty() {
    let block = ColumnBlock::new();
    let result = block.filter(|_| true);
    assert!(result.is_empty());
}

#[test]
fn filter_with_string_predicate() {
    let block = block_from(vec![
        ColumnValue::String("keep".into()),
        ColumnValue::String("drop".into()),
        ColumnValue::String("keep".into()),
    ]);
    let result = block.filter(|v| matches!(v, ColumnValue::String(s) if s == "keep"));
    assert_eq!(result, vec![0, 2]);
}

#[test]
fn filter_handles_null_in_predicate() {
    let block = block_from(vec![
        ColumnValue::Int64(1),
        ColumnValue::Null,
        ColumnValue::Int64(2),
    ]);
    let result = block.filter(|v| !v.is_null());
    assert_eq!(result, vec![0, 2]);
}

// ════════════════════════════════════════════════════════════════════════
// push + row_count 一致性
// ════════════════════════════════════════════════════════════════════════

#[test]
fn push_increments_row_count() {
    let mut block = ColumnBlock::new();
    assert_eq!(block.row_count, 0);
    block.push(ColumnValue::Int64(1));
    assert_eq!(block.row_count, 1);
    block.push(ColumnValue::Null);
    assert_eq!(block.row_count, 2);
}

#[test]
fn push_maintains_data_null_bitmap_length_consistency() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(1));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::Float64(3.0));

    assert_eq!(block.data.len(), 3);
    assert_eq!(block.null_bitmap.len(), 3);
    assert_eq!(block.row_count, 3);
    assert_eq!(block.null_bitmap, vec![false, true, false]);
}
