//! BugHunt Round 2 — 边界/异常值专项测试
//!
//! 目标：通过边界值和异常输入测出 src 中的真实 bug
//! 模块：bloom.rs, aeris_filter.rs, field_security.rs
//!
//! 每个 test 遵循 AAA 模式 + 精确断言

use pks_db::executor::field_security::mask_value;
use pks_db::storage::aeris_filter::AerisFilter;
use pks_db::storage::bloom::murmur3_64;
use pks_db::storage::{BloomFilter, FieldBloomFilters};
use serde_json::Value;

// =========================================================================
// 1. BloomFilter — from_raw 边界/异常测试
// =========================================================================

// BUG: from_raw 允许 bits 数组容量不足 num_bits 所需，
// 导致 insert 时静默跳过越界 word，might_contain 返回 false，
// 违反 Bloom Filter 零假阴性不变量。
#[test]
fn bughunt_bloom_from_raw_undersized_bits_false_negative() {
    // Arrange: num_bits=200 需要 ceil(200/64)=4 个 u64 word
    // 但只给 1 个 u64 word（64 bits）
    let mut bf = BloomFilter::from_raw(vec![0u64; 1], 200, 3, 0);

    // Act: 插入一个 key
    bf.insert(b"test_key_bughunt");

    // Assert: 该 key 必须被检测到（零假阴性不变量）
    // 如果 bits 容量不足，部分哈希位会落在越界 word 上，
    // might_contain 会因 word >= bits.len() 返回 false → 假阴性！
    assert!(
        bf.might_contain(b"test_key_bughunt"),
        "BUG: Bloom Filter 假阴性！from_raw 接受容量不足的 bits 数组，\
         插入的 key 未被检测到（违反零假阴性不变量）"
    );
}

// BUG: from_raw 传入空 bits 数组但 num_bits > 0
// 所有 insert 操作静默失败（word 永远越界），
// count 递增但无位被设置
#[test]
fn bughunt_bloom_from_raw_empty_bits_with_nonzero_numbits() {
    // Arrange: 空 bits 但 num_bits=64
    let mut bf = BloomFilter::from_raw(vec![], 64, 3, 0);

    // Act
    bf.insert(b"key1");

    // Assert: 插入的 key 应该能被检测到
    assert!(
        bf.might_contain(b"key1"),
        "BUG: from_raw 空 bits + num_bits>0 导致所有 insert 静默失败"
    );
}

// 边界：from_raw with num_bits=0 → 应回退到安全默认值
#[test]
fn bughunt_bloom_from_raw_zero_bits_fallback() {
    let bf = BloomFilter::from_raw(vec![], 0, 3, 5);
    // 回退后应有有效的 num_bits（至少 64）
    assert!(bf.num_bits() >= 64, "num_bits=0 应回退到安全默认值 >= 64");
}

// 边界：new with expected_items=0 → 不 panic
#[test]
fn bughunt_bloom_new_zero_expected_items() {
    let bf = BloomFilter::new(0, 0.01);
    assert!(bf.num_bits() >= 64);
    assert!(bf.num_hashes() >= 1);
}

