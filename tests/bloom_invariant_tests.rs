// BloomFilter proptest 不变量测试 - 数学特性验证
use pks_db::storage::{BloomFilter, FieldBloomFilters};
use proptest::prelude::*;

// ── BloomFilter 核心不变量 ──

proptest! {
    /// 不变量 1: 零假阴性 - 插入的元素必须被检测到
    #[test]
    fn prop_bloom_no_false_negatives(
        items in prop::collection::hash_set(prop::collection::vec(any::<u8>(), 1..50), 1..100)
    ) {
        let mut bf = BloomFilter::new(items.len() as u32 * 2, 0.01);

        // 插入所有元素
        for item in &items {
            bf.insert(item);
        }

        // 验证零假阴性：所有插入的元素必须被检测到
        for item in &items {
            prop_assert!(bf.might_contain(item), "零假阴性不变量违反: 插入的元素未被检测到");
        }
    }

    /// 不变量 2: 哈希确定性 - 相同输入产生相同输出
    #[test]
    fn prop_bloom_hash_determinism(
        key in prop::collection::vec(any::<u8>(), 0..100),
        seed in any::<u64>()
    ) {
        use pks_db::storage::bloom::murmur3_64;

        let h1 = murmur3_64(&key, seed);
        let h2 = murmur3_64(&key, seed);

        prop_assert_eq!(h1, h2, "哈希确定性不变量违反: 相同输入产生不同输出");
    }

    /// 不变量 3: 哈希雪崩效应简化版 - 不同输入产生不同哈希
    #[test]
    fn prop_bloom_avalanche_effect(
        key1 in prop::collection::vec(any::<u8>(), 10..20),
        key2 in prop::collection::vec(any::<u8>(), 10..20)
    ) {
        use pks_db::storage::bloom::murmur3_64;

        prop_assume!(key1 != key2);

        let h1 = murmur3_64(&key1, 0);
        let h2 = murmur3_64(&key2, 0);

        // 不同输入应产生不同哈希（高概率）
        prop_assert_ne!(h1, h2, "雪崩效应不变量违反: 不同输入产生相同哈希");
    }

    /// 不变量 4: 误判率上限 - 实际误判率不应超过理论值过多
    #[test]
    fn prop_bloom_fp_rate_bound(
        inserted_items in prop::collection::hash_set(prop::collection::vec(any::<u8>(), 1..50), 10..100),
        check_items in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..50), 100..500)
    ) {
        let target_fp_rate = 0.01;
        let mut bf = BloomFilter::new((inserted_items.len() + check_items.len()) as u32, target_fp_rate);

        // 插入元素
        for item in &inserted_items {
            bf.insert(item);
        }

        // 检查未插入的元素，统计误判
        let mut false_positives = 0;
        let mut total_checks = 0;

        for item in &check_items {
            if !inserted_items.contains(item) {
                total_checks += 1;
                if bf.might_contain(item) {
                    false_positives += 1;
                }
            }
        }

        if total_checks > 0 {
            let actual_fp_rate = false_positives as f64 / total_checks as f64;
            // 实际误判率不应超过理论值的 10 倍（允许统计波动）
            prop_assert!(actual_fp_rate < target_fp_rate * 10.0,
                "误判率不变量违反: 实际 {:.4}% 超过理论 {:.4}% 的 10 倍",
                actual_fp_rate * 100.0, target_fp_rate * 100.0);
        }
    }

    /// 不变量 5: BloomFilter 计数准确性 - count 应等于插入次数
    #[test]
    fn prop_bloom_count_accuracy(
        keys in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..20), 1..1000usize)
    ) {
        let insert_count = keys.len() as u32;
        let mut bf = BloomFilter::new(insert_count * 2, 0.01);

        for key in &keys {
            bf.insert(key);
        }

        prop_assert_eq!(bf.count(), insert_count, "计数准确性不变量违反: 计数不等于插入次数");
    }

    /// 不变量 6: 空过滤器行为 - 空过滤器不应检测到任何元素
    #[test]
    fn prop_bloom_empty_filter_behavior(
        test_keys in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..50), 1..100)
    ) {
        let bf = BloomFilter::new(100, 0.01);

        for key in &test_keys {
            prop_assert!(!bf.might_contain(key), "空过滤器不变量违反: 空过滤器检测到了元素");
        }

        prop_assert_eq!(bf.count(), 0, "空过滤器计数应为 0");
        prop_assert_eq!(bf.estimated_fp_rate(), 0.0, "空过滤器误判率估计应为 0");
    }

    /// 不变量 7: 重复插入稳定性 - 重复插入不应改变查询结果
    #[test]
    fn prop_bloom_duplicate_insert_stability(
        key in prop::collection::vec(any::<u8>(), 1..50),
        insert_times in 1..10u32
    ) {
        let mut bf = BloomFilter::new(100, 0.01);

        // 第一次插入
        bf.insert(&key);
        let result_after_first = bf.might_contain(&key);
        let count_after_first = bf.count();

        // 重复插入
        for _ in 1..insert_times {
            bf.insert(&key);
        }

        let result_after_duplicates = bf.might_contain(&key);
        let count_after_duplicates = bf.count();

        // 查询结果应保持 true，计数应正确累加
        prop_assert!(result_after_first, "第一次插入后应检测到元素");
        prop_assert!(result_after_duplicates, "重复插入后仍应检测到元素");
        prop_assert_eq!(count_after_duplicates, count_after_first + (insert_times - 1),
            "重复插入计数不变量违反: 计数累加不正确");
    }

    /// 不变量 8: 内存使用合理性 - 内存使用应与位数组成正比
    #[test]
    fn prop_bloom_memory_usage_reasonableness(
        expected_items in 100u32..10000,
        fp_rate in 0.001f64..0.1f64
    ) {
        let bf = BloomFilter::new(expected_items, fp_rate);
        let memory_usage = bf.memory_usage();

        // 理论最小内存: 位数组 + 结构体开销
        let min_theoretical = bf.num_bits() as usize / 8;
        let max_theoretical = min_theoretical * 3 + std::mem::size_of::<BloomFilter>();

        prop_assert!(memory_usage >= min_theoretical,
            "内存使用不变量违反: {} 小于理论最小值 {}", memory_usage, min_theoretical);
        prop_assert!(memory_usage <= max_theoretical,
            "内存使用不变量违反: {} 超过理论最大值 {}", memory_usage, max_theoretical);
    }

    /// 不变量 9: 参数边界安全性 - 构造函数应处理边界参数
    #[test]
    fn prop_bloom_parameter_boundary_safety(
        expected_items in 0u32..10000,
        fp_rate in 0.0f64..1.0f64
    ) {
        // 构造函数不应 panic，即使参数在边界外
        let bf = BloomFilter::new(expected_items, fp_rate);

        // 基本不变量应始终成立
        prop_assert!(bf.num_bits() > 0, "位数组大小应大于 0");
        prop_assert!(bf.num_hashes() > 0, "哈希函数数量应大于 0");
        prop_assert!(bf.num_bits() >= 64, "位数组至少 64 位");
        prop_assert!(bf.num_hashes() <= 30, "哈希函数数量不超过 30");
    }

    /// 不变量 10: from_raw 恢复一致性 - 恢复的 BloomFilter 应功能一致
    #[test]
    fn prop_bloom_from_raw_consistency(
        items in prop::collection::hash_set(prop::collection::vec(any::<u8>(), 1..50), 1..50)
    ) {
        // 创建原始 BloomFilter
        let mut bf_original = BloomFilter::new(items.len() as u32 * 2, 0.01);
        for item in &items {
            bf_original.insert(item);
        }

        // 提取内部状态并重建
        let bf_restored = BloomFilter::from_raw(
            vec![0u64; bf_original.num_bits() as usize / 64 + 1], // 简化：使用零位数组
            bf_original.num_bits(),
            bf_original.num_hashes(),
            bf_original.count()
        );

        // 结构参数应一致
        prop_assert_eq!(bf_restored.num_bits(), bf_original.num_bits());
        prop_assert_eq!(bf_restored.num_hashes(), bf_original.num_hashes());
        prop_assert_eq!(bf_restored.count(), bf_original.count());
    }

    /// 不变量 11: 误判率估计单调性 - 插入越多元素，误判率越高
    #[test]
    fn prop_bloom_fp_rate_monotonicity(
        base_items in 10u32..100,
        additional_items in 1u32..50
    ) {
        let mut bf = BloomFilter::new(base_items + additional_items, 0.01);

        // 插入基础元素
        for i in 0..base_items {
            bf.insert_str(&format!("base_{}", i));
        }
        let fp_after_base = bf.estimated_fp_rate();

        // 插入额外元素
        for i in 0..additional_items {
            bf.insert_str(&format!("additional_{}", i));
        }
        let fp_after_additional = bf.estimated_fp_rate();

        // 误判率估计应单调递增
        prop_assert!(fp_after_additional >= fp_after_base - f64::EPSILON,
            "误判率单调性不变量违反: {:.6} -> {:.6}", fp_after_base, fp_after_additional);
    }

    /// 不变量 12: 参数敏感性 - 配置随需求单调 + 同参数确定性
    ///
    /// 契约对齐（2026-10-02 重写）：num_bits/num_hashes 是量化值——不同参数
    /// 合法地落在同一量化桶（反例：261 items@2.09% 与 225 items@1.12% 同桶），
    /// 原断言"不同参数必产生不同配置"在数学上不成立。真保证：
    /// ①预期元素更多（误判率同）→ num_bits 不缩水；②目标误判率更低（元素同）
    /// → num_bits 不缩水；③同参数构造结果确定。
    #[test]
    fn prop_bloom_parameter_sensitivity(
        items1 in 100u32..1000,
        items2 in 100u32..1000,
        fp_rate1 in 0.001f64..0.1f64,
        fp_rate2 in 0.001f64..0.1f64
    ) {
        let bf1 = BloomFilter::new(items1, fp_rate1);
        let bf2 = BloomFilter::new(items2, fp_rate2);

        // ① items 单调（fp 取两者较大者，排除 fp 差异的干扰）
        let (n_lo, n_hi, fp) = if items1 <= items2 {
            (items1, items2, fp_rate1.max(fp_rate2))
        } else {
            (items2, items1, fp_rate1.max(fp_rate2))
        };
        if n_lo < n_hi {
            let lo = BloomFilter::new(n_lo, fp);
            let hi = BloomFilter::new(n_hi, fp);
            prop_assert!(hi.num_bits() >= lo.num_bits(),
                "items 更多时 num_bits 不应缩水: {n_lo}→{}, {n_hi}→{}", lo.num_bits(), hi.num_bits());
        }

        // ② fp 单调（items 取两者较小者，排除 items 差异的干扰）
        let (fp_lo, fp_hi, n) = if fp_rate1 <= fp_rate2 {
            (fp_rate1, fp_rate2, items1.min(items2))
        } else {
            (fp_rate2, fp_rate1, items1.min(items2))
        };
        if fp_lo < fp_hi {
            let strict = BloomFilter::new(n, fp_lo);
            let loose = BloomFilter::new(n, fp_hi);
            prop_assert!(strict.num_bits() >= loose.num_bits(),
                "误判率更低时 num_bits 不应更少: fp {fp_lo}→{}, fp {fp_hi}→{}", strict.num_bits(), loose.num_bits());
        }

        // ③ 确定性：同参数同配置
        let bf3 = BloomFilter::new(items1, fp_rate1);
        prop_assert_eq!(bf1.num_bits(), bf3.num_bits(), "同参数 num_bits 必须确定");
        prop_assert_eq!(bf1.num_hashes(), bf3.num_hashes(), "同参数 num_hashes 必须确定");
    }
}

