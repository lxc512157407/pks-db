//! pax_wal/codec.rs 阶段 2 深度加固边界 + 异常测试
//!
//! 补充 `pax_wal_types_coverage_tests.rs` 未覆盖的 value 级解码盲区：
//! - decode_value 全部截断分支：TAG_BOOL 缺数据字节 / TAG_I64 < 8B / TAG_F64 < 8B /
//!   TAG_STRING 长度字段 < 4B / TAG_STRING 数据截断 / TAG_ARRAY|OBJECT 路径
//! - 特殊值 roundtrip：空字符串 / 含 NUL 字符串 / 空数组 / 空对象 / 嵌套 JSON
//! - PaxWalEntry encode→decode proptest 不变量
//!
//! 注：pax_wal::codec 为私有模块，decode_value/decode_fields 通过 PaxWalEntry::decode
//! 间接测试（铁律 17：优先通过 public API 间接测试）。
//! 手工构造截断字节序列触发各 Err 分支。

use std::collections::HashMap;

use proptest::prelude::*;
use serde_json::{Value, json};

use crate::storage::pax_wal::{PaxWalEntry, PaxWalOp};

/// 构造一个带 tlen=0 / key=0 / OP_INSERT / num_fields=1 / name="x" 的前缀字节，
/// 后接 value 部分供测试操控。
fn insert_prefix_with_one_field() -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&0u16.to_le_bytes()); // tlen=0（空表名）
    data.extend_from_slice(&0i64.to_le_bytes()); // key=0
    data.push(0x01); // OP_INSERT
    data.extend_from_slice(&1u16.to_le_bytes()); // num_fields=1
    data.extend_from_slice(&1u16.to_le_bytes()); // name_len=1
    data.push(b'x'); // name="x"
    data
}

// ===========================================================================
// decode_value 截断分支（通过 PaxWalEntry::decode 间接触发）
// ===========================================================================

/// TAG_BOOL 存在但缺少 1 字节数据 → UnexpectedEof。
#[test]
fn pax_wal_decode_bool_value_data_missing_returns_eof() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x01); // TAG_BOOL，但无后续数据字节

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("bool"), "错误应提及 bool: {err}");
}

/// TAG_I64 存在但仅有 4 字节（需 8）→ UnexpectedEof。
#[test]
fn pax_wal_decode_i64_value_truncated_returns_eof() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x02); // TAG_I64
    data.extend_from_slice(&[0xFF; 4]); // 仅 4 字节（需 8）

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("i64"), "错误应提及 i64: {err}");
}

/// TAG_F64 存在但仅有 3 字节（需 8）→ UnexpectedEof。
#[test]
fn pax_wal_decode_f64_value_truncated_returns_eof() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x03); // TAG_F64
    data.extend_from_slice(&[0x42; 3]); // 仅 3 字节（需 8）

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("f64"), "错误应提及 f64: {err}");
}

/// TAG_STRING 存在但 u32 长度字段不足 4 字节 → UnexpectedEof。
#[test]
fn pax_wal_decode_string_len_field_truncated_returns_eof() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x04); // TAG_STRING
    data.extend_from_slice(&[0x05, 0x00]); // 仅 2 字节（需 4 字节 u32）

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("len"), "错误应提及 len: {err}");
}

/// TAG_STRING 声明 len=10 但数据仅 2 字节 → UnexpectedEof。
#[test]
fn pax_wal_decode_string_data_truncated_returns_eof() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x04); // TAG_STRING
    data.extend_from_slice(&10u32.to_le_bytes()); // len=10
    data.extend_from_slice(b"AB"); // 仅 2 字节（需 10）

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("str"), "错误应提及 str: {err}");
}

/// TAG_ARRAY 长度字段不足 4 字节 → UnexpectedEof。
#[test]
fn pax_wal_decode_array_len_field_truncated_returns_eof() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x05); // TAG_ARRAY
    data.extend_from_slice(&[0x03, 0x00]); // 仅 2 字节（需 4 字节 u32）

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("len"));
}

/// TAG_OBJECT 声明长度但 JSON 体截断 → UnexpectedEof。
#[test]
fn pax_wal_decode_object_data_truncated_returns_eof() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x06); // TAG_OBJECT
    data.extend_from_slice(&20u32.to_le_bytes()); // len=20
    data.extend_from_slice(b"{\"a\":1}"); // 仅 7 字节（需 20）

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(err.to_string().contains("json"));
}

