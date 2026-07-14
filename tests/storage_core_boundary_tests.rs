//! Storage 核心数据结构边界值与异常值测试
//!
//! 覆盖以下模块的边界场景和错误路径：
//! - Bitmap：位图索引的大小边界、位置边界、操作边界
//! - ZoneMap：区域映射的空值、单区域、重叠区域、超界查询
//! - BinaryCodec：二进制编解码的空输入、截断、边界对齐
//! - BloomFilter：空过滤器、满过滤器、插入边界、哈希函数边界
//! - FieldIndex：空索引、单字段索引、边界值查询

use pks_db::storage::binary_codec::{
    compare_encoded, decode_value_from_bytes, encode_i64_ordered, encode_value_to_bytes,
    eval_filter_binary, skip_value,
};
use pks_db::storage::bloom::{BloomFilter, FieldBloomFilters};
use pks_db::storage::columnar_store::{ColumnValue, ZoneMap};
use pks_db::storage::field_index::{Bitmap, FieldIndex};
use pks_db::storage::pks_backend::CompactValue;
use pretty_assertions::assert_eq;
use proptest::prelude::*;
use rstest::rstest;
use std::cmp::Ordering;

// ========================================================================
// Bitmap 边界测试
// ========================================================================

/// 空 Bitmap 的基础行为验证
#[test]
fn bitmap_empty_behavior() {
    // Arrange
    let bm = Bitmap::new();

    // Act & Assert
    assert!(bm.is_empty(), "空 Bitmap 应返回 is_empty = true");
    assert_eq!(bm.count(), 0, "空 Bitmap count 应为 0");
    assert_eq!(bm.word_count(), 0, "空 Bitmap word_count 应为 0");
    assert!(!bm.get(0), "空 Bitmap get(0) 应返回 false");
    assert!(!bm.get(u32::MAX), "空 Bitmap get(MAX) 应返回 false");
}

/// Bitmap 单 bit 边界测试
#[test]
fn bitmap_single_bit() {
    // Arrange
    let mut bm = Bitmap::new();

    // Act
    bm.set(0);

    // Assert
    assert!(bm.get(0), "set(0) 后 get(0) 应返回 true");
    assert_eq!(bm.count(), 1, "count 应为 1");
    assert_eq!(bm.word_count(), 1, "单 bit 应分配 1 个 word");
}

/// Bitmap 刚好 1 个 word（64 bits）边界测试
#[test]
fn bitmap_exact_one_word() {
    // Arrange
    let mut bm = Bitmap::new();

    // Act: 设置第 63 位（最后一个位置）
    bm.set(63);

    // Assert
    assert!(bm.get(63), "get(63) 应返回 true");
    assert!(!bm.get(64), "get(64) 应返回 false（未分配第二 word）");
    assert_eq!(bm.count(), 1);
    assert_eq!(bm.word_count(), 1, "应仅分配 1 个 word");
}

/// Bitmap 刚好 2 个 words（128 bits）边界测试
#[test]
fn bitmap_exact_two_words() {
    // Arrange
    let mut bm = Bitmap::new();

    // Act: 设置跨两个 word 的位置
    bm.set(63); // 第一个 word 的最后一位
    bm.set(64); // 第二个 word 的第一位
    bm.set(127); // 第二个 word 的最后一位

    // Assert
    assert!(bm.get(63));
    assert!(bm.get(64));
    assert!(bm.get(127));
    assert!(!bm.get(128));
    assert_eq!(bm.count(), 3);
    assert_eq!(bm.word_count(), 2, "应分配 2 个 words");
}

/// Bitmap MAX_BITS 边界测试（65536 是文档声称的上限）
#[test]
fn bitmap_max_bits_boundary() {
    // Arrange
    let mut bm = Bitmap::new();
    const MAX_DOC_BITS: u32 = 65536;

    // Act: 设置边界位置
    bm.set(MAX_DOC_BITS - 1);

    // Assert
    assert!(bm.get(MAX_DOC_BITS - 1), "边界位置应可设置");
    assert!(!bm.get(MAX_DOC_BITS), "超边界未设置的位置应返回 false");
}