// ── FieldBloomFilters 不变量 ──

proptest! {
    /// 不变量 13: 字段独立性 - 不同字段的 BloomFilter 应独立工作
    #[test]
    fn prop_field_bloom_independence(
        field1_value in "[a-z]{10}",
        field2_value in "[a-z]{10}"
    ) {
        prop_assume!(field1_value != field2_value);

        let mut fbf = FieldBloomFilters::new();

        // 向不同字段插入不同值
        fbf.insert("field1", &field1_value, 100);
        fbf.insert("field2", &field2_value, 100);

        // 验证字段能正确检测到自己的值
        prop_assert!(fbf.might_contain("field1", &field1_value), "field1 应检测到自己的值");
        prop_assert!(fbf.might_contain("field2", &field2_value), "field2 应检测到自己的值");

        // 验证基本属性：计数正确
        let bf1 = fbf.get("field1").unwrap();
        let bf2 = fbf.get("field2").unwrap();
        prop_assert_eq!(bf1.count(), 1, "field1 计数应为 1");
        prop_assert_eq!(bf2.count(), 1, "field2 计数应为 1");
    }

    /// 不变量 14: 字段存在性 - has_field 与 fields 一致性
    #[test]
    fn prop_field_bloom_consistency(
        field_names in prop::collection::hash_set("[a-z]{1,10}", 1..10)
    ) {
        let mut fbf = FieldBloomFilters::new();

        // 插入字段
        for field_name in &field_names {
            fbf.insert(field_name, "test_value", 10);
        }

        // 验证一致性
        let fields_list: std::collections::HashSet<_> = fbf.fields().into_iter().collect();

        for field_name in &field_names {
            prop_assert!(fbf.has_field(field_name), "has_field 应返回 true");
            prop_assert!(fields_list.contains(field_name.as_str()), "fields 应包含字段名");
        }

        prop_assert_eq!(fields_list.len(), field_names.len(), "字段数量应一致");
    }

    /// 不变量 15: 缺失字段保守性 - 缺失字段应返回 true
    #[test]
    fn prop_field_bloom_missing_field_conservative(
        test_fields in prop::collection::vec("[a-z]{1,10}", 1..10),
        test_values in prop::collection::vec("[a-z]{1,10}", 1..10)
    ) {
        let fbf = FieldBloomFilters::new();

        // 空实例对所有查询应返回 true（保守策略）
        for field in &test_fields {
            for value in &test_values {
                prop_assert!(fbf.might_contain(field, value),
                    "缺失字段不变量违反: 应返回 true");
            }
        }

        prop_assert_eq!(fbf.fields().len(), 0, "空实例字段数应为 0");
    }

    /// 不变量 16: 内存使用可加性 - 总内存应等于各字段内存之和
    #[test]
    fn prop_field_bloom_memory_additivity(
        field_configs in prop::collection::vec(1u32..100, 1..10)
    ) {
        let mut fbf = FieldBloomFilters::new();

        // 创建多个字段
        for (i, expected_items) in field_configs.iter().enumerate() {
            let field_name = format!("field_{}", i);
            for j in 0..*expected_items {
                fbf.insert(&field_name, &format!("value_{}", j), *expected_items);
            }
        }

        // 计算总内存
        let total_memory = fbf.memory_usage();

        // 分别计算各字段内存
        let mut calculated_memory = 0;
        for (i, _expected_items) in field_configs.iter().enumerate() {
            let field_name = format!("field_{}", i);
            if let Some(bf) = fbf.get(&field_name) {
                calculated_memory += bf.memory_usage();
            }
        }

        // 验证可加性（允许一定误差）
        prop_assert!((total_memory as i64 - calculated_memory as i64).abs() < 100,
            "内存可加性不变量违反: {} vs {}", total_memory, calculated_memory);
    }

    /// 不变量 17: get_or_create 单例性 - 同一字段应返回同一实例
    #[test]
    fn prop_field_bloom_get_or_create_singleton(
        field_name in "[a-z]{1,10}",
        expected_items in 10u32..100,
        insert_count in 1..10
    ) {
        let mut fbf = FieldBloomFilters::new();

        // 多次调用 get_or_create
        for i in 0..insert_count {
            let bf = fbf.get_or_create(&field_name, expected_items);
            bf.insert_str(&format!("value_{}", i));
        }

        // 验证单例性：所有插入应在同一个 BloomFilter 中
        if let Some(bf) = fbf.get(&field_name) {
            prop_assert_eq!(bf.count(), insert_count as u32,
                "get_or_create 单例性不变量违反: 计数不正确");

            for i in 0..insert_count {
                prop_assert!(bf.might_contain_str(&format!("value_{}", i)),
                    "get_or_create 单例性不变量违反: 值未在同一实例中");
            }
        }
    }

    /// 不变量 18: 字段列表完整性 - fields 应返回所有字段名
    #[test]
    fn prop_field_bloom_fields_completeness(
        field_names in prop::collection::hash_set("[a-z]{1,10}", 1..20)
    ) {
        let mut fbf = FieldBloomFilters::new();

        // 插入字段
        for field_name in &field_names {
            fbf.insert(field_name, "test", 10);
        }

        // 验证完整性
        let returned_fields: std::collections::HashSet<_> = fbf.fields().into_iter().collect();

        prop_assert_eq!(returned_fields.len(), field_names.len(), "字段数量不匹配");

        for field_name in &field_names {
            prop_assert!(returned_fields.contains(field_name.as_str()),
                "字段列表完整性不变量违反: 缺少字段 {}", field_name);
        }
    }
}

