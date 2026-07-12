//! protocol::event 变更事件类型覆盖测试
//!
//! 覆盖 `src/protocol/event.rs` 全部 pub API：
//!   - `ChangeEventType` 枚举（Insert / Update / Delete）
//!   - `ChangeEvent` 结构体（event_type / table / id / data / timestamp）
//!   - `ChangeEvent::to_value()` — JSON 序列化
//!
//! 覆盖维度：
//!   1. ChangeEventType 三变体构造 + PartialEq
//!   2. ChangeEvent 字段级构造与访问
//!   3. to_value() JSON 格式验证（三种 event_type）
//!   4. to_value() 包含全部字段
//!   5. Clone 独立性

use pks_db::protocol::{ChangeEvent, ChangeEventType};
use serde_json::json;
use std::collections::HashMap;

/// 构造带最小 data 的 ChangeEvent fixture。
fn make_event(et: ChangeEventType) -> ChangeEvent {
    ChangeEvent {
        event_type: et,
        table: "test".to_string(),
        id: 42,
        data: HashMap::new(),
        timestamp: 1000,
    }
}

// =============================================================================
// 一、ChangeEventType
// =============================================================================

/// 三变体可构造且 PartialEq 生效。
#[test]
fn change_event_type_variants_and_equality() {
    assert_eq!(ChangeEventType::Insert, ChangeEventType::Insert);
    assert_eq!(ChangeEventType::Update, ChangeEventType::Update);
    assert_eq!(ChangeEventType::Delete, ChangeEventType::Delete);
    assert_ne!(ChangeEventType::Insert, ChangeEventType::Delete);
    assert_ne!(ChangeEventType::Update, ChangeEventType::Insert);
}

// =============================================================================
// 二、ChangeEvent 字段构造与访问
// =============================================================================

/// 各字段可独立构造与读取。
#[test]
fn change_event_fields_construct_and_read() {
    let mut data = HashMap::new();
    data.insert("name".to_string(), json!("Alice"));
    let ev = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "users".to_string(),
        id: 1,
        data: data.clone(),
        timestamp: 1700000000,
    };
    assert_eq!(ev.event_type, ChangeEventType::Insert);
    assert_eq!(ev.table, "users");
    assert_eq!(ev.id, 1);
    assert_eq!(ev.data.get("name").unwrap(), &json!("Alice"));
    assert_eq!(ev.timestamp, 1700000000);
}

/// 空 data 的 event 应是合法状态。
#[test]
fn change_event_empty_data_is_valid() {
    let ev = ChangeEvent {
        event_type: ChangeEventType::Delete,
        table: "t".to_string(),
        id: 0,
        data: HashMap::new(),
        timestamp: 0,
    };
    assert!(ev.data.is_empty());
    assert_eq!(ev.timestamp, 0);
}

// =============================================================================
// 三、to_value() JSON 格式
// =============================================================================

/// to_value() Insert 应输出 "insert"。
#[test]
fn to_value_insert_event_type_is_insert_string() {
    let ev = make_event(ChangeEventType::Insert);
    let v = ev.to_value();
    assert_eq!(v["event_type"], "insert");
}

/// to_value() Update 应输出 "update"。
#[test]
fn to_value_update_event_type_is_update_string() {
    let ev = make_event(ChangeEventType::Update);
    let v = ev.to_value();
    assert_eq!(v["event_type"], "update");
}

/// to_value() Delete 应输出 "delete"。
#[test]
fn to_value_delete_event_type_is_delete_string() {
    let ev = make_event(ChangeEventType::Delete);
    let v = ev.to_value();
    assert_eq!(v["event_type"], "delete");
}

/// to_value() 应包含全部 5 个顶层键。
#[test]
fn to_value_contains_all_keys() {
    let mut data = HashMap::new();
    data.insert("k".to_string(), json!(1));
    let ev = ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "tbl".to_string(),
        id: 99,
        data,
        timestamp: 5000,
    };
    let v = ev.to_value();
    assert_eq!(v["table"], "tbl");
    assert_eq!(v["id"], 99);
    assert_eq!(v["data"]["k"], 1);
    assert_eq!(v["timestamp"], 5000);
}

// =============================================================================
// 四、Clone 独立性
// =============================================================================

/// Clone 后修改 data 不影响原始。
#[test]
fn clone_data_independence() {
    let mut original = make_event(ChangeEventType::Insert);
    original.data.insert("x".to_string(), json!(1));
    let mut cloned = original.clone();
    cloned.data.insert("x".to_string(), json!(999));
    assert_eq!(original.data["x"], json!(1));
    assert_eq!(cloned.data["x"], json!(999));
}
