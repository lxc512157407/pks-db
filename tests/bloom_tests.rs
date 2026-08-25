// BloomFilter 覆盖率驱动测试套件 - 聚焦未覆盖分支和边界条件
use pks_db::storage::bloom::murmur3_64;
use pks_db::storage::{BloomFilter, FieldBloomFilters};

// ── BloomFilter 边界条件和构造测试 ──

#[test]
/// 测试最小预期元素数量时的行为
fn bloom_filter_new_with_min_expected_items() {
    // Arrange
    let expected_items = 1;
    let fp_rate = 0.01;

    // Act
    let bf = BloomFilter::new(expected_items, fp_rate);

    // Assert
    assert_eq!(bf.count(), 0, "新 filter 应该有 0 个元素");
    assert!(bf.num_bits() >= 64, "位数组至少 64 位");
    assert!(bf.num_hashes() >= 1, "至少 1 个哈希函数");
    assert_eq!(bf.estimated_fp_rate(), 0.0, "空 filter 误判率应为 0");
}

#[test]
/// 测试最小误判率边界
fn bloom_filter_new_with_min_fp_rate() {
    // Arrange
    let expected_items = 1000;
    let fp_rate = 0.0001; // 最小允许值

    // Act
    let bf = BloomFilter::new(expected_items, fp_rate);

    // Assert
    assert!(bf.num_bits() > 0, "应创建有效的位数组");
    assert!(bf.num_hashes() > 0, "应创建有效的哈希函数数量");
    // 极小误判率需要更多位数和哈希函数
    assert!(bf.num_bits() > 10000, "极小误判率需要大位数组");
    assert!(bf.num_hashes() > 10, "极小误判率需要多哈希函数");
}

#[test]
/// 测试最大误判率边界
fn bloom_filter_new_with_max_fp_rate() {
    // Arrange
    let expected_items = 1000;
    let fp_rate = 0.5; // 最大允许值

    // Act
    let bf = BloomFilter::new(expected_items, fp_rate);

    // Assert
    assert!(bf.num_bits() > 0, "应创建有效的位数组");
    assert!(bf.num_hashes() > 0, "应创建有效的哈希函数数量");
    // 大误判率允许较小位数组和较少哈希函数
    assert!(bf.num_bits() < 10000, "大误判率使用较小位数组");
}

#[test]
/// 测试 from_raw 的安全恢复功能 - 正常情况
fn bloom_filter_from_raw_valid() {
    // Arrange
    let bits = vec![0u64, 0xFFFFFFFFFFFFFFFF];
    let num_bits = 128;
    let num_hashes = 7;
    let count = 10;

    // Act
    let bf = BloomFilter::from_raw(bits.clone(), num_bits, num_hashes, count);

    // Assert
    assert_eq!(bf.num_bits(), num_bits, "位数应正确恢复");
    assert_eq!(bf.num_hashes(), num_hashes, "哈希数应正确恢复");
    assert_eq!(bf.count(), count, "计数应正确恢复");
}

#[test]
/// 测试 from_raw 的安全恢复功能 - 防御 num_bits=0
fn bloom_filter_from_raw_zero_bits_protection() {
    // Arrange
    let bits = vec![];
    let num_bits = 0; // 非法值，应触发保护
    let num_hashes = 7;
    let count = 10;

    // Act
    let bf = BloomFilter::from_raw(bits, num_bits, num_hashes, count);

    // Assert - 应回退到安全默认值而非 panic
    assert_ne!(bf.num_bits(), 0, "不应保留 num_bits=0 的非法状态");
    assert!(bf.num_bits() >= 64, "应使用安全默认值（至少 64 位）");
    assert!(bf.num_hashes() >= 1, "应使用安全默认值（至少 1 个哈希）");
}

