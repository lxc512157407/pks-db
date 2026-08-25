//! pax_compress/codec.rs 阶段 2 深度加固边界 + 异常测试
//!
//! 补充 `storage_pax_compress_coverage_tests.rs` 未覆盖的 codec 层盲区：
//! - serialize_column 直接字节布局验证（空列 / 单元素 / 各类型 tag / 大字符串 u32 长度）
//! - deserialize_column 全部 Err 分支（Int64/Float64/String-len/String-data/Bool 截断 + 未知 tag）
//! - serialize ∘ deserialize roundtrip proptest 不变量
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言 + 行为命名）。

use proptest::prelude::*;

use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue};
use pks_db::storage::pax_compress::{deserialize_column, serialize_column};

/// 构造只填 data 字段的 ColumnBlock
fn block(data: Vec<ColumnValue>) -> ColumnBlock {
    ColumnBlock::from_values(data)
}

/// 构造 Building 阶段（pending 未 finalize）的 ColumnBlock。
///
/// codec 的 28 变体对称覆盖测试用：finalize 会把混合类型归一到单一 TypedColumn
/// （同构列是 PAX 存储模型），只有 Building 阶段逐值保留原始变体，
/// 能验证 serialize_column/deserialize_column 的异构 tag 布局。
fn push_block(data: Vec<ColumnValue>) -> ColumnBlock {
    let mut col = ColumnBlock::new();
    for v in data {
        col.push(v);
    }
    col
}

// ===========================================================================
// serialize_column — 字节布局精确验证
// ===========================================================================

/// 空列序列化产生空 Vec（零元素边界）。
#[test]
fn serialize_empty_column_produces_empty_vec() {
    let col = block(vec![]);

    let out = serialize_column(&col);

    assert!(out.is_empty(), "空列序列化结果应为空 Vec");
}

/// 单个 Null 序列化恰好 1 字节 [0x00]。
#[test]
fn serialize_single_null_produces_one_zero_byte() {
    let col = block(vec![ColumnValue::Null]);

    let out = serialize_column(&col);

    assert_eq!(out, vec![0x00]);
}

/// 单个 Int64 序列化为 tag(0x01) + 8 字节小端。
#[test]
fn serialize_single_int64_produces_tag_plus_8_le_bytes() {
    let col = block(vec![ColumnValue::I64(0x0102_0304_0506_0708)]);

    let out = serialize_column(&col);

    assert_eq!(out[0], 0x01, "tag 应为 0x01");
    // 小端：08 07 06 05 04 03 02 01
    assert_eq!(
        &out[1..9],
        &[0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]
    );
    assert_eq!(out.len(), 9);
}

/// 单个 Float64 序列化为 tag(0x02) + 8 字节小端。
#[test]
fn serialize_single_float64_produces_tag_plus_8_le_bytes() {
    let col = block(vec![ColumnValue::F64(1.5_f64)]);

    let out = serialize_column(&col);

    assert_eq!(out[0], 0x02, "tag 应为 0x02");
    // f64::to_le_bytes(1.5) = 0x3FF8000000000000 小端
    assert_eq!(out.len(), 9);
    let restored = f64::from_le_bytes(out[1..9].try_into().unwrap());
    assert!((restored - 1.5).abs() < f64::EPSILON);
}

/// Bool(true) 序列化为 [0x04, 0x01]，Bool(false) 序列化为 [0x04, 0x00]。
#[test]
fn serialize_bool_true_and_false_produce_correct_bytes() {
    let col_true = block(vec![ColumnValue::Bool(true)]);
    let col_false = block(vec![ColumnValue::Bool(false)]);

    let out_true = serialize_column(&col_true);
    let out_false = serialize_column(&col_false);

    assert_eq!(out_true, vec![0x04, 0x01]);
    assert_eq!(out_false, vec![0x04, 0x00]);
}