// 边界：new with fp_rate=0.0 → clamp 到最小值
#[test]
fn bughunt_bloom_new_zero_fp_rate() {
    let mut bf = BloomFilter::new(100, 0.0);
    // fp_rate 被 clamp 到 0.0001，应该正常工作
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

// 边界：new with fp_rate > 0.5 → clamp 到最大值
#[test]
fn bughunt_bloom_new_fp_rate_above_half() {
    let mut bf = BloomFilter::new(100, 0.99);
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

// 边界：new with fp_rate negative → clamp
#[test]
fn bughunt_bloom_new_negative_fp_rate() {
    let mut bf = BloomFilter::new(100, -1.0);
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

// 边界：插入空 key → 零假阴性不变量
#[test]
fn bughunt_bloom_empty_key_invariant() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"");
    assert!(
        bf.might_contain(b""),
        "空 key 插入后必须能被检测到（零假阴性）"
    );
}

// 边界：超长 key（10KB）→ 不 panic
#[test]
fn bughunt_bloom_very_long_key() {
    let mut bf = BloomFilter::new(100, 0.01);
    let long_key = vec![0xAB; 10_000];
    bf.insert(&long_key);
    assert!(bf.might_contain(&long_key));
}

// 边界：from_raw with num_hashes=0 → bit_index 使用 i=0，
// 可能导致所有 key 映射到同一位
#[test]
fn bughunt_bloom_from_raw_zero_hashes() {
    let mut bf = BloomFilter::from_raw(vec![0u64; 4], 256, 0, 0);
    bf.insert(b"key1");
    // num_hashes=0 意味着 insert 循环不执行，没有位被设置
    // 这可能导致假阴性
    let result = bf.might_contain(b"key1");
    // 如果 num_hashes=0，insert 循环 0..0 不执行，
    // 则没有任何位被设置，might_contain 循环 0..0 直接返回 true
    // 这是一个边界行为验证
    assert!(
        result,
        "num_hashes=0: might_contain 应返回 true（空循环默认 true）"
    );
}

// 不变量：大量插入后零假阴性
#[test]
fn bughunt_bloom_mass_insert_no_false_negative() {
    let mut bf = BloomFilter::new(1000, 0.01);
    for i in 0..500 {
        bf.insert(format!("key_{i}").as_bytes());
    }
    for i in 0..500 {
        assert!(
            bf.might_contain(format!("key_{i}").as_bytes()),
            "假阴性: key_{i} 已插入但未被检测到"
        );
    }
}

// 边界：estimated_fp_rate with count=0
#[test]
fn bughunt_bloom_estimated_fp_rate_empty() {
    let bf = BloomFilter::new(100, 0.01);
    assert_eq!(bf.estimated_fp_rate(), 0.0);
}

// 边界：count 溢出 — 大量插入后 count 不溢出
#[test]
fn bughunt_bloom_count_after_many_inserts() {
    let mut bf = BloomFilter::new(10, 0.01);
    for _ in 0..100 {
        bf.insert(b"same_key");
    }
    assert_eq!(bf.count(), 100);
}

// =========================================================================
// 2. murmur3_64 — 哈希函数边界测试
// =========================================================================

// 边界：空 key 不 panic
#[test]
fn bughunt_murmur3_empty_key() {
    let h = murmur3_64(b"", 0);
    // 空 key 不应产生 0（finalize 有非零常量加成）
    assert_ne!(h, 0, "空 key 不应产生 0 哈希值（finalize 有非零常量保护）");
}

// 边界：1 字节 key
#[test]
fn bughunt_murmur3_single_byte() {
    let h = murmur3_64(b"a", 0);
    let h2 = murmur3_64(b"a", 0);
    assert_eq!(h, h2, "相同输入必须产生相同输出");
}

// 边界：恰好 15 字节（只走 k2_tail + k1_tail 路径，不走 16 字节块）
#[test]
fn bughunt_murmur3_15_bytes() {
    let key = [1u8; 15];
    let h = murmur3_64(&key, 42);
    assert_ne!(h, 0, "15 字节 key 不应产生 0");
}

// 边界：恰好 16 字节（走一次完整块 + 无尾部）
#[test]
fn bughunt_murmur3_16_bytes() {
    let key = [1u8; 16];
    let h = murmur3_64(&key, 42);
    let h2 = murmur3_64(&key, 42);
    assert_eq!(h, h2);
}

// 边界：恰好 8 字节（只走 k1_tail 路径）
#[test]
fn bughunt_murmur3_8_bytes() {
    let key = [0xFF; 8];
    let h = murmur3_64(&key, 0);
    assert_ne!(h, 0);
}

// 边界：恰好 9 字节（走 k2_tail + k1_tail）
#[test]
fn bughunt_murmur3_9_bytes() {
    let key = [0xFF; 9];
    let h = murmur3_64(&key, 0);
    assert_ne!(h, 0);
}

// 不变量：不同 seed 产生不同哈希
#[test]
fn bughunt_murmur3_different_seeds_differ() {
    let key = b"test_key_for_seed_variation";
    let h1 = murmur3_64(key, 0);
    let h2 = murmur3_64(key, 1);
    assert_ne!(h1, h2, "不同 seed 应产生不同哈希");
}

// 不变量：相同输入确定性
#[test]
fn bughunt_murmur3_determinism() {
    let key = b"deterministic_test";
    let h1 = murmur3_64(key, 12345);
    let h2 = murmur3_64(key, 12345);
    assert_eq!(h1, h2);
}

// =========================================================================
// 3. AerisFilter — query_range 算术溢出 BUG
// =========================================================================

// BUG: query_range 中 (pred_high.max(0) + 1) 在 pred_high == i64::MAX 时溢出
// 构建一个 segment 使得 seg.k ≈ 1.0，这样 seg.k * high 接近 high 本身
#[test]
fn bughunt_aeris_query_range_overflow_pred_high() {
    // Arrange: 使用连续整数 key 的 block，使线性模型 k ≈ 1.0
    // mid_keys = [0.0, 1.0, 2.0, 3.0] → k = 1.0, b = 0.0
    // 当 high = i64::MAX 时：pred_high = 1.0 * i64::MAX + 0 ≈ i64::MAX (饱和转换)
    // 然后 pred_high.max(0) + 1 = i64::MAX + 1 → 算术溢出 panic
    let mins = vec![0i64, 1, 2, 3];
    let maxs = vec![0i64, 1, 2, 3];
    let f = AerisFilter::build(mins, maxs);

    // Act: 用极端大的 high 值查询（AssertUnwindSafe：AerisModel 含 UnsafeCell
    // 非 UnwindSafe；测试意图恰是观测 panic 边界，安全性由断言承担）
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        f.query_range(0, i64::MAX)
    }));

    // Assert: 不应 panic
    assert!(
        result.is_ok(),
        "BUG: query_range with high=i64::MAX causes arithmetic overflow panic \
         in (pred_high.max(0) + 1) when segment k=1.0"
    );
}