/// TAG_ARRAY 包含非法 JSON 文本 → InvalidData。
#[test]
fn pax_wal_decode_array_invalid_json_returns_invalid_data() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x05); // TAG_ARRAY
    let bad_json = b"not valid json [[[";
    data.extend_from_slice(&(bad_json.len() as u32).to_le_bytes());
    data.extend_from_slice(bad_json);

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("json"));
}

/// TAG_OBJECT 包含非法 UTF-8 字节 → InvalidData。
#[test]
fn pax_wal_decode_object_invalid_utf8_returns_invalid_data() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x06); // TAG_OBJECT
    let bad_utf8 = [0xFF, 0xFE, 0xFD];
    data.extend_from_slice(&(bad_utf8.len() as u32).to_le_bytes());
    data.extend_from_slice(&bad_utf8);

    let result = PaxWalEntry::decode(&data);

    assert!(result.is_err());
    let err = result.unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("utf8"));
}

// ===========================================================================
// 特殊值 roundtrip（已有测试未覆盖的空/特殊值）
// ===========================================================================

/// Insert 空字符串值 roundtrip 一致。
#[test]
fn pax_wal_insert_empty_string_value_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("empty".into(), json!(""));

    let entry = PaxWalEntry {
        table: "t".into(),
        key: 1,
        op: PaxWalOp::Insert(fields),
    };

    let decoded = PaxWalEntry::decode(&entry.encode()).expect("解码应成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.get("empty").unwrap(), &json!(""), "空字符串应保留");
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 含 NUL 字节的字符串 roundtrip 一致。
#[test]
fn pax_wal_insert_string_with_nul_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("binary".into(), json!("data\0more\0"));

    let entry = PaxWalEntry {
        table: "t".into(),
        key: 2,
        op: PaxWalOp::Insert(fields),
    };

    let decoded = PaxWalEntry::decode(&entry.encode()).expect("解码应成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(
                f.get("binary").unwrap(),
                &json!("data\0more\0"),
                "NUL 字节应保留"
            );
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 空数组 roundtrip 一致。
#[test]
fn pax_wal_insert_empty_array_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("arr".into(), json!([]));

    let entry = PaxWalEntry {
        table: "t".into(),
        key: 3,
        op: PaxWalOp::Insert(fields),
    };

    let decoded = PaxWalEntry::decode(&entry.encode()).expect("解码应成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            let arr = f.get("arr").unwrap().as_array().unwrap();
            assert!(arr.is_empty(), "空数组应保留为空");
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 空对象 roundtrip 一致。
#[test]
fn pax_wal_insert_empty_object_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("obj".into(), json!({}));

    let entry = PaxWalEntry {
        table: "t".into(),
        key: 4,
        op: PaxWalOp::Insert(fields),
    };

    let decoded = PaxWalEntry::decode(&entry.encode()).expect("解码应成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            let obj = f.get("obj").unwrap().as_object().unwrap();
            assert!(obj.is_empty(), "空对象应保留为空");
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 深层嵌套 JSON 结构 roundtrip 一致。
#[test]
fn pax_wal_insert_nested_json_roundtrip() {
    let nested = json!({
        "level1": {
            "level2": [1, 2, {"level3": true}],
            "name": "deep"
        },
        "count": 42
    });
    let mut fields = HashMap::new();
    fields.insert("nested".into(), nested.clone());

    let entry = PaxWalEntry {
        table: "deep".into(),
        key: 99,
        op: PaxWalOp::Insert(fields),
    };

    let decoded = PaxWalEntry::decode(&entry.encode()).expect("解码应成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.get("nested").unwrap(), &nested, "嵌套 JSON 应保持一致");
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 含特殊字符的字段名 roundtrip 一致。
#[test]
fn pax_wal_insert_special_chars_in_field_name_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("field with spaces".into(), json!(1));
    fields.insert("中文键".into(), json!("值"));
    fields.insert("emoji🎯".into(), json!(true));

    let entry = PaxWalEntry {
        table: "special".into(),
        key: 0,
        op: PaxWalOp::Insert(fields.clone()),
    };

    let decoded = PaxWalEntry::decode(&entry.encode()).expect("解码应成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.len(), 3, "应保留 3 个字段");
            assert_eq!(f.get("field with spaces").unwrap(), &json!(1));
            assert_eq!(f.get("中文键").unwrap(), &json!("值"));
            assert_eq!(f.get("emoji🎯").unwrap(), &json!(true));
        }
        _ => panic!("应为 Insert"),
    }
}

/// Bool 值 0x02（非 0 非 1）通过 decode_value 解码为 true（!= 0 语义）。
#[test]
fn pax_wal_decode_nonzero_bool_byte_interpreted_as_true() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x01); // TAG_BOOL
    data.push(0x42); // 非零字节

    let decoded = PaxWalEntry::decode(&data).expect("应解码成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.get("x").unwrap(), &json!(true), "非零字节应解码为 true");
        }
        _ => panic!("应为 Insert"),
    }
}

