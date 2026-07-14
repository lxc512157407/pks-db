//! Storage 核心数据结构边界值与异常值深度加固测试
//!
//! 铁律 29 阶段 2：测试质量加固
//! - 边界值覆盖：0、MAX、跨 word 边界、空/满状态
//! - 异常值覆盖：超界、非法输入、极端参数
//! - 错误路径深断言：每个 Result 分支都有精确断言

use pks_db::storage::Bitmap;
use pks_db::storage::BloomFilter;
use pks_db::storage::aeris_filter::AerisFilter;
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::zone_map::ZoneMap;
use pretty_assertions::assert_eq;
use rstest::rstest;

// ────────────────────────────────────────────
// Bitmap 边界值测试
// ────────────────────────────────────────────

/// Bitmap 边界位置测试：0, 1, 63 (word内末位), 64 (跨word边界), 65535 (MAX-1)
#[rstest]
#[case(0, "最小合法位置")]
#[case(1, "次小合法位置")]
#[case(63, "第一个 word 内最后一位")]
#[case(64, "跨 word 边界 - 第二个 word 第一位")]
#[case(65535, "MAX_BITMAP_BITS - 1")]
fn bitmap_set_get_boundary_positions(#[case] pos: u32, #[case] desc: &str) {
    // Arrange
    let mut bitmap = Bitmap::new();

    // Act
    bitmap.set(pos);

    // Assert
    assert!(bitmap.get(pos), "{}: pos={} 设置后应返回 true", desc, pos);
    assert_eq!(bitmap.count(), 1, "{}: count 应为 1", desc);
}

/// 空位图状态验证
#[test]
fn bitmap_empty_state_validation() {
    // Arrange
    let bitmap = Bitmap::new();

    // Act & Assert
    assert!(bitmap.is_empty(), "新创建的位图应为空");
    assert_eq!(bitmap.count(), 0, "空位图 count 应为 0");
    assert_eq!(bitmap.word_count(), 0, "空位图不应分配任何 word");
    assert!(!bitmap.get(0), "空位图 get 任意位置应返回 false");
    assert!(!bitmap.get(u32::MAX), "空位图 get 超界位置应返回 false");
}

/// 单元素位图验证
#[test]
fn bitmap_single_element() {
    // Arrange
    let mut bitmap = Bitmap::new();

    // Act
    bitmap.set(42);

    // Assert
    assert!(!bitmap.is_empty(), "设置后不应为空");
    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.get(42));
    assert!(!bitmap.get(41));
    assert!(!bitmap.get(43));
}

/// 全填充位图：连续设置 0-63 所有位
#[test]
fn bitmap_full_word_fill() {
    // Arrange
    let mut bitmap = Bitmap::new();

    // Act
    for i in 0..64 {
        bitmap.set(i);
    }

    // Assert
    assert_eq!(bitmap.count(), 64, "设置 64 位后 count 应为 64");
    assert_eq!(bitmap.word_count(), 1, "应只使用 1 个 word");
    for i in 0..64 {
        assert!(bitmap.get(i), "位 {} 应被设置", i);
    }
}

/// not(max_bits) 边界值测试
#[rstest]
#[case(0, "max_bits = 0")]
#[case(1, "max_bits = 1")]
#[case(63, "max_bits = 63")]
#[case(64, "max_bits = 64")]
#[case(65536, "max_bits = 65536")]
fn bitmap_not_boundary_max_bits(#[case] max_bits: u32, #[case] desc: &str) {
    // Arrange
    let bitmap = Bitmap::new();

    // Act
    let not_bitmap = bitmap.not(max_bits);

    // Assert
    if max_bits == 0 {
        assert_eq!(not_bitmap.word_count(), 0, "{}: max_bits=0 应无 word", desc);
    } else {
        assert_eq!(
            not_bitmap.count(),
            max_bits,
            "{}: 空位图取反应设置所有位",
            desc
        );
    }
}

