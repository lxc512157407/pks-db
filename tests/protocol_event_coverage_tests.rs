//! protocol/event.rs 覆盖率驱动测试
//!
//! 对标源文件：src/protocol/event.rs（ChangeEvent / ChangeEventType）。
//! 覆盖目标：100%（所有可达 public API：枚举 3 变体 + 结构体 + to_value 方法）。
//!
//! 关键点：
//! - ChangeEventType 默认 serde 序列化为大写首字母（"Insert"/"Update"/"Delete"），
//!   无 #[serde(rename)]；而 to_value() 手工映射为小写字符串。
//!   测试精确反映这一差异，不造假对齐。
//! - to_value() 三分支 match 全覆盖。
//! - ChangeEvent serde roundtrip 与 to_value 字段一致性（proptest 不变量）。

use pks_db::protocol::event::{ChangeEvent, ChangeEventType};
use proptest::prelude::*;
use serde_json::json;
use std::collections::HashMap;

// ====================================================================
// ChangeEventType — 枚举序列化 / PartialEq / 反序列化
// ====================================================================

/// 默认 serde 序列化（无 rename）产出大写首字母字符串变体。
#[test]
fn event_type_serializes_capitalized_by_default() {
    // Arrange — 三变体
    let cases = [
        (ChangeEventType::Insert, "Insert"),
        (ChangeEventType::Update, "Update"),
        (ChangeEventType::Delete, "Delete"),
    ];

    for (variant, expected) in cases {
        // Act
        let v = serde_json::to_value(variant.clone()).expect("序列化失败");

        // Assert — 精确字符串
        assert_eq!(
            v,
            json!(expected),
            "变体 {:?} 应序列化为 {}",
            variant,
            expected
        );
    }
}

/// serde 反序列化 roundtrip 保持变体相等（PartialEq）。
#[test]
fn event_type_serde_roundtrip_preserves_variant() {
    // Arrange
    let variants = [
        ChangeEventType::Insert,
        ChangeEventType::Update,
        ChangeEventType::Delete,
    ];

    for v in variants {
        // Act
        let s = serde_json::to_string(&v).expect("序列化失败");
        let back: ChangeEventType = serde_json::from_str(&s).expect("反序列化失败");

        // Assert — PartialEq 相等
        assert_eq!(back, v, "roundtrip 后应相等");
        assert_eq!(
            format!("{:?}", back),
            format!("{:?}", v),
            "Debug 输出应一致"
        );
    }
}

/// PartialEq 语义：相同变体相等，不同变体不等（全组合）。
#[test]
fn event_type_partialeq_distinct_variants() {
    // Arrange
    let insert = ChangeEventType::Insert;
    let update = ChangeEventType::Update;
    let delete = ChangeEventType::Delete;

    // Assert — 自反性
    assert_eq!(insert, ChangeEventType::Insert);
    assert_eq!(update, ChangeEventType::Update);
    assert_eq!(delete, ChangeEventType::Delete);

    // Assert — 对称不等（全 3 对）
    assert_ne!(insert, update);
    assert_ne!(insert, delete);
    assert_ne!(update, delete);
}

/// Clone 产出独立但相等的副本。
#[test]
fn event_type_clone_is_equal() {
    // Arrange
    let original = ChangeEventType::Update;

    // Act
    let cloned = original.clone();

    // Assert
    assert_eq!(cloned, original);
}

// ====================================================================
// ChangeEvent::to_value — 三变体 event_type 字符串映射 + 全字段精确
// ====================================================================

/// Insert 变体：to_value 的 event_type 字段映射为小写 "insert"，其余字段原样保留。
#[test]
fn change_event_to_value_insert_maps_all_fields() {
    // Arrange
    let mut data = HashMap::new();
    data.insert("name".to_string(), json!("alice"));
    data.insert("age".to_string(), json!(30));
    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "users".to_string(),
        id: 42,
        data,
        timestamp: 1_700_000_000,
    };

    // Act
    let v = event.to_value();

    // Assert — event_type 小写映射（与 serde 默认 "Insert" 不同）
    assert_eq!(v["event_type"], json!("insert"));
    assert_eq!(v["table"], json!("users"));
    assert_eq!(v["id"], json!(42));
    assert_eq!(v["timestamp"], json!(1_700_000_000));
    // Assert — data Object 两个键
    assert_eq!(v["data"]["name"], json!("alice"));
    assert_eq!(v["data"]["age"], json!(30));
    assert_eq!(v["data"].as_object().map(|m| m.len()), Some(2));
}

