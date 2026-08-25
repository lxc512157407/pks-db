//! pks_codec 覆盖率驱动集成测试
//!
//! 覆盖目标：`src/storage/binary_codec/pks_codec.rs`
//!   - `serialize<T: Serialize>(value) -> PksResult<Vec<u8>>`
//!   - `deserialize<T: DeserializeOwned>(bytes) -> PksResult<T>`
//!   - `deserialize_from_cursor<T>(bytes) -> PksResult<(T, usize)>`（流式，返回消费字节数）
//!
//! 维度：往返恒等（多类型）/ 流式消费字节数（精确无尾、含尾部多余字节）/ 错误路径（空字节、截断、非法 UTF-8）/ proptest 不变量。
//! 对标铁律 1（二进制优先）+ 铁律 16/17。

use std::error::Error;

use proptest::prelude::*;

use pks_db::storage::binary_codec::{deserialize, deserialize_from_cursor, serialize};

// ════════════════════════════════════════════════════════════════
// 往返恒等（deserialize(serialize(x)) == x）—— 多类型
// ════════════════════════════════════════════════════════════════

/// i64 往返恒等
#[test]
fn roundtrip_i64_preserves_value() -> Result<(), Box<dyn Error>> {
    let original: i64 = -123_456_789_012;

    let bytes = serialize(&original)?;
    let restored: i64 = deserialize(&bytes)?;

    assert_eq!(restored, original);
    Ok(())
}

/// u64 往返恒等
#[test]
fn roundtrip_u64_preserves_value() -> Result<(), Box<dyn Error>> {
    let original: u64 = u64::MAX;

    let bytes = serialize(&original)?;
    let restored: u64 = deserialize(&bytes)?;

    assert_eq!(restored, original);
    Ok(())
}

/// f64 往返恒等（含小数与负数）
#[test]
fn roundtrip_f64_preserves_value() -> Result<(), Box<dyn Error>> {
    let original: f64 = -std::f64::consts::E;

    let bytes = serialize(&original)?;
    let restored: f64 = deserialize(&bytes)?;

    assert_eq!(restored, original);
    Ok(())
}

/// String 往返恒等（含中文/emoji）
#[test]
fn roundtrip_string_preserves_unicode() -> Result<(), Box<dyn Error>> {
    let original: String = "你好🌍pks-db".into();

    let bytes = serialize(&original)?;
    let restored: String = deserialize(&bytes)?;

    assert_eq!(restored, original);
    Ok(())
}

/// Vec<u8> 往返恒等
#[test]
fn roundtrip_byte_vec_preserves_content() -> Result<(), Box<dyn Error>> {
    let original: Vec<u8> = vec![0x00, 0xFF, 0x7F, 0x80, 0x01];

    let bytes = serialize(&original)?;
    let restored: Vec<u8> = deserialize(&bytes)?;

    assert_eq!(restored, original);
    Ok(())
}

/// 复合类型 (i64, String, Vec<u8>) 往返恒等
#[test]
fn roundtrip_tuple_preserves_all_fields() -> Result<(), Box<dyn Error>> {
    let original: (i64, String, Vec<u8>) = (42, "hello".into(), vec![1, 2, 3]);

    let bytes = serialize(&original)?;
    let restored: (i64, String, Vec<u8>) = deserialize(&bytes)?;

    assert_eq!(restored, original);
    Ok(())
}

/// Option<i64> 往返：Some 与 None 均保留
#[test]
fn roundtrip_option_preserves_some_and_none() -> Result<(), Box<dyn Error>> {
    for original in [Some(99i64), None] {
        let bytes = serialize(&original)?;
        let restored: Option<i64> = deserialize(&bytes)?;
        assert_eq!(restored, original);
    }
    Ok(())
}

/// bool 往返恒等
#[test]
fn roundtrip_bool_preserves_both() -> Result<(), Box<dyn Error>> {
    for original in [true, false] {
        let bytes = serialize(&original)?;
        let restored: bool = deserialize(&bytes)?;
        assert_eq!(restored, original);
    }
    Ok(())
}