/// F64 值 NaN 通过 Number::from_f64 回退为 Null（from_f64 对 NaN 返回 None）。
#[test]
fn pax_wal_decode_nan_f64_falls_back_to_null() {
    let mut data = insert_prefix_with_one_field();
    data.push(0x03); // TAG_F64
    data.extend_from_slice(&f64::NAN.to_le_bytes());

    let decoded = PaxWalEntry::decode(&data).expect("应解码成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.get("x").unwrap(), &Value::Null, "NaN 应回退为 Null");
        }
        _ => panic!("应为 Insert"),
    }
}

// ===========================================================================
// proptest 不变量 2：PaxWalEntry encode→decode roundtrip
// ===========================================================================

/// 生成任意合法 serde_json::Value 策略（覆盖 Null/Bool/Int/Float/String/Array/Object）。
///
/// 注：f64 取值限制在中等量级（-1e6..1e6）且小数位数有限。
/// 原因：roundtrip 不变量经 serde_json 文本路径（to_string → from_str），
/// 极端量级浮点（如 9.76e214）在 JSON 文本↔f64 解析中存在精度损失，
/// 属 serde_json/ryu 的固有行为而非 codec bug。限制量级后浮点可稳定往返，
/// 同时仍覆盖 Float 分支。
fn arb_json_value() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|i| json!(i)),
        (-1_000_000.0f64..1_000_000.0).prop_map(|f| serde_json::Number::from_f64(f)
            .map(Value::Number)
            .unwrap_or(Value::Null)),
        "[a-z]{0,10}".prop_map(Value::String),
    ];
    leaf.prop_recursive(2, 12, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::vec(("key", inner), 0..4)
                .prop_map(|pairs| Value::Object(pairs.into_iter().collect())),
        ]
    })
}

/// 不变量：对任意合法 PaxWalOp，encode→decode 必须还原等价的 table/key/op。
#[test]
fn proptest_pax_wal_entry_encode_decode_roundtrip() {
    proptest!(
        |(table in "[a-z]{1,10}",
          key in any::<i64>(),
          field_name in "[a-z]{1,8}",
          field_val in arb_json_value())| {
            let mut fields = HashMap::new();
            fields.insert(field_name.clone(), field_val.clone());

            let entry = PaxWalEntry {
                table: table.clone(),
                key,
                op: PaxWalOp::Insert(fields),
            };

            let encoded = entry.encode();
            let decoded = PaxWalEntry::decode(&encoded).expect("合法编码必须可解码");

            prop_assert_eq!(decoded.table, table);
            prop_assert_eq!(decoded.key, key);
            match decoded.op {
                PaxWalOp::Insert(f) => {
                    // codec: Array/Object 走 serde_json 文本往返（to_string → parse）；
                    // 标量（i64/f64/bool/string/null）走定长二进制（精确保持，不经文本）。
                    // 故期望值：容器需经同一 JSON 文本规范化；标量直接用原值，
                    // 避免 f64 经 serde_json 文本往返造成的精度损失（如 251634.2457…）。
                    let expected = match &field_val {
                        Value::Array(_) | Value::Object(_) => serde_json::from_str::<Value>(
                            &serde_json::to_string(&field_val).expect("序列化期望值"),
                        )
                        .expect("反序列化期望值"),
                        _ => field_val.clone(),
                    };
                    prop_assert_eq!(f.get(&field_name).cloned(), Some(expected));
                }
                _ => prop_assert!(false, "应为 Insert 变体"),
            }
        }
    )
}

/// 不变量：Delete 操作 encode→decode 保持 Delete 变体。
#[test]
fn proptest_pax_wal_delete_entry_roundtrip() {
    proptest!(
        |(table in "[a-z]{1,10}", key in any::<i64>())| {
            let entry = PaxWalEntry {
                table: table.clone(),
                key,
                op: PaxWalOp::Delete,
            };

            let decoded = PaxWalEntry::decode(&entry.encode()).expect("解码应成功");

            prop_assert_eq!(decoded.table, table);
            prop_assert_eq!(decoded.key, key);
            prop_assert!(matches!(decoded.op, PaxWalOp::Delete));
        }
    )
}