/// Update 变体：event_type 映射为 "update"。
#[test]
fn change_event_to_value_update_maps_lowercase() {
    // Arrange
    let event = ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "orders".to_string(),
        id: 7,
        data: HashMap::new(),
        timestamp: 99,
    };

    // Act
    let v = event.to_value();

    // Assert
    assert_eq!(v["event_type"], json!("update"));
    assert_eq!(v["table"], json!("orders"));
    assert_eq!(v["id"], json!(7));
    assert_eq!(v["timestamp"], json!(99));
    // Assert — 空 data 映射为空 Object
    assert_eq!(v["data"].as_object().map(|m| m.len()), Some(0));
}

/// Delete 变体：event_type 映射为 "delete"。
#[test]
fn change_event_to_value_delete_maps_lowercase() {
    // Arrange
    let event = ChangeEvent {
        event_type: ChangeEventType::Delete,
        table: "logs".to_string(),
        id: -1,
        data: HashMap::new(),
        timestamp: 0,
    };

    // Act
    let v = event.to_value();

    // Assert
    assert_eq!(v["event_type"], json!("delete"));
    assert_eq!(v["id"], json!(-1), "负 id 应原样保留");
    assert_eq!(v["timestamp"], json!(0), "timestamp=0 边界应保留");
}

/// to_value 返回的 Value 是独立副本：修改返回值不影响原事件（语义安全）。
#[test]
fn change_event_to_value_returns_owned_independent_value() {
    // Arrange
    let mut data = HashMap::new();
    data.insert("k".to_string(), json!(1));
    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "t".to_string(),
        id: 1,
        data,
        timestamp: 1,
    };

    // Act — 取出 to_value 并丢弃
    let v1 = event.to_value();
    {
        // 模拟外部修改返回值，确认不影响后续再次 to_value
        let mut v2 = event.to_value();
        v2["id"] = json!(999);
    }

    // Assert — 再次 to_value 仍是原始值
    let v3 = event.to_value();
    assert_eq!(v3["id"], json!(1));
    assert_eq!(v1["id"], json!(1), "原返回值不受其他返回值修改影响");
}

// ====================================================================
// 边界：空 data / timestamp=0 / 负 id / 大 timestamp
// ====================================================================

/// 空 data HashMap 映射为空 JSON Object。
#[test]
fn change_event_to_value_empty_data_yields_empty_object() {
    // Arrange
    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "t".to_string(),
        id: 0,
        data: HashMap::new(),
        timestamp: 0,
    };

    // Act
    let v = event.to_value();

    // Assert — data 是 Object 且为空
    assert!(v["data"].is_object(), "data 应为 Object");
    assert_eq!(v["data"].as_object().unwrap().len(), 0);
    assert_eq!(v["id"], json!(0), "id=0 边界保留");
}

/// 极大 timestamp (u64::MAX) 原样保留。
#[test]
fn change_event_to_value_max_timestamp_preserved() {
    // Arrange
    let event = ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "t".to_string(),
        id: 1,
        data: HashMap::new(),
        timestamp: u64::MAX,
    };

    // Act
    let v = event.to_value();

    // Assert
    assert_eq!(v["timestamp"].as_u64(), Some(u64::MAX));
}

// ====================================================================
// ChangeEvent serde roundtrip（结构体层）
// ====================================================================