// ════════════════════════════════════════════════════════════════
// deserialize_from_cursor —— 流式消费字节数
// ════════════════════════════════════════════════════════════════

/// 无尾字节：consumed == 序列化长度，且能完整还原
#[test]
fn cursor_consumes_exact_bytes_with_no_trailing() -> Result<(), Box<dyn Error>> {
    let original: i64 = 777;
    let bytes = serialize(&original)?;

    let (restored, consumed) = deserialize_from_cursor::<i64>(&bytes)?;

    assert_eq!(restored, original);
    assert_eq!(consumed, bytes.len(), "无尾部时 consumed 应等于序列化总长");
    Ok(())
}

/// 含尾部多余字节：consumed == 首个值的序列化长度，尾部被忽略
#[test]
fn cursor_consumes_only_first_value_with_trailing() -> Result<(), Box<dyn Error>> {
    let first: i64 = 111;
    let mut bytes = serialize(&first)?;
    let single_len = bytes.len();
    bytes.extend_from_slice(&[0xAA, 0xBB, 0xCC]); // 追加无关注键字节

    let (restored, consumed) = deserialize_from_cursor::<i64>(&bytes)?;

    assert_eq!(restored, first);
    assert_eq!(consumed, single_len, "consumed 应仅含首个值，不含尾部");
    Ok(())
}

/// 流式连续读取两个值：两次 consumed 之和等于总长
#[test]
fn cursor_reads_two_values_sequentially() -> Result<(), Box<dyn Error>> {
    let a: i64 = 10;
    let b: String = "second".into();
    let mut bytes = serialize(&a)?;
    bytes.extend_from_slice(&serialize(&b)?);
    let total = bytes.len();

    let (ra, ca) = deserialize_from_cursor::<i64>(&bytes)?;
    let (rb, cb) = deserialize_from_cursor::<String>(&bytes[ca..])?;

    assert_eq!(ra, a);
    assert_eq!(rb, b);
    assert_eq!(ca + cb, total, "两次消费字节数之和应等于总长");
    Ok(())
}

// ════════════════════════════════════════════════════════════════
// 错误路径（map_err(PksError::from) 分支）
// ════════════════════════════════════════════════════════════════

/// deserialize 空字节 → Err（i64 至少需 1 字节）
#[test]
fn deserialize_empty_bytes_is_error() {
    let result = deserialize::<i64>(&[]);

    assert!(result.is_err(), "空字节反序列化 i64 必须报错");
}

/// deserialize 截断字节 → Err
#[test]
fn deserialize_truncated_bytes_is_error() {
    let bytes = serialize(&123_456_789i64).expect("serialize");
    // 截断到最后 1 字节（原 varint 不完整）
    let truncated = &bytes[..bytes.len().saturating_sub(2)];

    let result = deserialize::<i64>(truncated);

    assert!(result.is_err(), "截断字节必须报错");
}

/// deserialize 非法 UTF-8 当 String → Err
#[test]
fn deserialize_invalid_utf8_string_is_error() {
    // 构造：长度=3（合法 varint）+ 非法 UTF-8 字节 0xFF 0xFE 0xFD
    let bad: Vec<u8> = vec![3, 0xFF, 0xFE, 0xFD];

    let result = deserialize::<String>(&bad);

    assert!(result.is_err(), "非法 UTF-8 字符串必须报错");
}

/// deserialize_from_cursor 空字节 → Err
#[test]
fn cursor_empty_bytes_is_error() {
    let result = deserialize_from_cursor::<i64>(&[]);

    assert!(result.is_err(), "空字节流式读取必须报错");
}

/// deserialize_from_cursor 截断字节 → Err（consumed 不应被计算）
#[test]
fn cursor_truncated_bytes_is_error() {
    let bytes = serialize(&999_999i64).expect("serialize");
    let truncated = &bytes[..1];

    let result = deserialize_from_cursor::<i64>(truncated);

    assert!(result.is_err());
}

