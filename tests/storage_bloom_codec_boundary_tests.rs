//! BloomFilter 与 pks_codec 边界值集成测试（铁律 16/17）。
//!
//! 覆盖两个模块的边界条件：
//! - BloomFilter：极小/极大 expected_items、fp_rate clamp 上下界、from_raw 安全回退、
//!   零假阴性不变量、serde 往返。
//! - pks_codec：基本类型往返、空值边界、u64 极值、非法输入错误路径、流式游标消费。

use serde::{Deserialize, Serialize};

use pks_db::storage::binary_codec::pks_codec;
use pks_db::storage::bloom::BloomFilter;

// ===========================================================================
// BloomFilter 边界测试
// ===========================================================================

/// 最小 expected_items=1 不应 panic，且位数组至少 64 位（1 个 u64 word）。
#[test]
fn bloom_new_with_min_expected_item_has_at_least_64_bits() {
    // Arrange — 最小合法预期容量
    let n = 1u32;

    // Act
    let bf = BloomFilter::new(n, 0.01);

    // Assert — num_bits 下限为 64，防止空位数组导致除零
    assert!(
        bf.num_bits() >= 64,
        "num_bits 应 >= 64，实际为 {}",
        bf.num_bits()
    );
    assert!(bf.num_hashes() >= 1, "num_hashes 至少为 1");
    assert_eq!(bf.count(), 0, "新建过滤器 count 应为 0");
}

/// 最小 fp_rate=0.0001 边界：不 panic，位数组与哈希数合理。
#[test]
fn bloom_new_with_min_fp_rate_succeeds() {
    // Act
    let bf = BloomFilter::new(1000, 0.0001);

    // Assert
    assert!(bf.num_bits() >= 64, "num_bits 应 >= 64");
    assert!(
        bf.num_hashes() >= 1 && bf.num_hashes() <= 30,
        "num_hashes 应 clamp 到 [1, 30]"
    );
}

/// 最大 fp_rate=0.5 边界：不 panic。
#[test]
fn bloom_new_with_max_fp_rate_succeeds() {
    // Act
    let bf = BloomFilter::new(1000, 0.5);

    // Assert — 0.5 误判率下位数组最小但仍有 64 位下限
    assert!(bf.num_bits() >= 64, "num_bits 应 >= 64");
    assert!(
        bf.num_hashes() >= 1,
        "num_hashes 至少为 1（即使最大误判率）"
    );
}

/// 超小 fp_rate 被 clamp 到 0.0001：参数与显式 0.0001 一致。
#[test]
fn bloom_new_clamps_undersized_fp_rate_to_min() {
    // Arrange — 0.00001 低于下限，应被 clamp 到 0.0001
    let clamped = BloomFilter::new(1000, 0.00001);
    let reference = BloomFilter::new(1000, 0.0001);

    // Assert — clamp 后参数应与下限值完全一致
    assert_eq!(
        clamped.num_bits(),
        reference.num_bits(),
        "超小 fp_rate 应 clamp 到 0.0001，num_bits 应一致"
    );
    assert_eq!(
        clamped.num_hashes(),
        reference.num_hashes(),
        "超小 fp_rate 应 clamp 到 0.0001，num_hashes 应一致"
    );
}

/// 超大 fp_rate 被 clamp 到 0.5：参数与显式 0.5 一致。
#[test]
fn bloom_new_clamps_oversized_fp_rate_to_max() {
    // Arrange — 1.0 高于上限，应被 clamp 到 0.5
    let clamped = BloomFilter::new(1000, 1.0);
    let reference = BloomFilter::new(1000, 0.5);

    // Assert
    assert_eq!(
        clamped.num_bits(),
        reference.num_bits(),
        "超大 fp_rate 应 clamp 到 0.5，num_bits 应一致"
    );
    assert_eq!(
        clamped.num_hashes(),
        reference.num_hashes(),
        "超大 fp_rate 应 clamp 到 0.5，num_hashes 应一致"
    );
}

/// 大 expected_items 不 panic（使用 1_000_000 而非 u32::MAX，避免 512MiB 分配）。
#[test]
fn bloom_new_with_large_expected_items_does_not_panic() {
    // Arrange — u32::MAX 会使 num_bits 饱和到 u32::MAX，触发 ~512MiB 的 vec 分配，
    // 不适合纳入测试套件，故用 1_000_000 验证大输入路径不 panic。
    let large_n = 1_000_000u32;

    // Act
    let bf = BloomFilter::new(large_n, 0.01);

    // Assert — 大输入下位数组显著扩容且哈希数在合法范围
    assert!(
        bf.num_bits() > 64,
        "大容量应有更多位数，实际 {}",
        bf.num_bits()
    );
    assert!(
        bf.num_hashes() >= 1 && bf.num_hashes() <= 30,
        "num_hashes 应 clamp 到 [1, 30]"
    );
}