/// ChangeEvent 通过 serde_json roundtrip 后，to_value 与直接 to_value 一致。
#[test]
fn change_event_serde_roundtrip_matches_to_value() {
    // Arrange
    let mut data = HashMap::new();
    data.insert("f".to_string(), json!(true));
    let event = ChangeEvent {
        event_type: ChangeEventType::Delete,
        table: "tbl".to_string(),
        id: 123,
        data,
        timestamp: 5,
    };
    let expected_to_value = event.to_value();

    // Act — serde 序列化整个结构体再反序列化
    let s = serde_json::to_string(&event).expect("序列化失败");
    let back: ChangeEvent = serde_json::from_str(&s).expect("反序列化失败");
    let actual_to_value = back.to_value();

    // Assert — 注意：serde 的 event_type 是 "Delete"，to_value 的是 "delete"
    // 两者整体 Value 不相等（反映真实差异），但 table/id/data/timestamp 相等
    assert_eq!(
        actual_to_value["table"], expected_to_value["table"],
        "table roundtrip 一致"
    );
    assert_eq!(
        actual_to_value["id"], expected_to_value["id"],
        "id roundtrip 一致"
    );
    assert_eq!(
        actual_to_value["timestamp"], expected_to_value["timestamp"],
        "timestamp roundtrip 一致"
    );
    assert_eq!(
        actual_to_value["data"]["f"], expected_to_value["data"]["f"],
        "data roundtrip 一致"
    );
    assert_eq!(actual_to_value["event_type"], json!("delete"));
}

/// ChangeEvent 整体 serde_json::to_value 的 event_type 字段为大写（与 to_value 不同）。
#[test]
fn change_event_serde_value_uses_capitalized_event_type() {
    // Arrange
    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "t".to_string(),
        id: 1,
        data: HashMap::new(),
        timestamp: 1,
    };

    // Act — derive(Serialize) 的整体序列化
    let serde_v = serde_json::to_value(&event).expect("序列化失败");
    let method_v = event.to_value();

    // Assert — serde 大写，to_value 小写（确认差异，非 bug）
    assert_eq!(serde_v["event_type"], json!("Insert"));
    assert_eq!(method_v["event_type"], json!("insert"));
    assert_ne!(
        serde_v["event_type"], method_v["event_type"],
        "两种序列化方式的 event_type 字符串应不同"
    );
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

// 任意 ChangeEventType 经 serde roundtrip 后保持 PartialEq 相等。
proptest! {
    #[test]
    fn event_type_roundtrip_always_equal(seed: u8) {
        // Arrange — 用 seed 选变体，保证三变体都被探索
        let original = match seed % 3 {
            0 => ChangeEventType::Insert,
            1 => ChangeEventType::Update,
            _ => ChangeEventType::Delete,
        };

        // Act
        let s = serde_json::to_string(&original).unwrap();
        let back: ChangeEventType = serde_json::from_str(&s).unwrap();

        // Assert
        prop_assert_eq!(back, original);
    }

    /// ChangeEvent::to_value 的 table/id/timestamp 字段恒等于原始输入。
    #[test]
    fn to_value_preserves_scalar_fields(id in -1000i64..1000, ts in 0u64..1_000_000) {
        // Arrange
        let event = ChangeEvent {
            event_type: ChangeEventType::Update,
            table: "ptable".to_string(),
            id,
            data: HashMap::new(),
            timestamp: ts,
        };

        // Act
        let v = event.to_value();

        // Assert
        prop_assert_eq!(v["id"].as_i64(), Some(id));
        prop_assert_eq!(v["timestamp"].as_u64(), Some(ts));
        prop_assert_eq!(&v["table"], &json!("ptable"));
    }

    /// to_value 的 data 字段键数恒等于输入 HashMap 长度。
    #[test]
    fn to_value_data_size_matches_input(n in 0usize..20) {
        // Arrange
        let mut data = HashMap::new();
        for i in 0..n {
            data.insert(format!("k{}", i), json!(i));
        }
        let event = ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "t".to_string(),
            id: 0,
            data,
            timestamp: 0,
        };

        // Act
        let v = event.to_value();

        // Assert
        let obj_len = v["data"].as_object().map(|m| m.len());
        prop_assert_eq!(obj_len, Some(n));
    }
}
