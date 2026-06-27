//! pax_compress::codec 列级序列化/反序列化覆盖测试
//!
//! 覆盖 `src/storage/pax_compress/codec.rs` 全部 pub API：
//!   - `serialize_column(&ColumnBlock) -> Vec<u8>`
//!   - `deserialize_column(&[u8]) -> io::Result<Vec<ColumnValue>>`
//!
//! 覆盖维度：
//!   1. 5 种 ColumnValue 变体的精确字节布局（Null/Int64/Float64/String/Bool）
//!   2. 5 变体 roundtrip 保真
//!   3. 空/混合/大字符串（>65535，验证 B77 u32 长度修复）边界
//!   4. 6 个错误路径（5 UnexpectedEof + 1 InvalidData unknown tag）
//!   5. 非法 UTF-8 的 from_utf8_lossy 路径
//!   6. proptest 不变量（Int64/Float64 位精确/String/混合列）

use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use pks_db::storage::pax_compress::{deserialize_column, serialize_column};
use proptest::prelude::*;
use std::io;

/// 构造仅含 data 字段的 ColumnBlock。
/// 原因：serialize_column/deserialize_column 只读写 data 字段，
/// null_bitmap/zone_map/encoding/row_count 对序列化结果无影响，
/// 故用最小默认值降低 fixture 噪声。
fn col(data: Vec<ColumnValue>) -> ColumnBlock {
    ColumnBlock {
        data,
        null_bitmap: Vec::new(),
        zone_map: None,
        encoding: Encoding::Plain,
        row_count: 0,
    }
}

// =============================================================================
// 一、序列化字节布局（精确断言，锁定二进制格式契约）
// =============================================================================

/// Null 变体序列化为单字节 0x00（tag only，无 payload）。
#[test]
fn serialize_null_emits_single_zero_byte() {
    let block = col(vec![ColumnValue::Null]);
    let buf = serialize_column(&block);
    assert_eq!(buf, vec![0x00]);
}

/// Int64 变体序列化为 [0x01][8 字节小端]。
/// 用 0x0102030405060708 验证字节序（LE 应为 08 在前）。
#[test]
fn serialize_int64_emits_tag_and_8_le_bytes() {
    let block = col(vec![ColumnValue::Int64(0x0102_0304_0506_0708)]);
    let buf = serialize_column(&block);
    assert_eq!(
        buf,
        vec![0x01, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]
    );
}

/// Float64 变体序列化为 [0x02][8 字节小端]。
/// 用 1.0f64（IEEE-754 位模式 0x3FF0_0000_0000_0000）锁定端序。
#[test]
fn serialize_float64_emits_tag_and_8_le_bytes() {
    let block = col(vec![ColumnValue::Float64(1.0)]);
    let buf = serialize_column(&block);
    assert_eq!(
        buf,
        vec![0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF0, 0x3F]
    );
}

/// String 变体序列化为 [0x03][u32 小端长度][UTF-8 字节]。
/// 验证 B77 修复：长度用 u32（4 字节）而非 u16，避免 >65535 截断。
#[test]
fn serialize_string_emits_tag_u32_le_len_and_utf8_bytes() {
    let block = col(vec![ColumnValue::String("AB".to_string())]);
    let buf = serialize_column(&block);
    // tag=0x03, len=2 as u32 LE = [02,00,00,00], 'A'=0x41, 'B'=0x42
    assert_eq!(buf, vec![0x03, 0x02, 0x00, 0x00, 0x00, 0x41, 0x42]);
}

/// Bool(true) 序列化为 [0x04][0x01]。
#[test]
fn serialize_bool_true_emits_tag_one() {
    let block = col(vec![ColumnValue::Bool(true)]);
    let buf = serialize_column(&block);
    assert_eq!(buf, vec![0x04, 0x01]);
}