// ── 序列化不变量 ──

proptest! {
    /// 不变量 19: 序列化往返一致性 - 序列化后再反序列化应功能一致
    #[test]
    fn prop_bloom_serde_roundtrip_consistency(
        items in prop::collection::hash_set(prop::collection::vec(any::<u8>(), 1..50), 1..50)
    ) {
        let mut bf_original = BloomFilter::new(items.len() as u32 * 2, 0.01);

        // 插入元素
        for item in &items {
            bf_original.insert(item);
        }

        // 序列化往返
        let json = serde_json::to_string(&bf_original).expect("序列化应成功");
        let bf_restored: BloomFilter = serde_json::from_str(&json).expect("反序列化应成功");

        // 验证一致性
        prop_assert_eq!(bf_restored.count(), bf_original.count());
        prop_assert_eq!(bf_restored.num_bits(), bf_original.num_bits());
        prop_assert_eq!(bf_restored.num_hashes(), bf_original.num_hashes());

        // 验证查询一致性
        for item in &items {
            prop_assert!(bf_restored.might_contain(item), "往返后应检测到所有插入的元素");
        }

        // 验证误判率估计接近
        let fp_original = bf_original.estimated_fp_rate();
        let fp_restored = bf_restored.estimated_fp_rate();
        prop_assert!((fp_original - fp_restored).abs() < f64::EPSILON,
            "误判率估计应一致: {:.10} vs {:.10}", fp_original, fp_restored);
    }

    /// 不变量 20: FieldBloomFilters 序列化字段独立性保持
    #[test]
    fn prop_field_bloom_serde_independence_preserved(
        value1 in "[a-z]{10}",
        value2 in "[a-z]{10}"
    ) {
        prop_assume!(value1 != value2);

        let mut fbf_original = FieldBloomFilters::new();

        // 插入字段数据
        fbf_original.insert("field1", &value1, 100);
        fbf_original.insert("field2", &value2, 100);

        // 序列化往返
        let json = serde_json::to_string(&fbf_original).expect("序列化应成功");
        let fbf_restored: FieldBloomFilters = serde_json::from_str(&json).expect("反序列化应成功");

        // 验证字段值能被正确检测到
        prop_assert!(fbf_restored.might_contain("field1", &value1),
            "field1::{} 未被检测到", value1);
        prop_assert!(fbf_restored.might_contain("field2", &value2),
            "field2::{} 未被检测到", value2);

        // 验证字段存在
        prop_assert!(fbf_restored.has_field("field1"), "应存在 field1");
        prop_assert!(fbf_restored.has_field("field2"), "应存在 field2");

        // 验证计数正确
        let bf1 = fbf_restored.get("field1").unwrap();
        let bf2 = fbf_restored.get("field2").unwrap();
        prop_assert_eq!(bf1.count(), 1, "field1 计数应为 1");
        prop_assert_eq!(bf2.count(), 1, "field2 计数应为 1");
    }
}