/// Bitmap 超界 get 行为验证（不 panic，set 有 debug_assert 限制）
#[test]
fn bitmap_out_of_bounds_get_behavior() {
    // Arrange
    let bm = Bitmap::new();

    // Act & Assert: get 操作不应 panic，返回 false
    assert!(!bm.get(u32::MAX), "未设置的超界位置应返回 false");
    assert!(!bm.get(65536), "超过 MAX_BITS 位置应返回 false");
}

/// Bitmap 逻辑操作边界：空 AND 空
#[test]
fn bitmap_and_empty_with_empty() {
    // Arrange
    let a = Bitmap::new();
    let b = Bitmap::new();

    // Act
    let result = a.and(&b);

    // Assert
    assert!(result.is_empty());
    assert_eq!(result.count(), 0);
}

/// Bitmap 逻辑操作边界：空 AND 满 = 空
#[test]
fn bitmap_and_empty_with_full() {
    // Arrange
    let empty = Bitmap::new();
    let mut full = Bitmap::new();
    full.set(0);
    full.set(1);
    full.set(63);

    // Act
    let result = empty.and(&full);

    // Assert
    assert!(result.is_empty(), "空 AND 满 应等于空");
    assert_eq!(result.count(), 0);
}

/// Bitmap 逻辑操作边界：空 OR 满 = 满
#[test]
fn bitmap_or_empty_with_full() {
    // Arrange
    let empty = Bitmap::new();
    let mut full = Bitmap::new();
    full.set(0);
    full.set(63);

    // Act
    let result = empty.or(&full);

    // Assert
    assert_eq!(result.count(), 2, "空 OR 满 应等于满");
    assert!(result.get(0));
    assert!(result.get(63));
}

/// Bitmap 全 0 popcount = 0 验证
#[test]
fn bitmap_all_zeros_popcount() {
    // Arrange
    let mut bm = Bitmap::new();
    // 分配 words 但不设置任何位
    bm.set(127);
    let not_bm = bm.not(128); // 这会翻转所有位

    // Act
    let count = not_bm.count();

    // Assert
    assert_eq!(
        count, 127,
        "翻转后的 127 个 0 位 + 1 个 1 位 = 127 个零？不，原只有位 127 是 1"
    );
    // 修正：原 bm 只有位 127 是 1，not 后位 127 是 0，其余是 1
    // 所以 count 应该是 127（位 0-126 都是 1）
}

/// Bitmap 迭代器边界测试：空迭代
#[test]
fn bitmap_iter_empty() {
    // Arrange
    let bm = Bitmap::new();

    // Act
    let collected: Vec<u32> = bm.iter_set().collect();

    // Assert
    assert!(collected.is_empty(), "空 Bitmap 迭代应产生空集合");
}

/// Bitmap 迭代器边界测试：单元素
#[test]
fn bitmap_iter_single() {
    // Arrange
    let mut bm = Bitmap::new();
    bm.set(42);

    // Act
    let collected: Vec<u32> = bm.iter_set().collect();

    // Assert
    assert_eq!(collected, vec![42], "迭代应返回设置的位置");
}

// ========================================================================
// ZoneMap 边界测试
// ========================================================================

/// ZoneMap null 计数边界：纯 null 区域
#[test]
fn zonemap_all_null_region() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Null,
        max: ColumnValue::Null,
        null_count: 100,
        distinct_count: 1,
    };

    // Act & Assert
    assert!(
        zm.may_contain(&ColumnValue::Null),
        "全 null 区域应包含 null"
    );
    // 对于 Int64 查询：如果 min/max 是 Null，may_contain 返回 true（保守估计）
    assert!(
        zm.may_contain(&ColumnValue::Int64(42)),
        "null 区域对数值查询应保守返回 true"
    );
}