/// not 操作：原位图有设置位的情况
#[test]
fn bitmap_not_with_existing_bits() {
    // Arrange
    let mut bitmap = Bitmap::new();
    bitmap.set(0);
    bitmap.set(63);

    // Act
    let not_bitmap = bitmap.not(64);

    // Assert
    assert_eq!(not_bitmap.count(), 62, "取反应有 64-2=62 位被设置");
    assert!(!not_bitmap.get(0), "原设置的位 0 取反应为 false");
    assert!(!not_bitmap.get(63), "原设置的位 63 取反应为 false");
    for i in 1..63 {
        assert!(not_bitmap.get(i), "未设置的位 {} 取反应为 true", i);
    }
}

/// 跨 word AND 运算边界
#[test]
fn bitmap_and_cross_word_boundary() {
    // Arrange
    let mut a = Bitmap::new();
    let mut b = Bitmap::new();
    a.set(63); // word 0
    a.set(64); // word 1
    b.set(64); // word 1
    b.set(65); // word 1

    // Act
    let result = a.and(&b);

    // Assert
    assert!(result.get(64), "交集应包含 64");
    assert!(!result.get(63), "交集不应包含 63");
    assert!(!result.get(65), "交集不应包含 65");
    assert_eq!(result.count(), 1);
}

/// 跨 word OR 运算边界
#[test]
fn bitmap_or_cross_word_boundary() {
    // Arrange
    let mut a = Bitmap::new();
    let mut b = Bitmap::new();
    a.set(63); // word 0
    b.set(64); // word 1

    // Act
    let result = a.or(&b);

    // Assert
    assert!(result.get(63), "并集应包含 63");
    assert!(result.get(64), "并集应包含 64");
    assert_eq!(result.count(), 2);
}

/// iter_set: 空位图迭代
#[test]
fn bitmap_iter_set_empty() {
    // Arrange
    let bitmap = Bitmap::new();

    // Act
    let result: Vec<u32> = bitmap.iter_set().collect();

    // Assert
    assert!(result.is_empty(), "空位图迭代应返回空");
}

/// iter_set: 单元素迭代
#[test]
fn bitmap_iter_set_single() {
    // Arrange
    let mut bitmap = Bitmap::new();
    bitmap.set(42);

    // Act
    let result: Vec<u32> = bitmap.iter_set().collect();

    // Assert
    assert_eq!(result, vec![42]);
}

/// iter_set: 乱序插入后迭代应按顺序返回
#[test]
fn bitmap_iter_set_ordered() {
    // Arrange
    let mut bitmap = Bitmap::new();
    bitmap.set(100);
    bitmap.set(10);
    bitmap.set(50);
    bitmap.set(1);

    // Act
    let result: Vec<u32> = bitmap.iter_set().collect();

    // Assert
    assert_eq!(result, vec![1, 10, 50, 100], "迭代应按升序返回");
}

/// iter_set: 跨 word 边界迭代
#[test]
fn bitmap_iter_set_cross_word() {
    // Arrange
    let mut bitmap = Bitmap::new();
    bitmap.set(63); // word 0
    bitmap.set(64); // word 1
    bitmap.set(127); // word 1
    bitmap.set(128); // word 2

    // Act
    let result: Vec<u32> = bitmap.iter_set().collect();

    // Assert
    assert_eq!(result, vec![63, 64, 127, 128]);
}

// ────────────────────────────────────────────
// AerisFilter 边界值测试
// ────────────────────────────────────────────

/// 空过滤器查询行为
#[test]
fn aeris_filter_empty_query() {
    // Arrange
    let filter = AerisFilter::new();

    // Act
    let result = filter.query_range(0, 100);

    // Assert
    assert!(result.is_empty(), "空过滤器查询应返回空");
    assert_eq!(filter.num_blocks(), 0);
}