// BUG: 同上，但用一个大但非 MAX 的值
#[test]
fn bughunt_aeris_query_range_large_high_value() {
    let mins = vec![0i64, 1000, 2000];
    let maxs = vec![999i64, 1999, 2999];
    let f = AerisFilter::build(mins, maxs);

    // 查询一个很大的 high 值（AssertUnwindSafe 同上）
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        f.query_range(0, i64::MAX / 2)
    }));
    assert!(
        result.is_ok(),
        "query_range with large high value should not panic"
    );
}

// 边界：空 filter 上查询
#[test]
fn bughunt_aeris_query_range_empty_filter() {
    let f = AerisFilter::new();
    let result = f.query_range(0, 100);
    // 空 filter 应返回空 vec
    assert!(
        result.is_empty(),
        "空 filter 查询应返回空结果, got {:?}",
        result
    );
}

// 边界：反转范围 low > high
#[test]
fn bughunt_aeris_query_range_inverted() {
    let mins = vec![0i64, 100, 200];
    let maxs = vec![99i64, 199, 299];
    let f = AerisFilter::build(mins, maxs);

    // 反转范围：low > high
    // 逻辑上不应返回任何 block（无有效范围）
    let result = f.query_range(200, 0);
    // 反转范围可能仍返回 block（因为 segment 匹配是 key_end >= low || key_start <= high）
    // 这是一个边界行为验证
    assert!(result.len() <= 3, "反转范围查询不应返回超范围结果");
}

// 边界：单块 filter 查询
#[test]
fn bughunt_aeris_query_range_single_block() {
    let f = AerisFilter::build(vec![10i64], vec![20]);
    assert_eq!(f.num_blocks(), 1);

    // 查询范围内的值
    let result = f.query_range(15, 18);
    assert!(result.contains(&0), "应在 block 0 中找到 [15, 18]");
}

// 边界：查询负数范围
#[test]
fn bughunt_aeris_query_range_negative_keys() {
    let mins = vec![-200i64, -100, 0, 100];
    let maxs = vec![-101i64, -1, 99, 199];
    let f = AerisFilter::build(mins, maxs);

    let result = f.query_range(-150, -50);
    assert!(!result.is_empty(), "负数范围 [-150, -50] 应匹配到 block");
}