/// Bool(false) 序列化为 [0x04][0x00]，验证 true/false 的 payload 区分。
#[test]
fn serialize_bool_false_emits_tag_zero() {
    let block = col(vec![ColumnValue::Bool(false)]);
    let buf = serialize_column(&block);
    assert_eq!(buf, vec![0x04, 0x00]);
}

/// 空 ColumnBlock 序列化为空 Vec。
/// 验证 with_capacity 估计（len*12）不影响空输入结果。
#[test]
fn serialize_empty_column_returns_empty_vec() {
    let block = col(vec![]);
    let buf = serialize_column(&block);
    assert!(buf.is_empty());
}

// =============================================================================
// 二、反序列化 roundtrip（保真断言）
// =============================================================================

/// Null roundtrip：序列化后反序列化应得到 Null，数量一致。
#[test]
fn roundtrip_null_preserves_value() {
    let block = col(vec![ColumnValue::Null]);
    let buf = serialize_column(&block);
    let result = deserialize_column(&buf).expect("Null 反序列化失败");
    assert_eq!(result.len(), 1);
    assert!(matches!(result[0], ColumnValue::Null));
}

/// Int64 roundtrip：覆盖 i64::MIN/-1/0/1/i64::MAX 五个边界值，全部保真。
#[test]
fn roundtrip_int64_preserves_boundary_values() {
    for v in [i64::MIN, -1, 0, 1, i64::MAX] {
        let block = col(vec![ColumnValue::Int64(v)]);
        let buf = serialize_column(&block);
        let result = deserialize_column(&buf).expect("Int64 反序列化失败");
        match &result[..] {
            [ColumnValue::Int64(got)] => assert_eq!(*got, v, "Int64 边界值未保真"),
            other => panic!("期望单 Int64({}), 实际 {:?}", v, other),
        }
    }
}

/// Float64 roundtrip：用 to_bits() 位精确比较，覆盖特殊值（±0/±∞/最小正规数）。
#[test]
fn roundtrip_float64_preserves_bit_pattern() {
    for v in [
        f64::NEG_INFINITY,
        -1.5,
        -0.0f64, // 负零：位模式 0x8000_0000_0000_0000，与 +0.0 不同
        0.0,
        f64::MIN_POSITIVE,
        1.0,
        f64::INFINITY,
    ] {
        let block = col(vec![ColumnValue::Float64(v)]);
        let buf = serialize_column(&block);
        let result = deserialize_column(&buf).expect("Float64 反序列化失败");
        match &result[..] {
            [ColumnValue::Float64(got)] => {
                assert_eq!(got.to_bits(), v.to_bits(), "Float64 位模式未保真")
            }
            other => panic!("期望单 Float64({}), 实际 {:?}", v, other),
        }
    }
}

/// String roundtrip：ASCII / 中文 / Emoji / 空串，验证 UTF-8 完整性。
#[test]
fn roundtrip_string_preserves_unicode_content() {
    for s in ["", "hello", "中文", "🎮🚀", "mixed混合✨"] {
        let block = col(vec![ColumnValue::String(s.to_string())]);
        let buf = serialize_column(&block);
        let result = deserialize_column(&buf).expect("String 反序列化失败");
        match &result[..] {
            [ColumnValue::String(got)] => assert_eq!(got, s, "String 内容未保真"),
            other => panic!("期望单 String({:?}), 实际 {:?}", s, other),
        }
    }
}

/// Bool(true) roundtrip：序列化→反序列化应得到 Bool(true)。
#[test]
fn roundtrip_bool_true_preserves_value() {
    let block = col(vec![ColumnValue::Bool(true)]);
    let buf = serialize_column(&block);
    let result = deserialize_column(&buf).expect("Bool(true) 反序列化失败");
    match &result[..] {
        [ColumnValue::Bool(got)] => assert!(*got, "Bool(true) 未保真"),
        other => panic!("期望单 Bool(true), 实际 {:?}", other),
    }
}