#[test]
/// 测试 getter 方法的精确性
fn bloom_filter_getters_precision() {
    // Arrange
    let expected_items = 1000;
    let fp_rate = 0.01;
    let mut bf = BloomFilter::new(expected_items, fp_rate);
    bf.insert_str("test_key");

    // Act
    let count = bf.count();
    let num_bits = bf.num_bits();
    let num_hashes = bf.num_hashes();

    // Assert
    assert_eq!(count, 1, "count 应准确反映插入数量");
    assert!(num_bits > 0, "num_bits 应返回有效值");
    assert!(num_hashes > 0, "num_hashes 应返回有效值");
    // 验证数学关系：最优哈希数 ≈ (m/n) * ln2
    let expected_hashes =
        ((num_bits as f64 / expected_items as f64) * std::f64::consts::LN_2).round() as u8;
    assert_eq!(
        num_hashes,
        expected_hashes.clamp(1, 30),
        "哈希数应符合最优公式"
    );
}

#[test]
/// 测试 estimated_fp_rate 的计算准确性
fn bloom_filter_estimated_fp_rate_accuracy() {
    // Arrange
    let expected_items = 10000;
    let target_fp_rate = 0.01;
    let mut bf = BloomFilter::new(expected_items, target_fp_rate);

    // Act - 插入预期数量的元素
    for i in 0..expected_items {
        bf.insert_str(&format!("key_{}", i));
    }

    // Assert
    let estimated = bf.estimated_fp_rate();
    assert!(estimated > 0.0, "有元素时误判率应大于 0");
    assert!(estimated < 0.1, "估计误判率应合理（<10%）");
    // 估计值应接近目标值（允许一定误差）
    assert!(
        (estimated - target_fp_rate).abs() < 0.05,
        "估计误判率应接近目标值"
    );
}

#[test]
/// 测试 memory_usage 的精确计算
fn bloom_filter_memory_usage_precision() {
    // Arrange
    let expected_items = 1000;
    let bf = BloomFilter::new(expected_items, 0.01);

    // Act
    let usage = bf.memory_usage();
    let bits_size = bf.num_bits() as usize / 8 + std::mem::size_of::<BloomFilter>();

    // Assert
    assert!(usage > bits_size, "内存使用应包含位数组和结构体开销");
    assert!(usage < bits_size * 2, "内存使用不应过大（< 2x 理论值）");
}

// ── 插入和查询分支覆盖 ──

#[test]
/// 测试重复插入同一元素
fn bloom_filter_duplicate_insert() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act - 插入同一元素多次
    bf.insert(b"duplicate");
    bf.insert(b"duplicate");
    bf.insert(b"duplicate");

    // Assert - count 应累加，但查询结果不变
    assert_eq!(bf.count(), 3, "重复插入应累加计数");
    assert!(bf.might_contain(b"duplicate"), "重复元素仍应被检测到");
}

#[test]
/// 测试空字节切片的处理
fn bloom_filter_empty_bytes() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act
    bf.insert(b"");
    bf.insert(b""); // 重复空字符串

    // Assert
    assert_eq!(bf.count(), 2, "空字节切片也应被计数");
    assert!(bf.might_contain(b""), "空字节切片应被检测到");
    assert!(!bf.might_contain(b"non_empty"), "非空字节切片应不被检测到");
}

#[test]
/// 测试特殊字符和二进制数据
fn bloom_filter_special_characters() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);
    let special_keys = vec![
        b"\x00\x01\x02\xff".as_slice(),
        b"null\x00byte".as_slice(),
        "中文🎉emoji".as_bytes(),
        b"line1\nline2\rline3".as_slice(),
        b"\t\0\x1b[0m".as_slice(),
    ];

    // Act
    for key in &special_keys {
        bf.insert(key);
    }

    // Assert - 所有特殊字符都应被正确处理
    for key in &special_keys {
        assert!(bf.might_contain(key), "特殊字符键应被检测到");
    }
    assert!(!bf.might_contain(b"not_inserted"), "未插入的键应不被检测到");
}

