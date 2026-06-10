/// Change events for Observe/Subscribe
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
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