/// Bool(false) roundtrip：序列化→反序列化应得到 Bool(false)。
#[test]
fn roundtrip_bool_false_preserves_value() {
    let block = col(vec![ColumnValue::Bool(false)]);
    let buf = serialize_column(&block);
    let result = deserialize_column(&buf).expect("Bool(false) 反序列化失败");
    match &result[..] {
        [ColumnValue::Bool(got)] => assert!(!*got, "Bool(false) 未保真"),
        other => panic!("期望单 Bool(false), 实际 {:?}", other),
    }
}

/// 混合类型列 roundtrip：5 种变体交替排列，验证 pos 正确推进与类型保留。
#[test]
fn roundtrip_mixed_types_column_preserves_order_and_values() {
    let original = vec![
        ColumnValue::Int64(42),
        ColumnValue::Null,
        ColumnValue::String("x".to_string()),
        ColumnValue::Float64(3.14),
        ColumnValue::Bool(true),
        ColumnValue::Bool(false),
        ColumnValue::Int64(-7),
    ];
    let block = col(original.clone());
    let buf = serialize_column(&block);
    let result = deserialize_column(&buf).expect("混合列反序列化失败");
    assert_eq!(result.len(), original.len(), "混合列元素数量不一致");
    // 逐元素断言类型与值，确保顺序与内容完全一致
    assert!(matches!(result[0], ColumnValue::Int64(42)));
    assert!(matches!(result[1], ColumnValue::Null));
    assert!(matches!(&result[2], ColumnValue::String(s) if s == "x"));
    assert!(matches!(result[3], ColumnValue::Float64(v) if (v - 3.14).abs() < 1e-12));
    assert!(matches!(result[4], ColumnValue::Bool(true)));
    assert!(matches!(result[5], ColumnValue::Bool(false)));
    assert!(matches!(result[6], ColumnValue::Int64(-7)));
}

/// 大字符串（>65535 字节）roundtrip：验证 B77 u32 长度修复。
/// 若长度仍用 u16，此测试会因截断或长度不匹配而失败。
#[test]
fn roundtrip_large_string_over_65535_bytes() {
    // 70000 个 'A' = 70000 字节，超过 u16::MAX (65535)
    let big = "A".repeat(70_000);
    let block = col(vec![ColumnValue::String(big.clone())]);
    let buf = serialize_column(&block);
    // 头部应为 [0x03, 0x70 0x11 0x01 0x00, ...]（70000 = 0x00011170 LE）
    assert_eq!(buf.len(), 1 + 4 + 70_000, "大字符串总字节数与预期不符");
    assert_eq!(
        &buf[0..5],
        &[0x03, 0x70, 0x11, 0x01, 0x00],
        "u32 长度编码错误"
    );
    let result = deserialize_column(&buf).expect("大字符串反序列化失败");
    match &result[..] {
        [ColumnValue::String(got)] => {
            assert_eq!(got.len(), 70_000, "大字符串长度未保真");
            assert!(got.chars().all(|c| c == 'A'), "大字符串内容未保真");
        }
        other => panic!("期望单大 String, 实际 len={}", other.len()),
    }
}

// =============================================================================
// 三、空输入与非法 UTF-8
// =============================================================================

/// 反序列化空字节切片应返回空 Vec（无数据，无错误）。
#[test]
fn deserialize_empty_bytes_returns_empty_vec() {
    let result = deserialize_column(&[]).expect("空输入反序列化失败");
    assert!(result.is_empty(), "空输入应产生空 Vec");
}

/// 非法 UTF-8 字节序列应通过 from_utf8_lossy 转换，不报错，
/// 结果包含 U+FFFD 替换字符（验证 lossy 语义而非硬失败）。
#[test]
fn deserialize_invalid_utf8_string_uses_lossy_conversion() {
    // 手工构造 [0x03][len=2 LE][0xFF 0xFF]，0xFFFF 不是合法 UTF-8
    let bad: Vec<u8> = vec![0x03, 0x02, 0x00, 0x00, 0x00, 0xFF, 0xFF];
    let result = deserialize_column(&bad).expect("非法 UTF-8 应 lossy 转换而非报错");
    match &result[..] {
        [ColumnValue::String(got)] => {
            assert!(
                got.contains('\u{FFFD}'),
                "应包含替换字符 U+FFFD, 实际得到 {:?}",
                got
            );
        }
        other => panic!("期望单 String(lossy), 实际 {:?}", other),
    }
}