#[test]
/// 测试 insert_str 和 might_contain_str 的字符串处理
fn bloom_filter_string_methods_edge_cases() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act - 测试各种字符串
    bf.insert_str("");
    bf.insert_str("a");
    bf.insert_str("很长的字符串");
    bf.insert_str("🎉🚀🌟");

    // Assert
    assert!(bf.might_contain_str(""));
    assert!(bf.might_contain_str("a"));
    assert!(bf.might_contain_str("很长的字符串"));
    assert!(bf.might_contain_str("🎉🚀🌟"));
    assert!(!bf.might_contain_str("b"));
}

// ── Murmur3 哈希函数分支覆盖 ──

#[test]
/// 测试 Murmur3 确定性 - 不同种子产生不同哈希
fn murmur3_seed_variations() {
    // Arrange
    let key = b"test_key";

    // Act
    let h0 = murmur3_64(key, 0);
    let h1 = murmur3_64(key, 1);
    let h42 = murmur3_64(key, 42);
    let h_max = murmur3_64(key, u64::MAX);

    // Assert - 不同种子应产生不同哈希
    assert_ne!(h0, h1, "种子 0 和 1 应产生不同哈希");
    assert_ne!(h1, h42, "种子 1 和 42 应产生不同哈希");
    assert_ne!(h42, h_max, "种子 42 和 MAX 应产生不同哈希");
    assert_ne!(h0, h42, "种子 0 和 42 应产生不同哈希");
}

#[test]
/// 测试 Murmur3 空键处理
fn murmur3_empty_key_handling() {
    // Arrange & Act
    let h_empty_seed0 = murmur3_64(b"", 0);
    let h_empty_seed42 = murmur3_64(b"", 42);

    // Assert - 空键应产生有效非零哈希
    assert_ne!(h_empty_seed0, 0, "空键 + 种子 0 应产生非零哈希");
    assert_ne!(h_empty_seed42, 0, "空键 + 种子 42 应产生非零哈希");
    assert_ne!(
        h_empty_seed0, h_empty_seed42,
        "空键 + 不同种子应产生不同哈希"
    );
}

#[test]
/// 测试 Murmur3 各种长度密钥的处理分支
fn murmur3_all_key_lengths() {
    // 测试不同长度以覆盖所有分支：
    // - 0 字节（空键）
    // - 1-8 字节（k1 尾部分支）
    // - 9-15 字节（k1 + k2 尾部分支）
    // - 16+ 字节（完整块处理）

    let test_cases: Vec<(&[u8], &str)> = vec![
        (b"", "空键"),
        (b"a", "1 字节"),
        (b"ab", "2 字节"),
        (b"abc", "3 字节"),
        (b"abcd", "4 字节"),
        (b"abcde", "5 字节"),
        (b"abcdef", "6 字节"),
        (b"abcdefg", "7 字节"),
        (b"abcdefgh", "8 字节"),
        (b"abcdefghi", "9 字节"),
        (b"abcdefghij", "10 字节"),
        (b"abcdefghijk", "11 字节"),
        (b"abcdefghijkl", "12 字节"),
        (b"abcdefghijklm", "13 字节"),
        (b"abcdefghijklmn", "14 字节"),
        (b"abcdefghijklmno", "15 字节"),
        (b"abcdefghijklmnop", "16 字节"),
        (b"abcdefghijklmnopq", "17 字节"),
        (b"abcdefghijklmnopqr", "18 字节"),
        (b"1234567890123456789012345678901", "31 字节"),
        (b"12345678901234567890123456789012", "32 字节"),
        (b"123456789012345678901234567890123", "33 字节"),
    ];

    for (key, description) in test_cases {
        let h1 = murmur3_64(key, 0);
        let h2 = murmur3_64(key, 0);
        assert_eq!(h1, h2, "{} 应产生确定性哈希", description);
        assert_ne!(h1, 0, "{} 应产生非零哈希", description);
    }
}