/// expected_items=0 被 max(1) 保护，不 panic。
#[test]
fn bloom_new_with_zero_expected_items_is_protected() {
    // Act — 0 会被 .max(1) 提升为 1
    let bf = BloomFilter::new(0, 0.01);

    // Assert — 与 new(1, 0.01) 行为一致
    assert!(
        bf.num_bits() >= 64,
        "expected_items=0 应被保护，num_bits 仍 >= 64"
    );
    assert_eq!(bf.count(), 0, "count 应为 0");
}

/// 已插入元素 must_contain 返回 true（零假阴性不变量）。
#[test]
fn bloom_might_contain_returns_true_for_inserted_key() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act
    bf.insert(b"apple");

    // Assert — 零假阴性：已插入必命中
    assert!(
        bf.might_contain(b"apple"),
        "已插入元素必须命中（零假阴性不变量）"
    );
    assert_eq!(bf.count(), 1, "count 应为 1");
}

/// 空过滤器（未插入任何元素）对所有键返回 false（确定性，所有位为 0）。
#[test]
fn bloom_might_contain_returns_false_for_empty_filter() {
    // Arrange — 未插入任何元素，所有位为 0
    let bf = BloomFilter::new(100, 0.01);

    // Act
    let result = bf.might_contain(b"ghost");

    // Assert — 空过滤器无位置位，必然返回 false
    assert!(
        !result,
        "空过滤器不应误报存在（所有位为 0）"
    );
}

/// 低误判率下未插入元素返回 false（假阳性概率趋近 0）。
#[test]
fn bloom_might_contain_returns_false_for_uninserted_key_at_low_fp() {
    // Arrange — fp_rate=0.0001 且仅 2 个元素，假阳性概率趋近 0
    let mut bf = BloomFilter::new(1000, 0.0001);
    bf.insert(b"alpha");
    bf.insert(b"beta");

    // Act
    let result = bf.might_contain(b"zeta_not_inserted");

    // Assert
    assert!(
        !result,
        "低误判率下未插入元素应返回 false"
    );
}

/// 插入空切片不 panic，且计数正常递增。
#[test]
fn bloom_insert_empty_slice_does_not_panic() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act
    bf.insert(b"");

    // Assert — 空键仍经过哈希，count 递增；空键自身应命中
    assert_eq!(bf.count(), 1, "空切片仍计为一次插入");
    assert!(
        bf.might_contain(b""),
        "已插入的空键应命中"
    );
}

/// 重复插入相同 key 时 count 累加（saturating_add）。
#[test]
fn bloom_insert_same_key_multiple_times_increments_count() {
    // Arrange
    let mut bf = BloomFilter::new(100, 0.01);

    // Act
    bf.insert(b"dup");
    bf.insert(b"dup");
    bf.insert(b"dup");

    // Assert — 每次插入 count +1（saturating_add）
    assert_eq!(bf.count(), 3, "重复插入应累加 count");
    assert!(
        bf.might_contain(b"dup"),
        "已插入元素应命中"
    );
}

/// from_raw 合法参数恢复：num_bits/num_hashes/count 按入参保留。
#[test]
fn bloom_from_raw_preserves_valid_params() {
    // Arrange — num_bits=100 需要 ceil(100/64)=2 个 u64 word
    let bits = vec![0u64; 2];

    // Act
    let bf = BloomFilter::from_raw(bits, 100, 4, 42);

    // Assert — from_raw 直接存储入参，不做重新计算
    assert_eq!(bf.num_bits(), 100, "num_bits 应保留入参");
    assert_eq!(bf.num_hashes(), 4, "num_hashes 应保留入参");
    assert_eq!(bf.count(), 42, "count 应保留入参");
}

/// from_raw(num_bits=0) 回退到 new(1, 0.01) 安全默认（#36 FIX 防除零）。
#[test]
fn bloom_from_raw_zero_num_bits_falls_back_to_safe_default() {
    // Arrange — num_bits=0 会导致 bit_index 的 % num_bits 除零 panic

    // Act
    let bf = BloomFilter::from_raw(vec![], 0, 0, 99);

    // Assert — 回退到 new(1, 0.01)：num_bits=64、count 重置为 0
    assert_eq!(
        bf.num_bits(),
        64,
        "num_bits=0 应回退到安全默认 64"
    );
    assert_eq!(bf.count(), 0, "回退后 count 应重置为 0");
}