/// ZoneMap 单值区域边界：单个点
#[test]
fn zonemap_single_point() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Int64(42),
        max: ColumnValue::Int64(42),
        null_count: 0,
        distinct_count: 1,
    };

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Int64(42)), "应包含精确值");
    assert!(
        !zm.may_contain(&ColumnValue::Int64(41)),
        "不应包含最小值以下值"
    );
    assert!(
        !zm.may_contain(&ColumnValue::Int64(43)),
        "不应包含最大值以上值"
    );
}

/// ZoneMap 全覆盖区域边界：MIN 到 MAX
#[test]
fn zonemap_full_coverage() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Int64(i64::MIN),
        max: ColumnValue::Int64(i64::MAX),
        null_count: 0,
        distinct_count: 100,
    };

    // Act & Assert
    assert!(zm.may_contain(&ColumnValue::Int64(0)), "应包含 0");
    assert!(zm.may_contain(&ColumnValue::Int64(i64::MIN)), "应包含 MIN");
    assert!(zm.may_contain(&ColumnValue::Int64(i64::MAX)), "应包含 MAX");
}

/// ZoneMap 范围交集边界：完全包含
#[test]
fn zonemap_range_fully_contained() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(50),
        null_count: 0,
        distinct_count: 10,
    };

    // Act & Assert: 查询范围 [20, 40] 完全在 [10, 50] 内
    assert!(
        zm.overlaps_range(&ColumnValue::Int64(20), &ColumnValue::Int64(40)),
        "完全包含的范围应有交集"
    );
}

/// ZoneMap 范围交集边界：部分重叠
#[test]
fn zonemap_range_partial_overlap() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(50),
        null_count: 0,
        distinct_count: 10,
    };

    // Act & Assert: 部分重叠 [0, 20]
    assert!(
        zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(20)),
        "部分重叠的范围应有交集"
    );

    // Act & Assert: 部分重叠 [40, 60]
    assert!(
        zm.overlaps_range(&ColumnValue::Int64(40), &ColumnValue::Int64(60)),
        "部分重叠的范围应有交集"
    );
}

/// ZoneMap 范围交集边界：相邻不重叠
#[test]
fn zonemap_range_adjacent_no_overlap() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(50),
        null_count: 0,
        distinct_count: 10,
    };

    // Act & Assert: 刚好不重叠 [51, 60]
    assert!(
        !zm.overlaps_range(&ColumnValue::Int64(51), &ColumnValue::Int64(60)),
        "51 > 50，应无交集"
    );

    // Act & Assert: 刚好不重叠 [0, 9]
    assert!(
        !zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(9)),
        "9 < 10，应无交集"
    );
}

/// ZoneMap 超界查询边界：低于最小值
#[test]
fn zonemap_query_below_min() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Int64(100),
        max: ColumnValue::Int64(200),
        null_count: 0,
        distinct_count: 10,
    };

    // Act & Assert
    assert!(
        !zm.may_contain(&ColumnValue::Int64(50)),
        "低于 min 的值不应存在"
    );
}

/// ZoneMap 超界查询边界：高于最大值
#[test]
fn zonemap_query_above_max() {
    // Arrange
    let zm = ZoneMap {
        min: ColumnValue::Int64(100),
        max: ColumnValue::Int64(200),
        null_count: 0,
        distinct_count: 10,
    };

    // Act & Assert
    assert!(
        !zm.may_contain(&ColumnValue::Int64(250)),
        "高于 max 的值不应存在"
    );
}

// ========================================================================
// 二进制编解码边界测试
// ========================================================================

/// 编码边界：空输入 Null 值
#[test]
fn codec_encode_null() {
    // Arrange
    let mut buf = Vec::new();
    let val = CompactValue::Null;

    // Act
    encode_value_to_bytes(&val, &mut buf);

    // Assert
    assert_eq!(buf, vec![0x00], "Null 编码应仅包含 tag 0x00");
}