#[test]
/// 测试 Murmur3 哈希分布特性（雪崩效应）
fn murmur3_avalanche_effect() {
    // Arrange - 相似的键应产生差异很大的哈希
    let key1 = b"test_key_123";
    let key2 = b"test_key_124"; // 仅 1 位差异
    let key3 = b"Test_key_123"; // 大小写差异

    // Act
    let h1 = murmur3_64(key1, 0);
    let h2 = murmur3_64(key2, 0);
    let h3 = murmur3_64(key3, 0);

    // Assert - 哈希值应差异很大（雪崩效应）
    let diff_12 = (h1 ^ h2).count_ones();
    let diff_13 = (h1 ^ h3).count_ones();

    assert!(
        diff_12 > 20,
        "相似键的哈希应差异很大（实际: {} 位）",
        diff_12
    );
    assert!(
        diff_13 > 20,
        "大小写差异应产生大哈希差异（实际: {} 位）",
        diff_13
    );
}

// ── FieldBloomFilters 功能覆盖 ──

#[test]
/// 测试 FieldBloomFilters::has_field 方法
fn field_bloom_filters_has_field() {
    // Arrange
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("field1", "value1", 10);
    fbf.insert("field2", "value2", 10);

    // Act
    let has_field1 = fbf.has_field("field1");
    let has_field2 = fbf.has_field("field2");
    let has_field3 = fbf.has_field("field3");

    // Assert
    assert!(has_field1, "应检测到已插入的字段");
    assert!(has_field2, "应检测到已插入的字段");
    assert!(!has_field3, "未插入的字段应返回 false");
}

#[test]
/// 测试 FieldBloomFilters::get 方法
fn field_bloom_filters_get() {
    // Arrange
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("field1", "value1", 10);

    // Act
    let bf_some = fbf.get("field1");
    let bf_none = fbf.get("field2");

    // Assert
    assert!(bf_some.is_some(), "应返回已插入字段的 BloomFilter");
    assert!(bf_none.is_none(), "未插入字段应返回 None");

    let bf = bf_some.unwrap();
    assert_eq!(bf.count(), 1, "获取的 BloomFilter 应有正确计数");
    assert!(
        bf.might_contain_str("value1"),
        "获取的 BloomFilter 应正确工作"
    );
}

#[test]
/// 测试 FieldBloomFilters::memory_usage 计算
fn field_bloom_filters_memory_usage() {
    // Arrange
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("field1", "value1", 10);
    fbf.insert("field2", "value2", 10);
    fbf.insert("field3", "value3", 10);

    // Act
    let total_usage = fbf.memory_usage();

    // Assert
    assert!(total_usage > 0, "总内存使用应大于 0");

    // 单独计算验证
    let field1_usage = fbf.get("field1").map(|bf| bf.memory_usage()).unwrap_or(0);
    let field2_usage = fbf.get("field2").map(|bf| bf.memory_usage()).unwrap_or(0);
    let field3_usage = fbf.get("field3").map(|bf| bf.memory_usage()).unwrap_or(0);
    let calculated_total = field1_usage + field2_usage + field3_usage;

    assert_eq!(
        total_usage, calculated_total,
        "总内存使用应等于各字段内存使用之和"
    );
}

#[test]
/// 测试 FieldBloomFilters 同一字段的多次插入
fn field_bloom_filters_same_field_multiple_inserts() {
    // Arrange
    let mut fbf = FieldBloomFilters::new();

    // Act - 向同一字段插入多个值
    fbf.insert("status", "active", 10);
    fbf.insert("status", "inactive", 10);
    fbf.insert("status", "pending", 10);

    // Assert
    assert!(
        fbf.might_contain("status", "active"),
        "应检测到所有插入的值"
    );
    assert!(fbf.might_contain("status", "inactive"));
    assert!(fbf.might_contain("status", "pending"));
    assert!(!fbf.might_contain("status", "deleted"));

    let bf = fbf.get("status").unwrap();
    assert_eq!(bf.count(), 3, "BloomFilter 计数应正确");
}