// =============================================================================
// 四、错误路径（6 个：5 UnexpectedEof + 1 InvalidData）
// =============================================================================

/// Int64 tag 后不足 8 字节应返回 UnexpectedEof。
#[test]
fn deserialize_truncated_int64_returns_unexpected_eof() {
    let result = deserialize_column(&[0x01]);
    assert!(result.is_err(), "截断的 Int64 应返回错误");
    let err = result.unwrap_err();
    assert_eq!(
        err.kind(),
        io::ErrorKind::UnexpectedEof,
        "错误类型应为 UnexpectedEof"
    );
    assert!(
        err.to_string().contains("Int64"),
        "错误消息应包含 'Int64', 实际: {}",
        err
    );
}

/// Float64 tag 后不足 8 字节应返回 UnexpectedEof。
#[test]
fn deserialize_truncated_float64_returns_unexpected_eof() {
    let result = deserialize_column(&[0x02, 0x00, 0x00]);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("Float64"), "错误消息: {}", err);
}

/// String tag 后不足 4 字节长度应返回 UnexpectedEof（"String len"）。
#[test]
fn deserialize_truncated_string_len_returns_unexpected_eof() {
    let result = deserialize_column(&[0x03, 0x00, 0x00]);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    assert!(
        err.to_string().contains("String len"),
        "错误消息应包含 'String len', 实际: {}",
        err
    );
}

/// String 长度声明 N 但实际数据不足 N 字节应返回 UnexpectedEof（"String data"）。
#[test]
fn deserialize_truncated_string_data_returns_unexpected_eof() {
    // 声明长度 5，但只提供 2 字节数据
    let result = deserialize_column(&[0x03, 0x05, 0x00, 0x00, 0x00, b'A', b'B']);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    assert!(
        err.to_string().contains("String data"),
        "错误消息应包含 'String data', 实际: {}",
        err
    );
}

/// Bool tag 后无 payload 字节应返回 UnexpectedEof。
#[test]
fn deserialize_truncated_bool_returns_unexpected_eof() {
    let result = deserialize_column(&[0x04]);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("Bool"), "错误消息: {}", err);
}

/// 未知 tag（0x09）应返回 InvalidData 并包含 tag 值。
#[test]
fn deserialize_unknown_tag_returns_invalid_data() {
    let result = deserialize_column(&[0x09]);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(
        err.kind(),
        io::ErrorKind::InvalidData,
        "未知 tag 应为 InvalidData"
    );
    assert!(
        err.to_string().contains("9") || err.to_string().contains("0x09"),
        "错误消息应包含 tag 值, 实际: {}",
        err
    );
}

// =============================================================================
// 五、pos 推进语义
// =============================================================================

/// 多元素反序列化后，每个变体应被正确解析（pos 正确推进，无残留）。
/// 用 4 字节 Int64 输入验证 pos 不偏移错位。
#[test]
fn deserialize_advances_pos_across_heterogeneous_sequence() {
    // 手工拼接 [Int64(1)][Bool(true)][Null] 并验证全部解析
    let mut input = vec![0x01];
    input.extend_from_slice(&1i64.to_le_bytes());
    input.push(0x04);
    input.push(0x01);
    input.push(0x00); // Null

    let result = deserialize_column(&input).expect("多元素反序列化失败");
    assert_eq!(result.len(), 3, "应解析出 3 个元素");
    assert!(matches!(result[0], ColumnValue::Int64(1)));
    assert!(matches!(result[1], ColumnValue::Bool(true)));
    assert!(matches!(result[2], ColumnValue::Null));
}