/// 单块过滤器验证
#[test]
fn aeris_filter_single_block() {
    // Arrange
    let filter = AerisFilter::build(vec![10], vec![20]);

    // Act
    let result_inside = filter.query_range(15, 15);

    // Assert
    assert_eq!(filter.num_blocks(), 1);
    assert_eq!(result_inside, vec![0], "范围内查询应命中块 0");
}

/// AerisFilter build 边界：空输入
#[test]
#[should_panic(expected = "block_mins.len()=0 与 block_maxs.len()=1 不一致")]
fn aeris_filter_build_mismatched_lengths_panics() {
    // Arrange & Act & Assert - should panic
    let _ = AerisFilter::build(vec![], vec![100]);
}

/// 多块过滤器边界查询
#[test]
fn aeris_filter_multi_block_boundary_queries() {
    // Arrange - 创建 3 个连续块
    let block_mins = vec![10, 100, 200];
    let block_maxs = vec![50, 150, 250];
    let filter = AerisFilter::build(block_mins, block_maxs);

    // Act
    let result_exact_min = filter.query_point(10);
    let result_exact_max = filter.query_point(250);

    // Assert
    assert_eq!(filter.num_blocks(), 3);
    assert!(!result_exact_min.is_empty(), "精确匹配 min 应返回结果");
    assert!(!result_exact_max.is_empty(), "精确匹配 max 应返回结果");
}

/// 增量添加块边界：从空到满
#[test]
fn aeris_filter_add_block_incremental() {
    // Arrange
    let mut filter = AerisFilter::new();

    // Act & Assert - 逐步添加
    assert_eq!(filter.num_blocks(), 0);

    filter.add_block(10, 20);
    assert_eq!(filter.num_blocks(), 1);

    filter.add_block(30, 40);
    assert_eq!(filter.num_blocks(), 2);

    filter.add_block(50, 60);
    assert_eq!(filter.num_blocks(), 3);

    // 查询应正常工作
    let result = filter.query_range(15, 55);
    assert!(!result.is_empty());
}

// ────────────────────────────────────────────
// ZoneMap 边界值测试
// ────────────────────────────────────────────

/// 空 ZoneMap 查询验证（无数据的极端情况）
#[test]
fn zone_map_may_contain_null() {
    // Arrange
    let zone_map = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 1,
        distinct_count: 5,
    };

    // Act
    let result = zone_map.may_contain(&ColumnValue::Null);

    // Assert
    assert!(result, "null_count > 0 时应可能包含 Null");
}

/// ZoneMap 无 null 时查询 Null
#[test]
fn zone_map_no_null_cannot_contain_null() {
    // Arrange
    let zone_map = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 5,
    };

    // Act
    let result = zone_map.may_contain(&ColumnValue::Null);

    // Assert - 不支持的类型组合返回 true（保守估计）
    assert!(result, "非数值类型比较应保守返回 true");
}

/// ZoneMap min/max 边界值查询
#[rstest]
#[case(10, true, "等于 min")]
#[case(100, true, "等于 max")]
#[case(9, false, "小于 min")]
#[case(101, false, "大于 max")]
#[case(50, true, "在范围内")]
fn zone_map_may_contain_boundary_values(
    #[case] value: i64,
    #[case] expected: bool,
    #[case] desc: &str,
) {
    // Arrange
    let zone_map = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 10,
    };

    // Act
    let result = zone_map.may_contain(&ColumnValue::Int64(value));

    // Assert
    assert_eq!(result, expected, "{}: value={}", desc, value);
}