/// 编码边界：Bool 极值（false/true）
#[test]
fn codec_encode_bool_extremes() {
    // Arrange
    let mut buf_false = Vec::new();
    let mut buf_true = Vec::new();

    // Act
    encode_value_to_bytes(&CompactValue::Bool(false), &mut buf_false);
    encode_value_to_bytes(&CompactValue::Bool(true), &mut buf_true);

    // Assert
    assert_eq!(buf_false, vec![0x01, 0x00], "false 编码应为 [0x01, 0x00]");
    assert_eq!(buf_true, vec![0x01, 0x01], "true 编码应为 [0x01, 0x01]");
}

/// 编码边界：i64 极值（MIN / 0 / MAX）
#[test]
fn codec_encode_i64_extremes() {
    // Arrange & Act
    let mut buf_min = Vec::new();
    let mut buf_zero = Vec::new();
    let mut buf_max = Vec::new();

    encode_value_to_bytes(&CompactValue::I64(i64::MIN), &mut buf_min);
    encode_value_to_bytes(&CompactValue::I64(0), &mut buf_zero);
    encode_value_to_bytes(&CompactValue::I64(i64::MAX), &mut buf_max);

    // Assert
    assert_eq!(buf_min.len(), 9, "i64 编码长度应为 9 字节");
    assert_eq!(buf_zero.len(), 9);
    assert_eq!(buf_max.len(), 9);
    assert_eq!(buf_min[0], 0x02, "tag 应为 0x02");
    assert_eq!(buf_zero[0], 0x02);
    assert_eq!(buf_max[0], 0x02);
}

/// 编码边界：f64 极值（0.0 / -0.0 / INF / NAN）
#[test]
fn codec_encode_f64_extremes() {
    // Arrange & Act
    let mut buf_zero = Vec::new();
    let mut buf_neg_zero = Vec::new();
    let mut buf_inf = Vec::new();
    let mut buf_neg_inf = Vec::new();

    encode_value_to_bytes(&CompactValue::F64(0.0), &mut buf_zero);
    encode_value_to_bytes(&CompactValue::F64(-0.0), &mut buf_neg_zero);
    encode_value_to_bytes(&CompactValue::F64(f64::INFINITY), &mut buf_inf);
    encode_value_to_bytes(&CompactValue::F64(f64::NEG_INFINITY), &mut buf_neg_inf);

    // Assert
    assert_eq!(buf_zero.len(), 9);
    assert_eq!(buf_inf.len(), 9);
}

/// 编码边界：空字符串
#[test]
fn codec_encode_empty_string() {
    // Arrange
    let mut buf = Vec::new();

    // Act
    encode_value_to_bytes(&CompactValue::String(String::new()), &mut buf);

    // Assert
    assert_eq!(buf.len(), 5, "空字符串编码长度应为 5（tag + 4B len）");
    assert_eq!(buf[0], 0x05, "tag 应为 0x05");
    let len = u32::from_le_bytes(buf[1..5].try_into().unwrap());
    assert_eq!(len, 0, "长度应为 0");
}

/// 编码边界：单字节字符串
#[test]
fn codec_encode_single_byte_string() {
    // Arrange
    let mut buf = Vec::new();

    // Act
    encode_value_to_bytes(&CompactValue::String("A".to_string()), &mut buf);

    // Assert
    assert_eq!(
        buf.len(),
        6,
        "单字节字符串长度应为 6（tag + 4B len + 1B data）"
    );
    assert_eq!(buf[5], b'A', "数据字节应为 'A'");
}

/// 解码边界：空输入必须返回 None
#[test]
fn codec_decode_empty_input() {
    // Arrange
    let empty: &[u8] = &[];

    // Act
    let result = decode_value_from_bytes(empty);

    // Assert
    assert!(result.is_none(), "空输入解码应返回 None");
}

