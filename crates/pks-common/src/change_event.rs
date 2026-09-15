//! 变更事件契约类型（Plan34 S3-a5：自 src/protocol/event.rs 下沉）
//!
//! 定位：Observe/Subscribe 事件契约，消费者遍布 protocol/distributed/hooks/
//! storage(observer/materialized_view)/approx——pks-approx 独立前的解耦下沉。
//! 铁律：纯数据类型 + 自包含序列化方法，零业务逻辑。

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ChangeEventType {
    Insert,
    Update,
    Delete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeEvent {
    pub event_type: ChangeEventType,
    pub table: String,
    pub id: i64,
    pub data: HashMap<String, Value>,
    pub timestamp: u64,
}

impl ChangeEvent {
    pub fn to_value(&self) -> Value {
        json!({
            "event_type": match &self.event_type {
                ChangeEventType::Insert => "insert",
                ChangeEventType::Update => "update",
                ChangeEventType::Delete => "delete",
            },
            "table": self.table,
            "id": self.id,
            "data": self.data,
            "timestamp": self.timestamp,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(event_type: ChangeEventType) -> ChangeEvent {
        ChangeEvent {
            event_type,
            table: "users".into(),
            id: 7,
            data: HashMap::from([("name".to_string(), Value::String("alice".into()))]),
            timestamp: 1_700_000_000,
        }
    }

    #[test]
    fn to_value_maps_all_three_event_types() {
        assert_eq!(event(ChangeEventType::Insert).to_value()["event_type"], "insert");
        assert_eq!(event(ChangeEventType::Update).to_value()["event_type"], "update");
        assert_eq!(event(ChangeEventType::Delete).to_value()["event_type"], "delete");
    }

    #[test]
    fn to_value_carries_payload_fields() {
        let v = event(ChangeEventType::Insert).to_value();
        assert_eq!(v["table"], "users");
        assert_eq!(v["id"], 7);
        assert_eq!(v["timestamp"], 1_700_000_000);
        assert_eq!(v["data"]["name"], "alice");
    }

    #[test]
    fn serde_roundtrip_preserves_event() {
        let e = event(ChangeEventType::Update);
        let v = serde_json::to_value(&e).unwrap();
        let back: ChangeEvent = serde_json::from_value(v).unwrap();
        assert_eq!(back.event_type, ChangeEventType::Update);
        assert_eq!(back.table, "users");
        assert_eq!(back.id, 7);
    }

    #[test]
    fn event_type_equality() {
        assert_eq!(ChangeEventType::Insert, ChangeEventType::Insert);
        assert_ne!(ChangeEventType::Insert, ChangeEventType::Delete);
    }
}