// =============================================================================
// 六、proptest 不变量
// =============================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Int64 任意值 roundtrip 应保真。
    #[test]
    fn proptest_int64_roundtrip_preserves_value(v in any::<i64>()) {
        let block = col(vec![ColumnValue::Int64(v)]);
        let buf = serialize_column(&block);
        match deserialize_column(&buf) {
            Ok(result) => {
                prop_assert_eq!(result.len(), 1);
                match result.first() {
                    Some(ColumnValue::Int64(got)) => prop_assert_eq!(*got, v),
                    other => prop_assert!(false, "期望 Int64({}), 实际 {:?}", v, other),
                }
            }
            Err(e) => prop_assert!(false, "反序列化失败: {:?}", e),
        }
    }

    /// Float64 任意值 roundtrip 应位精确（含 NaN/±∞/非正规数）。
    #[test]
    fn proptest_float64_roundtrip_preserves_exact_bits(bits in any::<u64>()) {
        let v = f64::from_bits(bits);
        let block = col(vec![ColumnValue::Float64(v)]);
        let buf = serialize_column(&block);
        match deserialize_column(&buf) {
            Ok(result) => match result.first() {
                Some(ColumnValue::Float64(got)) => {
                    prop_assert_eq!(got.to_bits(), v.to_bits())
                }
                other => prop_assert!(false, "期望 Float64, 实际 {:?}", other),
            },
            Err(e) => prop_assert!(false, "反序列化失败: {:?}", e),
        }
    }

    /// String 任意 Unicode 内容 roundtrip 应保真（proptest 生成合法 UTF-8）。
    #[test]
    fn proptest_string_roundtrip_preserves_content(
        s in "[\\p{L}\\p{N}\\p{P} ]{0,200}"
    ) {
        let block = col(vec![ColumnValue::String(s.clone())]);
        let buf = serialize_column(&block);
        match deserialize_column(&buf) {
            Ok(result) => match result.first() {
                Some(ColumnValue::String(got)) => prop_assert_eq!(got, &s),
                other => prop_assert!(false, "期望 String, 实际 {:?}", other),
            },
            Err(e) => prop_assert!(false, "反序列化失败: {:?}", e),
        }
    }

    /// 混合类型列（每变体随机重复）roundtrip 后长度与逐元素类型应一致。
    #[test]
    fn proptest_mixed_column_roundtrip_preserves_length(
        n_int in 0u8..5,
        n_str in 0u8..5,
        n_bool in 0u8..5,
        n_null in 0u8..5,
    ) {
        let mut original: Vec<ColumnValue> = Vec::new();
        for _ in 0..n_int { original.push(ColumnValue::Int64(123)); }
        for _ in 0..n_str { original.push(ColumnValue::String("s".into())); }
        for _ in 0..n_bool { original.push(ColumnValue::Bool(true)); }
        for _ in 0..n_null { original.push(ColumnValue::Null); }

        let block = col(original.clone());
        let buf = serialize_column(&block);
        match deserialize_column(&buf) {
            Ok(result) => {
                prop_assert_eq!(result.len(), original.len(),
                    "长度不一致: 输入 {} 元素, 输出 {} 元素",
                    original.len(), result.len());
                // 逐元素类型断言
                for (i, (o, r)) in original.iter().zip(result.iter()).enumerate() {
                    let kind_ok = match (o, r) {
                        (ColumnValue::Int64(_), ColumnValue::Int64(_)) => true,
                        (ColumnValue::Float64(_), ColumnValue::Float64(_)) => true,
                        (ColumnValue::String(_), ColumnValue::String(_)) => true,
                        (ColumnValue::Bool(_), ColumnValue::Bool(_)) => true,
                        (ColumnValue::Null, ColumnValue::Null) => true,
                        _ => false,
                    };
                    prop_assert!(kind_ok, "位置 {} 类型不匹配: 输入 {:?}, 输出 {:?}", i, o, r);
                }
            }
            Err(e) => prop_assert!(false, "反序列化失败: {:?}", e),
        }
    }
}