/// from_raw(num_bits=0) 回退后 insert/might_contain 不除零 panic。
#[test]
fn bloom_from_raw_zero_num_bits_then_insert_does_not_panic() {
    // Arrange — 回退后的过滤器应可正常使用
    let mut bf = BloomFilter::from_raw(vec![], 0, 0, 99);

    // Act — 若未回退，bit_index 的 % 0 会除零 panic
    bf.insert(b"safe_key");

    // Assert
    assert!(
        bf.might_contain(b"safe_key"),
        "回退后插入的元素应命中"
    );
}

/// serde 往返（postcard）：num_bits/num_hashes/count 与查询行为保持一致。
#[test]
fn bloom_serde_roundtrip_preserves_fields_and_behavior() {
    // Arrange
    let mut original = BloomFilter::new(500, 0.01);
    original.insert(b"persist_me");
    original.insert(b"and_me");

    // Act
    let encoded = pks_codec::serialize(&original).expect("序列化失败");
    let decoded: BloomFilter = pks_codec::deserialize(&encoded).expect("反序列化失败");

    // Assert — 字段一致
    assert_eq!(
        decoded.num_bits(),
        original.num_bits(),
        "num_bits 往返应一致"
    );
    assert_eq!(
        decoded.num_hashes(),
        original.num_hashes(),
        "num_hashes 往返应一致"
    );
    assert_eq!(decoded.count(), original.count(), "count 往返应一致");
    // Assert — 行为一致：已插入元素仍命中
    assert!(
        decoded.might_contain(b"persist_me"),
        "往返后已插入元素应仍命中"
    );
    assert!(
        decoded.might_contain(b"and_me"),
        "往返后已插入元素应仍命中"
    );
}

// ===========================================================================
// pks_codec 边界测试
// ===========================================================================

