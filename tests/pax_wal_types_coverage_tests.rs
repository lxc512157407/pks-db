//! pax_wal/types.rs 覆盖率测试
//!
//! 覆盖 PaxWalEntry encode/decode roundtrip + PaxWalOp 变体 + ChangeNotification + ChangeSubscriber

use pks_db::storage::pax_wal::{ChangeNotification, ChangeSubscriber, PaxWalEntry, PaxWalOp};
use serde_json::json;
use std::collections::HashMap;

// ═══════════════════════════════════════════════════════════════════
// PaxWalEntry encode/decode roundtrip — Insert
// ═══════════════════════════════════════════════════════════════════

/// Insert 空字段 → encode/decode roundtrip
#[test]
fn pax_wal_insert_empty_fields_roundtrip() {
    let entry = PaxWalEntry {
        table: "users".into(),
        key: 42,
        op: PaxWalOp::Insert(HashMap::new()),
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode 应成功");
    assert_eq!(decoded.table, "users");
    assert_eq!(decoded.key, 42);
    match decoded.op {
        PaxWalOp::Insert(fields) => assert!(fields.is_empty()),
        _ => panic!("应为 Insert"),
    }
}

/// Insert 含多种值类型 → roundtrip
#[test]
fn pax_wal_insert_mixed_value_types_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("name".into(), json!("Alice"));
    fields.insert("age".into(), json!(30));
    fields.insert("active".into(), json!(true));
    fields.insert("score".into(), json!(3.14));
    fields.insert("extra".into(), json!(null));

    let entry = PaxWalEntry {
        table: "profiles".into(),
        key: -1,
        op: PaxWalOp::Insert(fields),
    };
    let encoded = entry.encode();
    let decoded = PaxWalEntry::decode(&encoded).expect("decode 应成功");

    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.get("name").unwrap(), &json!("Alice"));
            assert_eq!(f.get("age").unwrap(), &json!(30));
            assert_eq!(f.get("active").unwrap(), &json!(true));
            assert_eq!(f.get("score").unwrap(), &json!(3.14));
            assert_eq!(f.get("extra").unwrap(), &json!(null));
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 含 Array 字段 → roundtrip
#[test]
fn pax_wal_insert_array_field_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("tags".into(), json!(["rust", "db", "wal"]));

    let entry = PaxWalEntry {
        table: "posts".into(),
        key: 1,
        op: PaxWalOp::Insert(fields),
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    match decoded.op {
        PaxWalOp::Insert(f) => {
            let tags = f.get("tags").unwrap().as_array().unwrap();
            assert_eq!(tags.len(), 3);
            assert_eq!(tags[0], json!("rust"));
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 含 Object 字段 → roundtrip
#[test]
fn pax_wal_insert_object_field_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("meta".into(), json!({"author": "bob", "year": 2026}));

    let entry = PaxWalEntry {
        table: "docs".into(),
        key: 2,
        op: PaxWalOp::Insert(fields),
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    match decoded.op {
        PaxWalOp::Insert(f) => {
            let meta = f.get("meta").unwrap().as_object().unwrap();
            assert_eq!(meta.get("author").unwrap(), &json!("bob"));
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 含 i64 极值 → roundtrip
#[test]
fn pax_wal_insert_extreme_i64_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("min".into(), json!(i64::MIN));
    fields.insert("max".into(), json!(i64::MAX));
    fields.insert("zero".into(), json!(0i64));

    let entry = PaxWalEntry {
        table: "nums".into(),
        key: 0,
        op: PaxWalOp::Insert(fields),
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.get("min").unwrap(), &json!(i64::MIN));
            assert_eq!(f.get("max").unwrap(), &json!(i64::MAX));
        }
        _ => panic!("应为 Insert"),
    }
}

/// Insert 含 f64 特殊值 → roundtrip
#[test]
fn pax_wal_insert_special_f64_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("neg".into(), json!(-1.5));
    fields.insert("zero".into(), json!(0.0));
    fields.insert("big".into(), json!(1e308));

    let entry = PaxWalEntry {
        table: "floats".into(),
        key: 3,
        op: PaxWalOp::Insert(fields),
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert!((f.get("neg").unwrap().as_f64().unwrap() - (-1.5)).abs() < f64::EPSILON);
            assert!((f.get("big").unwrap().as_f64().unwrap() - 1e308).abs() < 1e298);
        }
        _ => panic!("应为 Insert"),
    }
}

// ═══════════════════════════════════════════════════════════════════
// PaxWalEntry encode/decode roundtrip — Update
// ═══════════════════════════════════════════════════════════════════

/// Update 含字段 → roundtrip
#[test]
fn pax_wal_update_with_fields_roundtrip() {
    let mut fields = HashMap::new();
    fields.insert("status".into(), json!("active"));

    let entry = PaxWalEntry {
        table: "sessions".into(),
        key: 99,
        op: PaxWalOp::Update(fields),
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    assert_eq!(decoded.table, "sessions");
    assert_eq!(decoded.key, 99);
    match decoded.op {
        PaxWalOp::Update(f) => {
            assert_eq!(f.get("status").unwrap(), &json!("active"));
        }
        _ => panic!("应为 Update"),
    }
}

/// Update 空字段 → roundtrip
#[test]
fn pax_wal_update_empty_fields_roundtrip() {
    let entry = PaxWalEntry {
        table: "empty".into(),
        key: 0,
        op: PaxWalOp::Update(HashMap::new()),
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    match decoded.op {
        PaxWalOp::Update(f) => assert!(f.is_empty()),
        _ => panic!("应为 Update"),
    }
}

// ═══════════════════════════════════════════════════════════════════
// PaxWalEntry encode/decode roundtrip — Delete
// ═══════════════════════════════════════════════════════════════════

/// Delete → roundtrip
#[test]
fn pax_wal_delete_roundtrip() {
    let entry = PaxWalEntry {
        table: "logs".into(),
        key: 777,
        op: PaxWalOp::Delete,
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    assert_eq!(decoded.table, "logs");
    assert_eq!(decoded.key, 777);
    match decoded.op {
        PaxWalOp::Delete => {} // OK
        _ => panic!("应为 Delete"),
    }
}

// ═══════════════════════════════════════════════════════════════════
// PaxWalEntry::decode — 边界值
// ═══════════════════════════════════════════════════════════════════

/// 空表名
#[test]
fn pax_wal_decode_empty_table_name() {
    let entry = PaxWalEntry {
        table: String::new(),
        key: 0,
        op: PaxWalOp::Delete,
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    assert_eq!(decoded.table, "");
}

/// table 含特殊 UTF-8 字符
#[test]
fn pax_wal_decode_unicode_table_name() {
    let entry = PaxWalEntry {
        table: "用户表 📊".into(),
        key: 1,
        op: PaxWalOp::Delete,
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    assert_eq!(decoded.table, "用户表 📊");
}

/// key 极值
#[test]
fn pax_wal_decode_extreme_keys() {
    for key in [i64::MAX, i64::MIN, 0i64, -1i64] {
        let entry = PaxWalEntry {
            table: "k".into(),
            key,
            op: PaxWalOp::Delete,
        };
        let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
        assert_eq!(decoded.key, key);
    }
}

/// 含长字符串字段
#[test]
fn pax_wal_insert_long_string_field() {
    let long_str = "x".repeat(10000);
    let mut fields = HashMap::new();
    fields.insert("content".into(), json!(long_str.clone()));

    let entry = PaxWalEntry {
        table: "docs".into(),
        key: 1,
        op: PaxWalOp::Insert(fields),
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.get("content").unwrap().as_str().unwrap(), long_str);
        }
        _ => panic!("应为 Insert"),
    }
}

/// 大量字段
#[test]
fn pax_wal_insert_many_fields() {
    let mut fields = HashMap::new();
    for i in 0..50 {
        fields.insert(format!("field_{}", i), json!(i));
    }

    let entry = PaxWalEntry {
        table: "wide".into(),
        key: 0,
        op: PaxWalOp::Insert(fields),
    };
    let decoded = PaxWalEntry::decode(&entry.encode()).expect("decode 应成功");
    match decoded.op {
        PaxWalOp::Insert(f) => {
            assert_eq!(f.len(), 50);
            assert_eq!(f.get("field_0").unwrap(), &json!(0));
            assert_eq!(f.get("field_49").unwrap(), &json!(49));
        }
        _ => panic!("应为 Insert"),
    }
}

/// 不同编码产生不同字节序列
#[test]
fn pax_wal_different_entries_produce_different_bytes() {
    let a = PaxWalEntry {
        table: "a".into(),
        key: 1,
        op: PaxWalOp::Delete,
    };
    let b = PaxWalEntry {
        table: "b".into(),
        key: 1,
        op: PaxWalOp::Delete,
    };
    assert_ne!(a.encode(), b.encode());
}

// ═══════════════════════════════════════════════════════════════════
// PaxWalEntry::decode — 错误路径
// ═══════════════════════════════════════════════════════════════════

/// 空数据 → UnexpectedEof
#[test]
fn pax_wal_decode_empty_data_error() {
    let result = PaxWalEntry::decode(&[]);
    assert!(result.is_err());
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
}

/// 仅 1 字节 → tlen 截断
#[test]
fn pax_wal_decode_truncated_tlen() {
    let result = PaxWalEntry::decode(&[0x00]);
    assert!(result.is_err());
}

/// table 长度声明超实际
#[test]
fn pax_wal_decode_table_len_exceeds_data() {
    let mut data = vec![0x10, 0x00]; // tlen=16
    data.extend_from_slice(&1i64.to_le_bytes()); // 假 key
                                                 // table 内容不足 16 字节
    let result = PaxWalEntry::decode(&data);
    assert!(result.is_err());
}

/// key 字段截断
#[test]
fn pax_wal_decode_truncated_key() {
    // tlen=0, 但 key 只有 4 字节（需要 8）
    let mut data = vec![0x00, 0x00]; // tlen=0
    data.extend_from_slice(&[0xFF; 4]); // 仅 4 字节
    let result = PaxWalEntry::decode(&data);
    assert!(result.is_err());
}

/// op tag 缺失
#[test]
fn pax_wal_decode_missing_op_tag() {
    // tlen=0 + key(8) = 10 字节，但无 op tag
    let mut data = vec![0x00, 0x00]; // tlen=0
    data.extend_from_slice(&0i64.to_le_bytes()); // key=0
                                                 // 没有 op tag
    let result = PaxWalEntry::decode(&data);
    assert!(result.is_err());
}

/// 非法 op tag
#[test]
fn pax_wal_decode_invalid_op_tag() {
    let mut data = vec![0x00, 0x00]; // tlen=0
    data.extend_from_slice(&0i64.to_le_bytes()); // key
    data.push(0xFF); // 非法 op tag
    let result = PaxWalEntry::decode(&data);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

/// Insert 字段数量截断
#[test]
fn pax_wal_decode_insert_truncated_field_count() {
    let mut data = vec![0x00, 0x00]; // tlen=0
    data.extend_from_slice(&0i64.to_le_bytes()); // key
    data.push(0x01); // OP_INSERT
    data.push(0x42); // 仅 1 字节（需 2 字节 num_fields）
    let result = PaxWalEntry::decode(&data);
    assert!(result.is_err());
}

/// Insert 字段名截断
#[test]
fn pax_wal_decode_insert_truncated_field_name() {
    let mut data = vec![0x00, 0x00]; // tlen=0
    data.extend_from_slice(&0i64.to_le_bytes()); // key
    data.push(0x01); // OP_INSERT
    data.extend_from_slice(&1u16.to_le_bytes()); // num_fields=1
    data.extend_from_slice(&10u16.to_le_bytes()); // name_len=10 但无后续内容
    let result = PaxWalEntry::decode(&data);
    assert!(result.is_err());
}

/// Insert 字段值 tag 截断
#[test]
fn pax_wal_decode_insert_truncated_value_tag() {
    let mut data = vec![0x00, 0x00]; // tlen=0
    data.extend_from_slice(&0i64.to_le_bytes()); // key
    data.push(0x01); // OP_INSERT
    data.extend_from_slice(&1u16.to_le_bytes()); // num_fields=1
    data.extend_from_slice(&1u16.to_le_bytes()); // name_len=1
    data.push(b'x'); // name="x"
                     // 值 tag 缺失
    let result = PaxWalEntry::decode(&data);
    assert!(result.is_err());
}

/// 非法 value tag（在 Insert 字段内）
#[test]
fn pax_wal_decode_insert_invalid_value_tag() {
    let mut data = vec![0x00, 0x00]; // tlen=0
    data.extend_from_slice(&0i64.to_le_bytes()); // key
    data.push(0x01); // OP_INSERT
    data.extend_from_slice(&1u16.to_le_bytes()); // num_fields=1
    data.extend_from_slice(&1u16.to_le_bytes()); // name_len=1
    data.push(b'x'); // name="x"
    data.push(0xFF); // 非法 value tag
    let result = PaxWalEntry::decode(&data);
    assert!(result.is_err());
}

// ═══════════════════════════════════════════════════════════════════
// ChangeNotification
// ═══════════════════════════════════════════════════════════════════

/// ChangeNotification 构造与字段
#[test]
fn change_notification_construction() {
    let notif = ChangeNotification {
        table: "items".into(),
        key: 42,
        op: PaxWalOp::Delete,
        lsn: 100,
    };
    assert_eq!(notif.table, "items");
    assert_eq!(notif.key, 42);
    assert!(matches!(notif.op, PaxWalOp::Delete));
    assert_eq!(notif.lsn, 100);
}

/// ChangeNotification Clone + Debug
#[test]
fn change_notification_clone_and_debug() {
    let n1 = ChangeNotification {
        table: "t".into(),
        key: 1,
        op: PaxWalOp::Delete,
        lsn: 0,
    };
    let n2 = n1.clone();
    assert_eq!(n1.table, n2.table);
    assert_eq!(n1.key, n2.key);
    assert_eq!(n1.lsn, n2.lsn);
    // Debug 不 panic
    let _ = format!("{:?}", n1);
}

// ═══════════════════════════════════════════════════════════════════
// ChangeSubscriber trait
// ═══════════════════════════════════════════════════════════════════

/// ChangeSubscriber trait 实现
#[test]
fn change_subscriber_trait_impl() {
    use std::sync::Mutex;

    struct TestSubscriber {
        events: Mutex<Vec<ChangeNotification>>,
    }

    impl ChangeSubscriber for TestSubscriber {
        fn on_change(&self, event: &ChangeNotification) {
            self.events.lock().unwrap().push(event.clone());
        }
    }

    let sub = TestSubscriber {
        events: Mutex::new(Vec::new()),
    };

    let event = ChangeNotification {
        table: "test".into(),
        key: 1,
        op: PaxWalOp::Delete,
        lsn: 5,
    };
    sub.on_change(&event);
    sub.on_change(&event);

    let events = sub.events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].lsn, 5);
}