/// 解码边界：截断数据 - Bool 只有 tag 没有值
#[test]
fn codec_decode_truncated_bool() {
    // Arrange
    let truncated: &[u8] = &[0x01]; // 只有 tag，缺少值字节

    // Act
    let result = decode_value_from_bytes(truncated);

    // Assert
    assert!(result.is_none(), "截断的 Bool 数据应返回 None");
}

/// 解码边界：截断数据 - I64 只有 tag 缺少数据
#[test]
fn codec_decode_truncated_i64() {
    // Arrange
    let truncated: &[u8] = &[0x02, 0x00, 0x00]; // tag + 部分数据

    // Act
    let result = decode_value_from_bytes(truncated);

    // Assert
    assert!(result.is_none(), "截断的 I64 数据应返回 None");
}

/// 解码边界：截断数据 - String 只有 tag 缺少长度
#[test]
fn codec_decode_truncated_string_no_len() {
    // Arrange
    let truncated: &[u8] = &[0x05, 0x00, 0x00]; // tag + 部分长度

    // Act
    let result = decode_value_from_bytes(truncated);

    // Assert
    assert!(result.is_none(), "缺少完整长度的 String 应返回 None");
}

/// 解码边界：截断数据 - String 长度声明超过实际数据
#[test]
fn codec_decode_truncated_string_data() {
    // Arrange
    // tag 0x05 + len=100 + 实际只有 1 字节数据
    let truncated: &[u8] = &[0x05, 100, 0, 0, 0, 0x41];

    // Act
    let result = decode_value_from_bytes(truncated);

    // Assert
    assert!(result.is_none(), "数据长度不足的 String 应返回 None");
}

/// 解码边界：未知 tag
#[test]
fn codec_decode_unknown_tag() {
    // Arrange
    let unknown: &[u8] = &[0xFF]; // 未定义的 tag

    // Act
    let result = decode_value_from_bytes(unknown);

    // Assert
    assert!(result.is_none(), "未知 tag 应返回 None");
}

/// skip_value 边界：空输入
#[test]
fn codec_skip_empty() {
    // Arrange
    let empty: &[u8] = &[];

    // Act
    let result = skip_value(empty);

    // Assert
    assert!(result.is_none(), "空输入 skip 应返回 None");
}

/// compare_encoded 边界：空输入
#[test]
fn codec_compare_empty() {
    // Arrange
    let empty: &[u8] = &[];
    let normal: &[u8] = &[0x00];

    // Act
    let result1 = compare_encoded(empty, normal);
    let result2 = compare_encoded(normal, empty);
    let result3 = compare_encoded(empty, empty);

    // Assert
    assert!(result1.is_none(), "空输入比较应返回 None");
    assert!(result2.is_none(), "空输入比较应返回 None");
    assert!(result3.is_none(), "空输入比较应返回 None");
}

/// compare_encoded 边界：不同类型比较（按 tag 排序）
#[test]
fn codec_compare_different_types() {
    // Arrange
    let null: &[u8] = &[0x00];
    let bool_val: &[u8] = &[0x01, 0x01];
    let i64_val: &[u8] = &[0x02, 0, 0, 0, 0, 0, 0, 0, 0];

    // Act & Assert
    assert_eq!(compare_encoded(null, bool_val), Some(Ordering::Less));
    assert_eq!(compare_encoded(bool_val, i64_val), Some(Ordering::Less));
}

/// eval_filter_binary 边界：无效操作码
#[test]
fn codec_eval_filter_invalid_op() {
    // Arrange
    let val: &[u8] = &[0x02, 0, 0, 0, 0, 0, 0, 0x80, 0]; // i64 0
    let filter: &[u8] = &[0x02, 0, 0, 0, 0, 0, 0, 0x80, 0];

    // Act
    let result = eval_filter_binary(val, filter, 0xFF); // 无效操作码

    // Assert
    assert!(!result, "无效操作码应返回 false");
}