#[test]
/// 测试 FieldBloomFilters 不同字段的独立性
fn field_bloom_filters_field_independence() {
    // Arrange
    let mut fbf = FieldBloomFilters::new();

    // Act - 向不同字段插入相同值
    fbf.insert("field1", "shared_value", 10);
    fbf.insert("field2", "shared_value", 10);

    // Assert - 各字段独立，不应互相影响
    assert!(fbf.might_contain("field1", "shared_value"));
    assert!(fbf.might_contain("field2", "shared_value"));
    assert!(!fbf.might_contain("field1", "other_value"));
    assert!(!fbf.might_contain("field2", "other_value"));

    // 验证字段独立性 - field1 的 BloomFilter 不应包含 field2 的数据
    let bf1 = fbf.get("field1").unwrap();
    let bf2 = fbf.get("field2").unwrap();
    assert_eq!(bf1.count(), 1, "field1 应只有 1 个元素");
    assert_eq!(bf2.count(), 1, "field2 应只有 1 个元素");
}

#[test]
/// 测试 FieldBloomFilters::fields 方法的顺序性和正确性
fn field_bloom_filters_fields_order() {
    // Arrange
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("zebra", "value", 10);
    fbf.insert("alpha", "value", 10);
    fbf.insert("beta", "value", 10);

    // Act
    let fields = fbf.fields();

    // Assert
    assert_eq!(fields.len(), 3, "应返回所有字段名");
    assert!(fields.contains(&"zebra"), "应包含 'zebra'");
    assert!(fields.contains(&"alpha"), "应包含 'alpha'");
    assert!(fields.contains(&"beta"), "应包含 'beta'");
}

#[test]
/// 测试 FieldBloomFilters get_or_create 的行为
fn field_bloom_filters_get_or_create_behavior() {
    // Arrange
    let mut fbf = FieldBloomFilters::new();

    // Act - 第一次调用应创建新的 BloomFilter
    let bf1 = fbf.get_or_create("new_field", 100);
    bf1.insert_str("test_value");

    // Act - 第二次调用应返回已存在的 BloomFilter
    let bf2 = fbf.get_or_create("new_field", 100);
    bf2.insert_str("another_value");

    // Assert - 两次调用应返回同一个 BloomFilter
    assert_eq!(bf2.count(), 2, "应为同一个 BloomFilter 实例");
    assert!(bf2.might_contain_str("test_value"), "应包含第一次插入的值");
    assert!(
        bf2.might_contain_str("another_value"),
        "应包含第二次插入的值"
    );
}

#[test]
/// 测试 FieldBloomFilters 的 Default 实现
fn field_bloom_filters_default() {
    // Arrange & Act
    let fbf: FieldBloomFilters = Default::default();

    // Assert
    assert_eq!(fbf.fields().len(), 0, "默认实例应为空");
    assert!(!fbf.has_field("any_field"), "默认实例不应有任何字段");
    assert!(
        fbf.might_contain("any_field", "any_value"),
        "空实例应保守返回 true"
    );
}

// ── 序列化/反序列化边界测试 ──

#[test]
/// 测试 BloomFilter 序列化后的功能完整性
fn bloom_filter_serde_functionality_preserved() {
    // Arrange
    let mut bf_original = BloomFilter::new(1000, 0.01);
    let test_data = vec![
        b"test1".as_slice(),
        b"test2".as_slice(),
        b"test3".as_slice(),
        b"\x00\xff\xE7\x89\xB9\xE6\xAE\x8A\xE5\xAD\x97\xE7\xAC\xA6".as_slice(),
    ];

    for data in &test_data {
        bf_original.insert(data);
    }

    // Act - 序列化和反序列化
    let json = serde_json::to_string(&bf_original).expect("序列化应成功");
    let bf_restored: BloomFilter = serde_json::from_str(&json).expect("反序列化应成功");

    // Assert - 所有功能应保持一致
    assert_eq!(bf_original.count(), bf_restored.count(), "计数应一致");
    assert_eq!(bf_original.num_bits(), bf_restored.num_bits(), "位数应一致");
    assert_eq!(
        bf_original.num_hashes(),
        bf_restored.num_hashes(),
        "哈希数应一致"
    );

    for data in &test_data {
        assert!(bf_restored.might_contain(data), "所有插入的值应被检测到");
    }

    assert!(
        !bf_restored.might_contain(b"not_inserted"),
        "未插入的值应不被检测到"
    );

    // 误判率估计应接近
    let fp_original = bf_original.estimated_fp_rate();
    let fp_restored = bf_restored.estimated_fp_rate();
    assert!(
        (fp_original - fp_restored).abs() < f64::EPSILON,
        "误判率估计应一致"
    );
}

