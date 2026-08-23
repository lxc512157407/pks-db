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