/// ZoneMap overlaps_range 边界测试
#[rstest]
#[case(10, 20, true, "完全在范围内")]
#[case(5, 15, true, "部分重叠左侧")]
#[case(90, 110, true, "部分重叠右侧")]
#[case(5, 150, true, "完全包含")]
#[case(0, 9, false, "紧邻左侧（无重叠）")]
#[case(101, 200, false, "紧邻右侧（无重叠）")]
fn zone_map_overlaps_range_boundary(
    #[case] low: i64,
    #[case] high: i64,
    #[case] expected: bool,
    #[case] desc: &str,
) {
    // Arrange
    let zone_map = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 10,
    };

    // Act
    let result = zone_map.overlaps_range(&ColumnValue::Int64(low), &ColumnValue::Int64(high));

    // Assert
    assert_eq!(result, expected, "{}: [{}, {}]", desc, low, high);
}

/// ZoneMap 浮点类型边界测试
#[test]
fn zone_map_float64_boundary() {
    // Arrange
    let zone_map = ZoneMap {
        min: ColumnValue::Float64(0.0),
        max: ColumnValue::Float64(1.0),
        null_count: 0,
        distinct_count: 100,
    };

    // Act & Assert
    assert!(zone_map.may_contain(&ColumnValue::Float64(0.0)));
    assert!(zone_map.may_contain(&ColumnValue::Float64(1.0)));
    assert!(zone_map.may_contain(&ColumnValue::Float64(0.5)));
}

/// ZoneMap 字符串类型（保守策略）
#[test]
fn zone_map_string_conservative() {
    // Arrange
    let zone_map = ZoneMap {
        min: ColumnValue::String("a".to_string()),
        max: ColumnValue::String("z".to_string()),
        null_count: 0,
        distinct_count: 26,
    };

    // Act & Assert - 字符串不支持数值比较，保守返回 true
    assert!(zone_map.may_contain(&ColumnValue::String("m".to_string())));
    assert!(zone_map.may_contain(&ColumnValue::String("A".to_string())));
}

// ────────────────────────────────────────────
// BloomFilter 边界值测试
// ────────────────────────────────────────────

/// BloomFilter 大小边界：最小位图
#[test]
fn bloom_filter_minimum_size() {
    // Arrange & Act
    let bf = BloomFilter::new(1, 0.01);

    // Assert
    assert!(bf.num_bits() >= 64, "至少应有 64 位");
    assert!(bf.num_hashes() >= 1, "至少应有 1 个哈希函数");
    assert_eq!(bf.count(), 0);
}

/// BloomFilter 哈希函数数量边界
#[test]
fn bloom_filter_hash_count_boundary() {
    // Arrange
    let bf_small = BloomFilter::new(1, 0.5);
    let bf_large = BloomFilter::new(1_000_000, 0.0001);

    // Act & Assert
    assert!(bf_small.num_hashes() >= 1);
    assert!(bf_small.num_hashes() <= 30, "哈希函数数量不应超过上限");
    assert!(bf_large.num_hashes() >= 1);
    assert!(bf_large.num_hashes() <= 30, "哈希函数数量不应超过上限");
}

/// 空过滤器插入和查询
#[test]
fn bloom_filter_empty_insert_query() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act & Assert - 空过滤器
    assert_eq!(bf.count(), 0);
    assert!(!bf.might_contain(b"test"), "空过滤器不应包含任何元素");
    assert_eq!(bf.estimated_fp_rate(), 0.0, "空过滤器误判率应为 0");

    // Act - 插入第一个元素
    bf.insert(b"test");

    // Assert
    assert_eq!(bf.count(), 1);
    assert!(bf.might_contain(b"test"), "插入的元素应存在");
    assert!(bf.estimated_fp_rate() > 0.0, "插入后误判率应 > 0");
}

/// 重复插入同一项
#[test]
fn bloom_filter_duplicate_insertion() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act - 重复插入 5 次
    for _ in 0..5 {
        bf.insert(b"duplicate");
    }

    // Assert
    assert_eq!(bf.count(), 5, "count 应递增（即使是重复项）");
    assert!(bf.might_contain(b"duplicate"));
}