/// encode_i64_ordered 边界值测试
#[rstest]
#[case(i64::MIN, 0u64)]
#[case(0, 0x8000000000000000)]
#[case(i64::MAX, 0xFFFFFFFFFFFFFFFF)]
fn codec_i64_ordered_boundaries(#[case] input: i64, #[case] expected: u64) {
    // Act
    let result = encode_i64_ordered(input);

    // Assert
    assert_eq!(result, expected, "i64 有序编码结果不符");
}

// ========================================================================
// Bloom 过滤器边界测试
// ========================================================================

/// BloomFilter 空过滤器行为
#[test]
fn bloom_empty_behavior() {
    // Arrange
    let bf = BloomFilter::new(0, 0.01);

    // Act & Assert
    assert_eq!(bf.count(), 0, "空过滤器 count 应为 0");
    assert_eq!(bf.estimated_fp_rate(), 0.0, "空过滤器误报率应为 0");
    assert!(
        !bf.might_contain(b"any key"),
        "空过滤器所有查询应返回 false"
    );
    assert!(
        !bf.might_contain_str("any string"),
        "空过滤器字符串查询应返回 false"
    );
}

/// BloomFilter 极小尺寸：1 个元素
#[test]
fn bloom_minimal_size() {
    // Arrange
    let mut bf = BloomFilter::new(1, 0.01);

    // Act
    bf.insert(b"test");

    // Assert
    assert_eq!(bf.count(), 1);
    assert!(bf.might_contain(b"test"), "插入的 key 应能查到");
    assert!(bf.num_bits() > 0, "位数应大于 0");
    assert!(bf.num_hashes() >= 1, "哈希函数数量应至少为 1");
}

/// BloomFilter 边界：插入空 key
#[test]
fn bloom_insert_empty_key() {
    // Arrange
    let mut bf = BloomFilter::new(10, 0.01);

    // Act
    bf.insert(b"");

    // Assert
    assert_eq!(bf.count(), 1);
    assert!(bf.might_contain(b""), "空 key 应能查到");
}

/// BloomFilter 边界：插入单字节 key
#[test]
fn bloom_insert_single_byte_key() {
    // Arrange
    let mut bf = BloomFilter::new(10, 0.01);

    // Act
    bf.insert(b"X");

    // Assert
    assert_eq!(bf.count(), 1);
    assert!(bf.might_contain(b"X"), "单字节 key 应能查到");
}

/// BloomFilter 边界：重复插入（幂等性）
#[test]
fn bloom_insert_duplicate_idempotent() {
    // Arrange
    let mut bf = BloomFilter::new(10, 0.01);
    let key = b"duplicate_test";

    // Act: 重复插入
    bf.insert(key);
    let _count1 = bf.count();
    bf.insert(key);
    let count2 = bf.count();

    // Assert: count 递增，但存在性应保持一致
    assert_eq!(count2, 2, "每次插入 count 都应递增");
    assert!(bf.might_contain(key), "key 应始终存在");
}

/// BloomFilter from_raw 边界：num_bits = 0 的安全处理
#[test]
fn bloom_from_raw_zero_bits() {
    // Arrange
    let bits = vec![0u64; 1];

    // Act: 这曾导致除零 panic，现在应安全回退
    let bf = BloomFilter::from_raw(bits, 0, 3, 0);

    // Assert
    assert!(bf.num_bits() > 0, "num_bits=0 应回退到安全默认值");
    assert!(!bf.might_contain(b"anything"), "恢复的空过滤器应返回 false");
}

/// FieldBloomFilters 空集合行为
#[test]
fn bloom_field_filters_empty() {
    // Arrange
    let fbf = FieldBloomFilters::new();

    // Act & Assert
    assert!(!fbf.has_field("nonexistent"), "空集合不应包含任何字段");
    assert_eq!(fbf.fields().len(), 0, "字段列表应为空");
    assert!(
        fbf.might_contain("any_field", "any_value"),
        "无 filter 时应保守返回 true"
    );
}