#[test]
/// 测试 FieldBloomFilters 序列化后的字段独立性
fn field_bloom_filters_serde_field_independence() {
    // Arrange
    let mut fbf_original = FieldBloomFilters::new();
    fbf_original.insert("field1", "value1", 10);
    fbf_original.insert("field2", "value2", 10);

    // Act - 序列化和反序列化
    let json = serde_json::to_string(&fbf_original).expect("序列化应成功");
    let fbf_restored: FieldBloomFilters = serde_json::from_str(&json).expect("反序列化应成功");

    // Assert - 字段独立性应保持
    assert!(fbf_restored.might_contain("field1", "value1"));
    assert!(fbf_restored.might_contain("field2", "value2"));
    assert!(!fbf_restored.might_contain("field1", "value2"));
    assert!(!fbf_restored.might_contain("field2", "value1"));

    // 字段列表应一致
    let fields_original: std::collections::HashSet<_> = fbf_original.fields().into_iter().collect();
    let fields_restored: std::collections::HashSet<_> = fbf_restored.fields().into_iter().collect();
    assert_eq!(fields_original, fields_restored, "字段列表应一致");
}

// ══════════════════════════════════════════════════════════════════════
// 逐行全覆盖补漏测试（100% 目标）
// ══════════════════════════════════════════════════════════════════════

/// 验证 murmur3_64 全尾部分支：遍历 0..31 长度，逐一触发 k1/k2 尾部所有分支
#[test]
fn murmur3_exhaustive_tail_branches_0_to_31() {
    // murmur3_64 while 循环每轮消耗 16 字节，remaining = key_len % 16
    // k2_tail：remaining >= 9/10/11/12/13/14/15 各分支 + remaining < 9 提前返回
    // k1_tail：remaining >= 1/2/3/4/5/6/7/8 各分支 + remaining < 1 提前返回
    for len in 0..=31u32 {
        let key = vec![(len % 256) as u8; len as usize];
        let h = murmur3_64(&key, len as u64);
        assert_ne!(h, 0, "长度为 {} 的键不应产生零哈希", len);
        let h2 = murmur3_64(&key, len as u64);
        assert_eq!(h, h2, "长度为 {} 的哈希应确定性", len);
    }
}

/// 验证单字节全枚举 (0x00..=0xFF) 产生有效哈希
#[test]
fn murmur3_single_byte_all_values() {
    for byte in 0u8..=255 {
        let key = [byte];
        let h = murmur3_64(&key, 0);
        assert_ne!(h, 0, "字节 0x{:02x} 应产生非零哈希", byte);
    }
}

/// 验证 insert() 在 from_raw 位数组容量不足时的 OOB 静默跳过安全路径
#[test]
fn bloom_insert_oob_skip_on_mismatched_bit_array() {
    // Arrange — bits.len() 不足以覆盖 num_bits，触发 insert L78 的 word >= bits.len() 分支
    let bits = vec![0u64; 1];
    let mut bf = BloomFilter::from_raw(bits, 128, 3, 0);

    // Act — 插入会触发 bit_index 返回 >= 64 的位置，word 索引 >= bits.len()
    for i in 0..100 {
        bf.insert(format!("oob_key_{}", i).as_bytes());
    }

    // Assert — 不应 panic，计数正常（位设置被静默跳过）
    assert_eq!(bf.count(), 100);
}

/// 验证 might_contain() 在 from_raw 位数组越界时的安全返回 false
#[test]
fn bloom_might_contain_oob_safe_false() {
    // Arrange — bits.len()=1 (64位) 但 num_bits=128，触发 L94 的 word >= bits.len() 分支
    let bits = vec![0u64; 1];
    let bf = BloomFilter::from_raw(bits, 128, 2, 0);

    // Act
    let result = bf.might_contain(b"test");

    // Assert — OOB 安全返回 false，不 panic
    assert!(!result, "位数组越界时应安全返回 false");
}