/// 测试用嵌套结构，验证复合类型的往返一致性。
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct NestedPayload {
    id: u64,
    label: String,
    blob: Vec<u8>,
    nested: InnerPayload,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct InnerPayload {
    active: bool,
    score: f64,
}

/// String 往返保持一致（含中文与 emoji 多字节字符）。
#[test]
fn codec_roundtrip_preserves_string() {
    // Arrange
    let value = String::from("hello 世界 🦀");

    // Act
    let encoded = pks_codec::serialize(&value).expect("序列化失败");
    let decoded: String = pks_codec::deserialize(&encoded).expect("反序列化失败");

    // Assert
    assert_eq!(decoded, value, "String 往返应保持一致");
}

/// u64 往返保持一致。
#[test]
fn codec_roundtrip_preserves_u64() {
    // Arrange
    let value: u64 = 123_456_789_012_345;

    // Act
    let encoded = pks_codec::serialize(&value).expect("序列化失败");
    let decoded: u64 = pks_codec::deserialize(&encoded).expect("反序列化失败");

    // Assert
    assert_eq!(decoded, value, "u64 往返应保持一致");
}

/// Vec<u8> 往返保持一致。
#[test]
fn codec_roundtrip_preserves_vec_u8() {
    // Arrange
    let value: Vec<u8> = vec![0xDE, 0xAD, 0xBE, 0xEF];

    // Act
    let encoded = pks_codec::serialize(&value).expect("序列化失败");
    let decoded: Vec<u8> = pks_codec::deserialize(&encoded).expect("反序列化失败");

    // Assert
    assert_eq!(decoded, value, "Vec<u8> 往返应保持一致");
}

/// 嵌套结构往返保持一致。
#[test]
fn codec_roundtrip_preserves_nested_struct() {
    // Arrange
    let value = NestedPayload {
        id: 777,
        label: String::from("nested"),
        blob: vec![1, 2, 3],
        nested: InnerPayload {
            active: true,
            score: 3.14159,
        },
    };

    // Act
    let encoded = pks_codec::serialize(&value).expect("序列化失败");
    let decoded: NestedPayload = pks_codec::deserialize(&encoded).expect("反序列化失败");

    // Assert
    assert_eq!(decoded, value, "嵌套结构往返应保持一致");
}

/// 空字符串序列化不 panic，往返保持为空。
#[test]
fn codec_serialize_empty_string_succeeds() {
    // Arrange
    let empty = String::new();

    // Act
    let encoded = pks_codec::serialize(&empty).expect("空字符串序列化应成功");
    let decoded: String = pks_codec::deserialize(&encoded).expect("反序列化应成功");

    // Assert
    assert_eq!(decoded, "", "空字符串往返应保持为空");
}

/// 空 Vec 序列化不 panic，往返保持为空。
#[test]
fn codec_serialize_empty_vec_succeeds() {
    // Arrange
    let empty: Vec<u8> = Vec::new();

    // Act
    let encoded = pks_codec::serialize(&empty).expect("空 Vec 序列化应成功");
    let decoded: Vec<u8> = pks_codec::deserialize(&encoded).expect("反序列化应成功");

    // Assert
    assert!(decoded.is_empty(), "空 Vec 往返应保持为空");
}

/// u64::MAX 正确编码并往返。
#[test]
fn codec_roundtrip_u64_max() {
    // Act
    let encoded = pks_codec::serialize(&u64::MAX).expect("序列化失败");
    let decoded: u64 = pks_codec::deserialize(&encoded).expect("反序列化失败");

    // Assert
    assert_eq!(decoded, u64::MAX, "u64::MAX 往返应保持一致");
}

/// u64::MIN=0 正确编码并往返。
#[test]
fn codec_roundtrip_u64_min_zero() {
    // Act
    let encoded = pks_codec::serialize(&0u64).expect("序列化失败");
    let decoded: u64 = pks_codec::deserialize(&encoded).expect("反序列化失败");

    // Assert
    assert_eq!(decoded, 0, "u64::MIN 往返应为 0");
}

/// 空字节切片反序列化返回 Err。
#[test]
fn codec_deserialize_empty_bytes_returns_error() {
    // Act
    let result = pks_codec::deserialize::<u64>(&[]);

    // Assert
    assert!(result.is_err(), "空字节切片反序列化应返回 Err");
}

/// 非法字节（残缺 varint 续位）反序列化返回 Err。
#[test]
fn codec_deserialize_garbage_bytes_returns_error() {
    // Arrange — 0x80 高位置 1 表示 varint 续位，连续 4 个续位无终止字节
    let garbage = [0x80u8, 0x80, 0x80, 0x80];

    // Act
    let result = pks_codec::deserialize::<String>(&garbage);

    // Assert
    assert!(result.is_err(), "非法字节反序列化应返回 Err");
}

/// 游标反序列化合法数据返回 (value, consumed)，且 consumed <= 总长度。
#[test]
fn codec_deserialize_from_cursor_returns_value_and_consumed() {
    // Arrange
    let value: u64 = 42;
    let encoded = pks_codec::serialize(&value).expect("序列化失败");

    // Act
    let (decoded, consumed) =
        pks_codec::deserialize_from_cursor::<u64>(&encoded).expect("游标反序列化失败");

    // Assert — 值正确且消费字节数在合法范围
    assert_eq!(decoded, value, "游标反序列化值应正确");
    assert!(
        consumed <= encoded.len(),
        "消费字节数不应超过总长度"
    );
    assert!(consumed > 0, "应消费至少 1 字节");
}

/// 游标反序列化空切片返回 Err。
#[test]
fn codec_deserialize_from_cursor_empty_slice_returns_error() {
    // Act
    let result = pks_codec::deserialize_from_cursor::<u64>(&[]);

    // Assert
    assert!(result.is_err(), "空切片游标反序列化应返回 Err");
}

/// 多值串联：每次消费正确字节数，两次消费之和等于总长度。
#[test]
fn codec_deserialize_from_cursor_consumes_correct_bytes_for_multiple_values() {
    // Arrange — 序列化两个值并拼接
    let first: u32 = 1;
    let second = String::from("next");
    let mut buffer = pks_codec::serialize(&first).expect("序列化 first 失败");
    buffer.extend(pks_codec::serialize(&second).expect("序列化 second 失败"));

    // Act — 依次读取两个值
    let (decoded_first, consumed_first) =
        pks_codec::deserialize_from_cursor::<u32>(&buffer).expect("读取首个值失败");
    let (decoded_second, consumed_second) =
        pks_codec::deserialize_from_cursor::<String>(&buffer[consumed_first..])
            .expect("读取第二个值失败");

    // Assert — 每个值正确，消费字节数之和等于总长度
    assert_eq!(decoded_first, first, "首个值应正确");
    assert_eq!(decoded_second, second, "第二个值应正确");
    assert_eq!(
        consumed_first + consumed_second,
        buffer.len(),
        "串联值的消费字节数之和应等于总长度"
    );
}