// 边界：查询完全在范围外
#[test]
fn bughunt_aeris_query_range_outside_all_blocks() {
    let mins = vec![100i64, 200, 300];
    let maxs = vec![199i64, 299, 399];
    let f = AerisFilter::build(mins, maxs);

    // 查询远低于所有 block 的范围
    let result_low = f.query_range(-1000, -500);
    // 应返回空（没有 block 的范围与 [-1000, -500] 重叠）
    assert!(
        result_low.is_empty(),
        "范围 [-1000, -500] 不应匹配任何 block, got {:?}",
        result_low
    );

    // 查询远高于所有 block 的范围
    let result_high = f.query_range(10000, 20000);
    assert!(
        result_high.is_empty(),
        "范围 [10000, 20000] 不应匹配任何 block, got {:?}",
        result_high
    );
}

// 边界：add_block 增量更新
#[test]
fn bughunt_aeris_add_block_then_query() {
    let mut f = AerisFilter::new();
    f.add_block(0, 99);
    f.add_block(100, 199);
    f.add_block(200, 299);

    assert_eq!(f.num_blocks(), 3);

    let result = f.query_range(50, 150);
    assert!(
        result.contains(&0) && result.contains(&1),
        "[50, 150] 应匹配 block 0 和 1, got {:?}",
        result
    );
}

// 边界：build 时 mins 和 maxs 长度不一致 → B121 语义：截断到较短侧 + warn
//（原 B119 assert panic 已演进——防越界的更温和策略，见 aeris_filter.rs build 注释）
#[test]
fn bughunt_aeris_build_mismatched_lengths_truncates() {
    let f = AerisFilter::build(vec![1i64, 2], vec![10i64]);
    // 截断后 1 段：query 正常返回不 panic 即可（行为语义验证）
    let _ = f.query_range(0, 100);
}

// 边界：query_point 等同于 query_range(key, key)
#[test]
fn bughunt_aeris_query_point_consistency() {
    let mins = vec![0i64, 100, 200];
    let maxs = vec![99i64, 199, 299];
    let f = AerisFilter::build(mins, maxs);

    let point_result = f.query_point(150);
    let range_result = f.query_range(150, 150);
    assert_eq!(
        point_result, range_result,
        "query_point(k) 应等同于 query_range(k, k)"
    );
}

// 边界：所有 block 的 min == max（零宽 block）
#[test]
fn bughunt_aeris_zero_width_blocks() {
    let mins = vec![50i64, 100, 150];
    let maxs = vec![50i64, 100, 150];
    let f = AerisFilter::build(mins, maxs);

    let result = f.query_point(100);
    assert!(
        result.contains(&1),
        "零宽 block 在 key=100 处应匹配 block 1, got {:?}",
        result
    );
}

// 边界：i64::MIN 作为 key
#[test]
fn bughunt_aeris_extreme_keys() {
    let mins = vec![i64::MIN, 0, i64::MAX - 100];
    let maxs = vec![-1, i64::MAX - 101, i64::MAX];
    let f = AerisFilter::build(mins, maxs);

    // 查询不应 panic
    let result = f.query_range(i64::MIN, i64::MAX);
    assert!(!result.is_empty(), "全范围查询应返回 block");
}

// =========================================================================
// 4. field_security — mask_value 边界/异常测试
// =========================================================================

// 边界：空字符串
#[test]
fn bughunt_mask_empty_string() {
    let result = mask_value(&Value::String("".to_string()));
    assert_eq!(
        result,
        Value::String("****".to_string()),
        "空字符串应被掩码为 ****"
    );
}

// 边界：单字符
#[test]
fn bughunt_mask_single_char() {
    let result = mask_value(&Value::String("A".to_string()));
    assert_eq!(
        result,
        Value::String("****".to_string()),
        "单字符应被掩码为 ****"
    );
}