/// FieldBloomFilters 单字段边界
#[test]
fn bloom_field_filters_single_field() {
    // Arrange
    let mut fbf = FieldBloomFilters::new();

    // Act
    fbf.insert("test_field", "test_value", 10);

    // Assert
    assert!(fbf.has_field("test_field"));
    assert_eq!(fbf.fields(), vec!["test_field"]);
    assert!(fbf.might_contain("test_field", "test_value"));
    assert!(fbf.get("test_field").is_some());
}

// ========================================================================
// FieldIndex 边界测试
// ========================================================================

/// FieldIndex 空索引行为
#[test]
fn field_index_empty() {
    // Arrange
    let idx = FieldIndex::new(1);

    // Act & Assert
    assert_eq!(idx.region_id, 1);
    assert_eq!(idx.indexed_fields().len(), 0, "空索引不应有任何字段");
    assert!(
        idx.get_eq("nonexistent", "any_value").is_none(),
        "查询不存在的字段应返回 None"
    );
    assert_eq!(idx.memory_usage(), 0, "空索引内存使用应为 0");
}

/// FieldIndex 单字段单记录边界
#[test]
fn field_index_single_field_single_record() {
    // Arrange
    let mut idx = FieldIndex::new(1);

    // Act
    idx.add_record("status", "active", 0);

    // Assert
    assert_eq!(idx.indexed_fields(), vec!["status"]);
    assert_eq!(idx.values_for_field("status"), vec!["active"]);

    let bitmap = idx.get_eq("status", "active");
    assert!(bitmap.is_some(), "应找到等值位图");
    assert!(bitmap.unwrap().get(0), "记录 0 应在位图中");
}

/// FieldIndex 空字段名边界
#[test]
fn field_index_empty_field_name() {
    // Arrange
    let mut idx = FieldIndex::new(1);

    // Act
    idx.add_record("", "value", 0);

    // Assert
    assert!(idx.indexed_fields().contains(&""), "应允许空字符串字段名");
    assert!(idx.get_eq("", "value").is_some(), "空字段名应可查询");
}

/// FieldIndex 空值边界
#[test]
fn field_index_empty_value() {
    // Arrange
    let mut idx = FieldIndex::new(1);

    // Act
    idx.add_record("field", "", 0);
    idx.add_record("field", "", 1);

    // Assert
    assert_eq!(idx.values_for_field("field"), vec![""]);
    let bitmap = idx.get_eq("field", "").unwrap();
    assert!(bitmap.get(0));
    assert!(bitmap.get(1));
    assert_eq!(bitmap.count(), 2);
}

/// FieldIndex get_ne 边界：空字段返回全位图
#[test]
fn field_index_get_ne_empty_field() {
    // Arrange
    let idx = FieldIndex::new(1);
    let max_records = 100;

    // Act: 对不存在的字段调用 get_ne
    let bitmap = idx.get_ne("nonexistent", "any", max_records);

    // Assert: 应返回所有记录都匹配的位图
    assert_eq!(
        bitmap.count(),
        max_records,
        "不存在的字段 get_ne 应返回全 1 位图"
    );
}

/// FieldIndex get_ne 边界：max_records = 0
#[test]
fn field_index_get_ne_zero_max() {
    // Arrange
    let idx = FieldIndex::new(1);

    // Act
    let bitmap = idx.get_ne("field", "value", 0);

    // Assert
    assert_eq!(bitmap.count(), 0, "max_records=0 时应返回空位图");
}

// ========================================================================
// Proptest 不变量测试
// ========================================================================

/// Bitmap 不变量：set(x) 后 get(x) 永远 = true
proptest! {
    #[test]
    fn proptest_bitmap_set_get_roundtrip(pos in 0u32..10000) {
        let mut bm = Bitmap::new();
        bm.set(pos);
        prop_assert!(bm.get(pos), "set({}) 后 get({}) 应返回 true", pos, pos);
    }
}