// ════════════════════════════════════════════════════════════════
// proptest —— 不变量验证
// ════════════════════════════════════════════════════════════════

/// 不变量：i64 serialize→deserialize 往返恒等
#[test]
fn proptest_i64_roundtrip_identity() {
    proptest!(|(v in any::<i64>())| {
        let bytes = serialize(&v).expect("serialize i64 不应失败");
        let restored: i64 = deserialize(&bytes).expect("deserialize i64 不应失败");
        prop_assert_eq!(restored, v);
    });
}

/// 不变量：String serialize→deserialize 往返恒等（任意 unicode）
#[test]
fn proptest_string_roundtrip_identity() {
    proptest!(|(v in ".*")| {
        let bytes = serialize(&v).expect("serialize String 不应失败");
        let restored: String = deserialize(&bytes).expect("deserialize String 不应失败");
        prop_assert_eq!(restored, v);
    });
}

/// 不变量：Vec<u64> serialize→deserialize 往返恒等
#[test]
fn proptest_vec_roundtrip_identity() {
    proptest!(|(v in proptest::collection::vec(any::<u64>(), 0..100))| {
        let bytes = serialize(&v).expect("serialize Vec 不应失败");
        let restored: Vec<u64> = deserialize(&bytes).expect("deserialize Vec 不应失败");
        prop_assert_eq!(restored, v);
    });
}

/// 不变量：deserialize_from_cursor 的 consumed 恒等于 serialize 的字节数（无尾）
#[test]
fn proptest_cursor_consumed_equals_serialized_len() {
    proptest!(|(v in any::<i64>())| {
        let bytes = serialize(&v).expect("serialize");
        let (_, consumed) = deserialize_from_cursor::<i64>(&bytes).expect("cursor");
        prop_assert_eq!(consumed, bytes.len());
    });
}

/// 不变量：追加任意尾部字节不改变首个值的还原与 consumed
#[test]
fn proptest_cursor_ignores_trailing_bytes() {
    proptest!(|(v in any::<i64>(), tail in proptest::collection::vec(0u8..=255, 0..50))| {
        let mut bytes = serialize(&v).expect("serialize");
        let single_len = bytes.len();
        bytes.extend_from_slice(&tail);

        let (restored, consumed) = deserialize_from_cursor::<i64>(&bytes).expect("cursor");
        prop_assert_eq!(restored, v);
        prop_assert_eq!(consumed, single_len, "尾部字节不应影响 consumed");
    });
}

// ════════════════════════════════════════════════════════════════
// 边界值补充
// ════════════════════════════════════════════════════════════════

/// 空字符串往返恒等
#[test]
fn roundtrip_empty_string_preserves_length() -> Result<(), Box<dyn Error>> {
    let original: String = String::new();

    let bytes = serialize(&original)?;
    let restored: String = deserialize(&bytes)?;

    assert_eq!(restored, original);
    assert_ne!(
        bytes.len(),
        0,
        "空字符串序列化后也应有长度信息（至少 1 字节 varint）"
    );
    Ok(())
}

/// 空 Vec<u8> 往返恒等
#[test]
fn roundtrip_empty_vec_preserves_length() -> Result<(), Box<dyn Error>> {
    let original: Vec<u8> = Vec::new();

    let bytes = serialize(&original)?;
    let restored: Vec<u8> = deserialize(&bytes)?;

    assert_eq!(restored, original);
    Ok(())
}

/// f64 特殊值往返（NaN / +Inf / -Inf / +0.0 / -0.0）
#[test]
fn roundtrip_f64_special_values() -> Result<(), Box<dyn Error>> {
    for original in [
        0.0f64,
        -0.0f64,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
        f64::MIN,
    ] {
        let bytes = serialize(&original)?;
        let restored: f64 = deserialize(&bytes)?;
        assert!(
            original.total_cmp(&restored) == std::cmp::Ordering::Equal,
            "f64 特殊值 {original} 往返后应为 {original}，实为 {restored}"
        );
    }
    Ok(())
}