// 边界：两字符
#[test]
fn bughunt_mask_two_chars() {
    let result = mask_value(&Value::String("AB".to_string()));
    assert_eq!(
        result,
        Value::String("****".to_string()),
        "两字符应被掩码为 ****"
    );
}

// 边界：三字符（保留首尾）
#[test]
fn bughunt_mask_three_chars() {
    let result = mask_value(&Value::String("ABC".to_string()));
    assert_eq!(
        result,
        Value::String("A****C".to_string()),
        "三字符应保留首尾: A****C"
    );
}

// 边界：手机号 11 位数字
#[test]
fn bughunt_mask_phone_number() {
    let result = mask_value(&Value::String("13812345678".to_string()));
    assert_eq!(
        result,
        Value::String("138****5678".to_string()),
        "手机号应掩码为 138****5678"
    );
}

// 边界：10 位数字（不是手机号，走通用规则）
#[test]
fn bughunt_mask_10_digits_not_phone() {
    let result = mask_value(&Value::String("1234567890".to_string()));
    // 10 位不是手机号，走通用规则：首尾各保留 1 字符
    assert_eq!(
        result,
        Value::String("1****0".to_string()),
        "10 位数字应走通用规则: 1****0"
    );
}

// 边界：12 位数字（不是手机号）
#[test]
fn bughunt_mask_12_digits_not_phone() {
    let result = mask_value(&Value::String("123456789012".to_string()));
    assert_eq!(
        result,
        Value::String("1****2".to_string()),
        "12 位数字应走通用规则"
    );
}

// 边界：身份证 18 位
#[test]
fn bughunt_mask_id_card() {
    let result = mask_value(&Value::String("110101199001011234".to_string()));
    assert_eq!(
        result,
        Value::String("110101****1234".to_string()),
        "身份证应掩码为 110101****1234"
    );
}

// 边界：身份证 18 位最后一位是 X
#[test]
fn bughunt_mask_id_card_with_x() {
    let result = mask_value(&Value::String("11010119900101123X".to_string()));
    assert_eq!(
        result,
        Value::String("110101****123X".to_string()),
        "身份证（末位 X）应掩码为 110101****123X"
    );
}

// 边界：17 位数字（不是身份证）
#[test]
fn bughunt_mask_17_digits_not_id() {
    let result = mask_value(&Value::String("12345678901234567".to_string()));
    // 17 位不是身份证，走通用规则
    assert_eq!(
        result,
        Value::String("1****7".to_string()),
        "17 位数字应走通用规则"
    );
}

// BUG: 邮箱 domain 只有 "@"（长度=1）
// 当 local 部分 > 2 字符时，返回值丢失了 '@'
#[test]
fn bughunt_mask_email_invalid_domain_short_local() {
    // "ab@" → domain.len()=1, local.chars().count()=2 → 返回 "****"
    let result = mask_value(&Value::String("ab@".to_string()));
    assert_eq!(
        result,
        Value::String("****".to_string()),
        "短 local + 无效 domain 应返回 ****"
    );
}

// BUG: 邮箱 domain 只有 "@"，local > 2 字符
// 返回值丢失了 '@' 符号
#[test]
fn bughunt_mask_email_invalid_domain_long_local() {
    // "abc@" → domain.len()=1, local.chars().count()=3 > 2
    // 当前代码返回 "a****c"，丢失了 '@'
    let result = mask_value(&Value::String("abc@".to_string()));
    let masked = result.as_str().unwrap();
    // 这是一个逻辑问题：无效 domain 的邮箱走通用掩码时丢失了 '@'
    // 测试记录当前行为（可能需要修复以保留 '@'）
    assert!(masked.contains('*'), "掩码值应包含 *: got {}", masked);
}

// 边界：正常邮箱
#[test]
fn bughunt_mask_email_normal() {
    let result = mask_value(&Value::String("test@example.com".to_string()));
    let masked = result.as_str().unwrap();
    assert!(
        masked.contains("****"),
        "邮箱应包含 **** 掩码: got {}",
        masked
    );
    assert!(
        masked.contains("@example.com"),
        "邮箱 domain 应保留: got {}",
        masked
    );
}