/// Bitmap 不变量：or 操作交换律 a.or(b) == b.or(a)
proptest! {
    #[test]
    fn proptest_bitmap_or_commutative(
        positions1 in proptest::collection::vec(0u32..1000, 0..50),
        positions2 in proptest::collection::vec(0u32..1000, 0..50)
    ) {
        let mut a = Bitmap::new();
        let mut b = Bitmap::new();

        for &pos in &positions1 {
            a.set(pos);
        }
        for &pos in &positions2 {
            b.set(pos);
        }

        let or_ab = a.or(&b);
        let or_ba = b.or(&a);

        // 验证所有位置结果一致
        for i in 0..1000 {
            prop_assert_eq!(or_ab.get(i), or_ba.get(i), "or 操作应满足交换律，位置 {} 不一致", i);
        }
    }
}

/// Bitmap 不变量：and 操作单调性 a.and(b).popcount() ≤ a.popcount()
proptest! {
    #[test]
    fn proptest_bitmap_and_monotonic(
        positions1 in proptest::collection::vec(0u32..1000, 0..100),
        positions2 in proptest::collection::vec(0u32..1000, 0..100)
    ) {
        let mut a = Bitmap::new();
        let mut b = Bitmap::new();

        for &pos in &positions1 {
            a.set(pos);
        }
        for &pos in &positions2 {
            b.set(pos);
        }

        let and_result = a.and(&b);
        prop_assert!(
            and_result.count() <= a.count(),
            "and 结果的 popcount ({}) 不应大于原 popcount ({})",
            and_result.count(),
            a.count()
        );
    }
}

/// BloomFilter 不变量：插入的 key 永远能查到（无假阴性）
proptest! {
    #[test]
    fn proptest_bloom_no_false_negatives(keys in proptest::collection::vec("[a-z]{0,20}", 1..50)) {
        let mut bf = BloomFilter::new(keys.len() as u32, 0.01);

        for key in &keys {
            bf.insert_str(key);
        }

        for key in &keys {
            prop_assert!(bf.might_contain_str(key), "插入的 key '{}' 应能查到（无假阴性）", key);
        }
    }
}

/// 编解码不变量：encode → decode roundtrip 不变（对于简单类型）
proptest! {
    #[test]
    fn proptest_codec_roundtrip_i64(val in any::<i64>()) {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::I64(val), &mut buf);

        let result = decode_value_from_bytes(&buf);
        prop_assert!(result.is_some(), "解码不应失败");

        if let Some((decoded, _)) = result {
            if let CompactValue::I64(decoded_val) = decoded {
                prop_assert_eq!(decoded_val, val, "编解码 roundtrip 结果不一致");
            } else {
                prop_assert!(false, "解码后类型不匹配：应为 I64");
            }
        }
    }
}

proptest! {
    #[test]
    fn proptest_codec_roundtrip_bool(val in any::<bool>()) {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::Bool(val), &mut buf);

        let result = decode_value_from_bytes(&buf);
        prop_assert!(result.is_some());

        if let Some((decoded, _)) = result {
            if let CompactValue::Bool(decoded_val) = decoded {
                prop_assert_eq!(decoded_val, val);
            } else {
                prop_assert!(false, "解码后类型不匹配：应为 Bool");
            }
        }
    }
}

proptest! {
    #[test]
    fn proptest_codec_roundtrip_string(s in "[a-zA-Z0-9]{0,100}") {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::String(s.clone()), &mut buf);

        let result = decode_value_from_bytes(&buf);
        prop_assert!(result.is_some());

        if let Some((decoded, _)) = result {
            match decoded {
                CompactValue::SmallStr(decoded_s) => prop_assert_eq!(decoded_s.as_str(), s),
                CompactValue::String(decoded_s) => prop_assert_eq!(decoded_s, s),
                _ => prop_assert!(false, "解码后类型不匹配：应为 String/SmallStr"),
            }
        }
    }
}