/// 空字符串序列化为 tag(0x03) + u32 长度(0) + 无字节体。
#[test]
fn serialize_empty_string_produces_tag_plus_zero_len() {
    let col = block(vec![ColumnValue::Str(String::new())]);

    let out = serialize_column(&col);

    assert_eq!(out[0], 0x03, "tag 应为 0x03");
    assert_eq!(&out[1..5], &[0, 0, 0, 0], "u32 长度应为 0");
    assert_eq!(out.len(), 5);
}

/// 超长字符串（>65535 字节）正确使用 u32 长度字段，不截断。
#[test]
fn serialize_large_string_uses_u32_length_without_truncation() {
    let long = "A".repeat(70_000);
    let col = block(vec![ColumnValue::Str(long.clone())]);

    let out = serialize_column(&col);

    assert_eq!(out[0], 0x03);
    let len = u32::from_le_bytes(out[1..5].try_into().unwrap()) as usize;
    assert_eq!(len, 70_000, "u32 长度应为 70000，不应被截断为 u16");
    assert_eq!(out.len(), 5 + 70_000);
    // roundtrip 验证
    let decoded = deserialize_column(&out).expect("解码应成功");
    assert_eq!(decoded.len(), 1);
    match &decoded[0] {
        ColumnValue::Str(s) => assert_eq!(s.len(), 70_000),
        _ => panic!("应为 String 变体"),
    }
}

/// 混合类型列的序列化字节长度等于各元素序列化长度之和。
#[test]
fn serialize_mixed_types_concatenates_correctly() {
    let col = push_block(vec![
        ColumnValue::Null,             // 1 byte
        ColumnValue::I64(0),           // 9 bytes
        ColumnValue::Bool(false),      // 2 bytes
        ColumnValue::Str("hi".into()), // 5 + 2 = 7 bytes
    ]);

    let out = serialize_column(&col);

    assert_eq!(out.len(), 1 + 9 + 2 + 7);
}

// ===========================================================================
// deserialize_column — 错误路径（全部 Err 分支）
// ===========================================================================

/// 空输入反序列化返回空 Vec（Ok）。
#[test]
fn deserialize_empty_input_returns_empty_vec() {
    let result = deserialize_column(&[]);

    let values = result.expect("空输入应 Ok 返回空 Vec");
    assert!(values.is_empty());
}

/// Int64 tag 后不足 8 字节 → UnexpectedEof。
#[test]
fn deserialize_truncated_int64_returns_unexpected_eof() {
    let data = [0x01u8, 0x01, 0x02]; // tag + 仅 2 字节

    let result = deserialize_column(&data);

    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("Int64"));
}

/// Float64 tag 后不足 8 字节 → UnexpectedEof。
#[test]
fn deserialize_truncated_float64_returns_unexpected_eof() {
    let data = [0x02u8, 0x00, 0x01]; // tag + 仅 2 字节

    let result = deserialize_column(&data);

    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("Float64"));
}

/// String tag 后 u32 长度字段不足 4 字节 → UnexpectedEof。
#[test]
fn deserialize_truncated_string_length_field_returns_eof() {
    let data = [0x03u8, 0x05, 0x00]; // tag + 仅 2 字节（需 4 字节 u32）

    let result = deserialize_column(&data);

    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("String len"));
}

/// String 声明长度超过可用字节数 → UnexpectedEof。
#[test]
fn deserialize_string_data_shorter_than_declared_returns_eof() {
    // tag=0x03, len=10(LE), 但只有 2 字节数据
    let data = [0x03u8, 0x0A, 0x00, 0x00, 0x00, b'A', b'B'];

    let result = deserialize_column(&data);

    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("String data"));
}

/// Bool tag 后无数据字节 → UnexpectedEof。
#[test]
fn deserialize_truncated_bool_returns_unexpected_eof() {
    let data = [0x04u8]; // tag only，无数据字节

    let result = deserialize_column(&data);

    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("Bool"));
}