/// 验证 BloomFilter::Clone 保持字段级和行为级等价
#[test]
fn bloom_clone_field_and_behavior_equivalence() {
    // Arrange
    let mut original = BloomFilter::new(100, 0.01);
    original.insert(b"alpha");
    original.insert(b"beta");

    // Act
    let cloned = original.clone();

    // Assert — 字段级
    assert_eq!(cloned.num_bits(), original.num_bits());
    assert_eq!(cloned.num_hashes(), original.num_hashes());
    assert_eq!(cloned.count(), original.count());

    // Assert — 行为级
    assert!(cloned.might_contain(b"alpha"));
    assert!(cloned.might_contain(b"beta"));
    assert!(!cloned.might_contain(b"gamma"));
}

/// 验证 BloomFilter::new() fp_rate 超下限时被 clamp 到 0.0001
#[test]
fn bloom_new_clamps_fp_rate_below_minimum() {
    let bf = BloomFilter::new(100, 1e-10);
    let expected = BloomFilter::new(100, 0.0001);
    assert_eq!(
        bf.num_bits(),
        expected.num_bits(),
        "fp_rate 超下限应 clamp 到 0.0001"
    );
}

/// 验证 BloomFilter::new() fp_rate 超上限时被 clamp 到 0.5
#[test]
fn bloom_new_clamps_fp_rate_above_maximum() {
    let bf = BloomFilter::new(100, 0.99);
    let expected = BloomFilter::new(100, 0.5);
    assert_eq!(
        bf.num_bits(),
        expected.num_bits(),
        "fp_rate 超上限应 clamp 到 0.5"
    );
}

/// 验证 BloomFilter::new() expected_items=0 被提升到 1
#[test]
fn bloom_new_promotes_zero_expected_items() {
    let bf = BloomFilter::new(0, 0.01);
    assert!(bf.num_bits() >= 64);
    assert!(bf.num_hashes() >= 1);
    assert_eq!(bf.count(), 0);
}

/// 验证 BloomFilter::new() num_bits 最小 64 位保证
#[test]
fn bloom_new_guarantees_min_64_bits() {
    let bf = BloomFilter::new(1, 0.5);
    assert!(bf.num_bits() >= 64, "num_bits 至少为 64");
    assert_eq!(bf.num_bits() % 64, 0, "num_bits 应为 64 的倍数");
}

/// 验证 num_hashes clamp 在 [1, 30] 范围
#[test]
fn bloom_new_clamps_hash_count_1_to_30() {
    let bf_min = BloomFilter::new(1_000_000, 0.5);
    let bf_max = BloomFilter::new(1, 0.0001);
    assert!(bf_min.num_hashes() >= 1 && bf_min.num_hashes() <= 30);
    assert!(bf_max.num_hashes() >= 1 && bf_max.num_hashes() <= 30);
}

/// 零假阴性不变量：所有已插入元素必须返回 true
#[test]
fn bloom_invariant_zero_false_negatives() {
    let mut bf = BloomFilter::new(10000, 0.01);
    let keys: Vec<Vec<u8>> = (0..1000)
        .map(|i| format!("key_{}_{}", i, i * 7).into_bytes())
        .collect();
    for k in &keys {
        bf.insert(k);
    }
    for k in &keys {
        assert!(
            bf.might_contain(k),
            "违反零假阴性不变量: 已插入键返回 false"
        );
    }
}

/// 插入单调性不变量：插入新元素后，原有元素的查询结果不变
#[test]
fn bloom_invariant_monotonic_insertion() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"k1");
    let r1 = bf.might_contain(b"k1");
    bf.insert(b"k2");
    assert_eq!(
        bf.might_contain(b"k1"),
        r1,
        "插入 k2 不应改变 k1 的查询结果"
    );
    assert!(bf.might_contain(b"k2"), "k2 插入后应可查到");
}