/// f64 NaN 往返：NaN 不等于自身但位模式一致
#[test]
fn roundtrip_f64_nan_preserves_bit_pattern() -> Result<(), Box<dyn Error>> {
    let original: f64 = f64::NAN;

    let bytes = serialize(&original)?;
    let restored: f64 = deserialize(&bytes)?;

    assert!(restored.is_nan(), "NaN 往返后仍应是 NaN");
    assert_eq!(
        original.to_bits(),
        restored.to_bits(),
        "NaN 的位模式应完全一致"
    );
    Ok(())
}

/// 大 Vec<u8> 往返（10KB 随机数据）
#[test]
fn roundtrip_large_vec_preserves_content() -> Result<(), Box<dyn Error>> {
    let original: Vec<u8> = (0..10_000u32)
        .map(|i| ((i.wrapping_mul(1103515245).wrapping_add(12345)) & 0xFF) as u8)
        .collect();

    let bytes = serialize(&original)?;
    let restored: Vec<u8> = deserialize(&bytes)?;

    assert_eq!(restored, original);
    // 验证长度：postcard varint 编码，10KB 数据应接近 10KB
    assert!(
        bytes.len() >= 10_000 && bytes.len() <= 10_010,
        "序列化后长度应在 10000-10010 范围内，实为 {}",
        bytes.len()
    );
    Ok(())
}

/// deserialize 类型不匹配：序列化 i64，用 String 反序列化 → Err
#[test]
fn deserialize_type_mismatch_is_error() {
    let bytes = serialize(&42i64).expect("serialize i64");

    let result = deserialize::<String>(&bytes);

    assert!(result.is_err(), "类型不匹配（i64→String）必须报错");
}

/// deserialize 配合尾部截断：cursor 读取首值后剩余字节可继续使用
/// postcard::from_bytes 默认忽略尾部，与 bincode 不同（设计如此）
#[test]
fn deserialize_ignores_trailing_bytes_in_from_bytes() -> Result<(), Box<dyn Error>> {
    let mut bytes = serialize(&42i64).expect("serialize");
    bytes.push(0xFF);

    // postcard::from_bytes 不检查尾部（设计如此），可正常还原首值
    let restored: i64 = deserialize(&bytes)?;

    assert_eq!(restored, 42, "postcard::from_bytes 忽略尾部字节，还原首值");
    Ok(())
}

/// deserialize_from_cursor 截断 varint（仅含长度前缀的高位字节）
#[test]
fn cursor_truncated_varint_is_error() {
    // 构造一个需要多字节 varint 的值（如 > 127），但只给前 1 字节作为截断
    let original: Vec<u8> = vec![0u8; 200]; // varint 长度需要 ≥2 字节
    let bytes = serialize(&original).expect("serialize");
    let truncated = &bytes[..1]; // 取 varint 首字节

    let result = deserialize_from_cursor::<Vec<u8>>(truncated);

    assert!(result.is_err(), "截断的 varint 长度前缀必须报错");
}

/// 连续读取三个值（i64 + f64 + String）
#[test]
fn cursor_reads_three_mixed_values_sequentially() -> Result<(), Box<dyn Error>> {
    let a: i64 = -42;
    let b: f64 = std::f64::consts::PI;
    let c: String = "三号值".into();
    let mut bytes = serialize(&a)?;
    bytes.extend_from_slice(&serialize(&b)?);
    bytes.extend_from_slice(&serialize(&c)?);
    let total = bytes.len();

    let (ra, ca) = deserialize_from_cursor::<i64>(&bytes)?;
    let (rb, cb) = deserialize_from_cursor::<f64>(&bytes[ca..])?;
    let (rc, cc) = deserialize_from_cursor::<String>(&bytes[ca + cb..])?;

    assert_eq!(ra, a);
    assert_eq!(rb, b);
    assert_eq!(rc, c);
    assert_eq!(ca + cb + cc, total, "三次消费字节数之和应等于总长");
    Ok(())
}