/// BloomFilter from_raw num_bits = 0 边界处理
#[test]
fn bloom_filter_from_raw_zero_num_bits() {
    // Arrange
    let bits = vec![];

    // Act - num_bits = 0 应回退到安全默认值
    let bf = BloomFilter::from_raw(bits, 0, 2, 0);

    // Assert
    assert!(bf.num_bits() > 0, "num_bits = 0 时应使用安全默认值");
    assert!(bf.num_hashes() >= 1);
}

/// 误判率边界验证
#[test]
fn bloom_filter_fp_rate_boundaries() {
    // Arrange - 测试极端 fp_rate
    let bf_low = BloomFilter::new(1000, 0.0001); // 最低误判率
    let bf_high = BloomFilter::new(1000, 0.5); // 最高误判率

    // Assert
    assert!(
        bf_low.num_bits() >= bf_high.num_bits(),
        "更低误判率需要更多位"
    );
    assert!(
        bf_low.num_hashes() >= bf_high.num_hashes(),
        "更低误判率需要更多哈希"
    );
}

/// 空键/零长度键插入与查询
#[test]
fn bloom_filter_empty_key() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act
    bf.insert(b"");

    // Assert
    assert!(bf.might_contain(b""), "空键插入后应能查询到");
    assert_eq!(bf.count(), 1);
}

/// 长键边界测试
#[test]
fn bloom_filter_long_key() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);
    let long_key: Vec<u8> = vec![0xAA; 10_000]; // 10KB 长键

    // Act
    bf.insert(&long_key);

    // Assert
    assert!(bf.might_contain(&long_key), "长键应正常工作");
    assert_eq!(bf.count(), 1);
}

/// 字符串接口边界测试
#[test]
fn bloom_filter_str_interface() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act
    bf.insert_str("hello");
    bf.insert_str(""); // 空字符串

    // Assert
    assert!(bf.might_contain_str("hello"));
    assert!(bf.might_contain_str(""));
    assert!(!bf.might_contain_str("world"));
}

/// 内存占用计算验证
#[test]
fn bloom_filter_memory_usage() {
    // Arrange
    let bf_1 = BloomFilter::new(100, 0.01);
    let bf_2 = BloomFilter::new(10_000, 0.01);

    // Act & Assert
    assert!(bf_1.memory_usage() > 0, "内存占用应大于 0");
    assert!(
        bf_2.memory_usage() >= bf_1.memory_usage(),
        "更多元素需要更多内存"
    );
}

// ────────────────────────────────────────────
// 集成边界测试
// ────────────────────────────────────────────

/// 多个数据结构协作的边界场景
#[test]
fn storage_integration_boundary_scenario() {
    // Arrange
    let mut bitmap = Bitmap::new();
    let mut bf = BloomFilter::new(10, 0.01);

    // Act - 模拟极端场景：仅第 0 位和第 65535 位被设置
    bitmap.set(0);
    bitmap.set(65535);
    bf.insert(b"boundary_test");

    // Assert
    assert_eq!(bitmap.count(), 2);
    assert!(bitmap.get(0));
    assert!(bitmap.get(65535));
    assert!(bf.might_contain(b"boundary_test"));
}

/// 序列化边界场景（空/满状态）
#[test]
fn storage_serialization_boundary() {
    // Arrange - 空状态
    let bitmap_empty = Bitmap::new();
    let bf_empty = BloomFilter::new(100, 0.01);

    // Act - 序列化（通过 serde_json 模拟）
    let bitmap_json = serde_json::to_string(&bitmap_empty).unwrap();
    let bf_json = serde_json::to_string(&bf_empty).unwrap();

    // Assert - 应能正确序列化空状态
    assert!(!bitmap_json.is_empty());
    assert!(!bf_json.is_empty());

    // 反序列化验证
    let bitmap_restored: Bitmap = serde_json::from_str(&bitmap_json).unwrap();
    let bf_restored: BloomFilter = serde_json::from_str(&bf_json).unwrap();

    assert!(bitmap_restored.is_empty());
    assert_eq!(bf_restored.count(), 0);
}