/// 未知 tag（0x1C，28 变体分配表之外的第一个值）→ InvalidData。
#[test]
fn deserialize_unknown_tag_returns_invalid_data() {
    let data = [0x1Cu8];

    let result = deserialize_column(&data);

    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("Unknown column value tag"));
}

/// 未知 tag（0xFF）→ InvalidData。
#[test]
fn deserialize_high_unknown_tag_returns_invalid_data() {
    let data = [0xFFu8];

    let result = deserialize_column(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

/// Bool 值 0x02（非 0 非 1）解码为 true（data[pos] != 0 语义）。
#[test]
fn deserialize_bool_nonzero_byte_interpreted_as_true() {
    let data = [0x04u8, 0x02]; // Bool + 0x02 → true

    let values = deserialize_column(&data).expect("应解码成功");

    assert_eq!(values.len(), 1);
    assert_eq!(values[0], ColumnValue::Bool(true));
}

// ===========================================================================
// deserialize_column — 多元素正确性
// ===========================================================================

/// 序列化 → 反序列化多元素列保持类型和值一致。
#[test]
fn serialize_then_deserialize_multiple_values_preserves_all() {
    let original = vec![
        ColumnValue::I64(-1),
        ColumnValue::Null,
        ColumnValue::Str("hello".into()),
        ColumnValue::F64(std::f64::consts::PI),
        ColumnValue::Bool(true),
        ColumnValue::Str("".into()),
        ColumnValue::I64(i64::MAX),
    ];
    let col = push_block(original.clone());

    let encoded = serialize_column(&col);
    let decoded = deserialize_column(&encoded).expect("应解码成功");

    assert_eq!(decoded, original);
}

/// 含非 ASCII / 中文 / emoji 字符串往返一致。
#[test]
fn serialize_deserialize_unicode_string_preserves_content() {
    let original = vec![ColumnValue::Str("中文🎉test".into())];
    let col = block(original.clone());

    let encoded = serialize_column(&col);
    let decoded = deserialize_column(&encoded).expect("应解码成功");

    assert_eq!(decoded, original);
}

/// 含 NUL 字节的字符串往返一致（NUL 是合法 UTF-8）。
#[test]
fn serialize_deserialize_string_with_nul_preserves_content() {
    let original = vec![ColumnValue::Str("a\0b\0c".into())];
    let col = block(original.clone());

    let encoded = serialize_column(&col);
    let decoded = deserialize_column(&encoded).expect("应解码成功");

    assert_eq!(decoded, original);
}

// ===========================================================================
// proptest 不变量 1：serialize_column ∘ deserialize_column roundtrip
// ===========================================================================

/// 生成任意 ColumnValue 的策略（过滤 NaN 以避免 PartialEq 不通过）。
fn arb_column_value() -> impl Strategy<Value = ColumnValue> {
    prop_oneof![
        Just(ColumnValue::Null),
        any::<bool>().prop_map(ColumnValue::Bool),
        any::<i64>().prop_map(ColumnValue::I64),
        any::<f64>()
            .prop_filter("过滤 NaN", |f| !f.is_nan())
            .prop_map(ColumnValue::F64),
        "[a-z\\x00]{0,20}".prop_map(ColumnValue::Str),
    ]
}

/// 不变量：对任意 ColumnValue 序列，serialize 后 deserialize 必须还原相同序列。
/// 用 Building 阶段块（pending 逐值保留变体）验证 codec 异构覆盖。
#[test]
fn proptest_serialize_deserialize_roundtrip() {
    proptest!(
        |(values in prop::collection::vec(arb_column_value(), 0..50))| {
            let col = push_block(values.clone());
            let encoded = serialize_column(&col);
            let decoded = deserialize_column(&encoded).expect("合法序列化输出必须可解码");

            prop_assert_eq!(decoded, values, "序列化→反序列化往返必须一致");
        }
    )
}