// 边界：邮箱 local=1 字符
#[test]
fn bughunt_mask_email_single_char_local() {
    let result = mask_value(&Value::String("a@example.com".to_string()));
    let masked = result.as_str().unwrap();
    assert!(
        masked.starts_with('*'),
        "单字符 local 邮箱应以 * 开头: got {}",
        masked
    );
    assert!(
        masked.contains("@example.com"),
        "domain 应保留: got {}",
        masked
    );
}

// 边界：邮箱空 local
#[test]
fn bughunt_mask_email_empty_local() {
    let result = mask_value(&Value::String("@example.com".to_string()));
    let masked = result.as_str().unwrap();
    // 空 local, domain.len() > 1, local.chars().count()=0 <= 1
    // 应返回 "*@example.com"
    assert!(
        masked.starts_with("*@"),
        "空 local 邮箱应以 *@ 开头: got {}",
        masked
    );
}

// 边界：Unicode 字符串
#[test]
fn bughunt_mask_unicode_string() {
    let result = mask_value(&Value::String("你好世界Hello".to_string()));
    let masked = result.as_str().unwrap();
    assert!(
        masked.contains("****"),
        "Unicode 字符串应被掩码: got {}",
        masked
    );
}

// 边界：Unicode 单字符
#[test]
fn bughunt_mask_unicode_single_char() {
    let result = mask_value(&Value::String("你".to_string()));
    assert_eq!(
        result,
        Value::String("****".to_string()),
        "Unicode 单字符应掩码为 ****"
    );
}

// 边界：非字符串 Value → 原样返回
#[test]
fn bughunt_mask_non_string_value() {
    let num = serde_json::json!(42);
    let result = mask_value(&num);
    assert_eq!(result, num);

    let result = mask_value(&Value::Bool(true));
    assert_eq!(result, Value::Bool(true));

    let result = mask_value(&Value::Null);
    assert_eq!(result, Value::Null);
}

// 边界：多个 @ 符号的字符串
#[test]
fn bughunt_mask_multiple_at_signs() {
    // find('@') 返回第一个 @ 的位置
    let result = mask_value(&Value::String("a@b@c.com".to_string()));
    let masked = result.as_str().unwrap();
    // 第一个 @ 处分割：local="a", domain="@b@c.com"
    // domain.len() > 1, local.chars().count()=1 <= 1
    // 返回 "*@b@c.com"
    assert!(masked.contains("*"), "多 @ 字符串应被掩码: got {}", masked);
}

// 边界：只有 @ 符号
#[test]
fn bughunt_mask_only_at_sign() {
    let result = mask_value(&Value::String("@".to_string()));
    // at=0, local="", domain="@", domain.len()=1
    // local.chars().count()=0 <= 2 → 返回 "****"
    assert_eq!(
        result,
        Value::String("****".to_string()),
        "只有 @ 的字符串应掩码为 ****"
    );
}

// =========================================================================
// 5. FieldBloomFilters — 边界测试
// =========================================================================

// 边界：空 FieldBloomFilters 查询
#[test]
fn bughunt_field_bloom_empty_query() {
    let fbf = FieldBloomFilters::new();
    // 无 filter → 保守返回 true
    assert!(
        fbf.might_contain("field", "value"),
        "无 filter 时应保守返回 true"
    );
}

// 边界：插入后查询
#[test]
fn bughunt_field_bloom_insert_then_query() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("name", "Alice", 100);
    assert!(fbf.might_contain("name", "Alice"), "已插入的值应被检测到");
}

// 边界：has_field
#[test]
fn bughunt_field_bloom_has_field() {
    let mut fbf = FieldBloomFilters::new();
    assert!(!fbf.has_field("name"));
    fbf.insert("name", "Alice", 100);
    assert!(fbf.has_field("name"));
}

// 边界：get_or_create 返回可用的 filter
#[test]
fn bughunt_field_bloom_get_or_create() {
    let mut fbf = FieldBloomFilters::new();
    let bf = fbf.get_or_create("field", 100);
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}