/// 验证 estimated_fp_rate 随负载单调递增
#[test]
fn bloom_estimated_fp_rate_monotonic_with_load() {
    let mut bf = BloomFilter::new(1000, 0.01);
    assert_eq!(bf.estimated_fp_rate(), 0.0, "空 filter 误判率应为 0");

    for i in 0..100 {
        bf.insert(format!("k_{}", i).as_bytes());
    }
    let r10 = bf.estimated_fp_rate();
    assert!(r10 > 0.0, "10% 负载应有非零误判率");

    for i in 100..500 {
        bf.insert(format!("k_{}", i).as_bytes());
    }
    let r50 = bf.estimated_fp_rate();
    assert!(r50 > r10, "50% 负载误判率应高于 10%");

    for i in 500..1000 {
        bf.insert(format!("k_{}", i).as_bytes());
    }
    let r100 = bf.estimated_fp_rate();
    assert!(r100 > r50, "100% 负载误判率应高于 50%");
}

/// 验证 memory_usage 精确计算公式
#[test]
fn bloom_memory_usage_exact_formula() {
    let bf = BloomFilter::new(1000, 0.01);
    let usage = bf.memory_usage();
    let expected_words = (bf.num_bits() as usize).div_ceil(64);
    let expected_usage = expected_words * 8 + std::mem::size_of::<BloomFilter>();
    assert_eq!(usage, expected_usage, "内存占用计算应精确");
}

/// 验证 FieldBloomFilters::Default 与 ::new() 行为等价
#[test]
fn field_bloom_default_equals_new() {
    let from_new = FieldBloomFilters::new();
    let from_default = FieldBloomFilters::default();

    assert_eq!(from_new.fields().len(), from_default.fields().len());
    assert!(from_default.might_contain("any", "value"));
    assert!(!from_default.has_field("any"));
}

/// 验证 FieldBloomFilters::might_contain 对不存在字段保守返回 true
#[test]
fn field_bloom_might_contain_conservative_for_missing_field() {
    let fbf = FieldBloomFilters::new();
    assert!(
        fbf.might_contain("nonexistent_field", "any_value"),
        "不存在字段应保守返回 true（避免漏检）"
    );
}

/// 验证 murmur3_64 不同种子产生不同哈希
#[test]
fn murmur3_different_seeds_different_hashes() {
    let key = b"test_key";
    let h0 = murmur3_64(key, 0);
    let h1 = murmur3_64(key, 1);
    let h42 = murmur3_64(key, 42);
    let hmax = murmur3_64(key, u64::MAX);

    assert_ne!(h0, h1);
    assert_ne!(h1, h42);
    assert_ne!(h42, hmax);
}

/// 验证 murmur3_64 不同输入产生不同哈希
#[test]
fn murmur3_different_inputs_different_hashes() {
    let seed = 42u64;
    let h1 = murmur3_64(b"key1", seed);
    let h2 = murmur3_64(b"key2", seed);
    let h3 = murmur3_64(b"key1 ", seed);
    let h4 = murmur3_64(b" key1", seed);

    assert_ne!(h1, h2);
    assert_ne!(h1, h3, "尾部空格应改变哈希");
    assert_ne!(h1, h4, "前导空格应改变哈希");
}

/// 验证 murmur3_64 雪崩效应：单比特翻转导致大量哈希位变化
#[test]
fn murmur3_avalanche_single_bit_flips() {
    let seed = 42u64;
    let base = b"test_key_12345";
    let h_base = murmur3_64(base, seed);

    let mut changed = 0u32;
    for bp in 0..base.len() {
        for bit in 0..8 {
            let mut key = base.to_vec();
            key[bp] ^= 1 << bit;
            let h = murmur3_64(&key, seed);
            changed += (h_base ^ h).count_ones();
        }
    }

    let total = (base.len() * 8) as f64;
    let avg = changed as f64 / total;
    assert!(
        (16.0..=48.0).contains(&avg),
        "雪崩效应：平均变化 {:.2} 位（期望 ~32）",
        avg
    );
}
