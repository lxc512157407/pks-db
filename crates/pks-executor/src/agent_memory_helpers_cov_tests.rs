//! agent_memory_helpers 单元测试（plan41.1 P0 批次G：零内嵌测试清偿）。
//!
//! 覆盖：watch push 取件（数字/字符串 subscription_id、缺参拒绝、drain
//! 清队）、watch stop 取消与清理、subscribe pull（表名反查、游标回传、
//! limit）、ChangeEvent 三态行映射。

use super::DsqpExecutor;
use crate::protocol::ChangeEvent;
use crate::protocol::ChangeEventType;
use crate::protocol::ChangeEventType::{Delete, Insert, Update};
use crate::protocol::DsqpRequest;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage);
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity);
    e
}

fn evt(ty: ChangeEventType, table: &str, id: i64, ts: u64) -> ChangeEvent {
    ChangeEvent {
        event_type: ty,
        table: table.into(),
        id,
        data: HashMap::from([("k".to_string(), json!(id))]),
        timestamp: ts,
    }
}

fn push_req(sub_id: Option<String>) -> DsqpRequest {
    let mut data = HashMap::new();
    if let Some(s) = sub_id {
        data.insert("subscription_id".to_string(), json!(s));
    }
    DsqpRequest {
        table: "tx".into(),
        data: json!(data),
        ..Default::default()
    }
}

#[test]
fn watch_push_requires_subscription_id() {
    let e = executor();
    let err = e
        .handle_watch_push(&push_req(None), &HashMap::new())
        .expect_err("缺 subscription_id 必须拒绝");
    assert!(err.to_string().contains("subscription_id"), "{err}");
}

#[test]
fn watch_push_numeric_and_string_ids_drain_queue() {
    let e = executor();
    // 数字 id + 两个事件入队
    let sub = e.observers.register_push_subscription("tx", None).unwrap();
    e.observers.dispatch_event(evt(Insert, "tx", 1, 100));
    e.observers.dispatch_event(evt(Update, "tx", 2, 101));
    assert_eq!(e.observers.has_push_events(sub), 2);

    let mut data = HashMap::new();
    data.insert("subscription_id".to_string(), json!(sub));
    let resp = e.handle_watch_push(&push_req(None), &data).expect("push ok");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(2));
    assert_eq!(resp.data[0].get("events_pushed"), Some(&json!(2)));
    assert_eq!(resp.data[0].get("pending_before"), Some(&json!(2)));
    assert_eq!(e.observers.has_push_events(sub), 0, "drain 清队");
    // 再取：0 事件成功响应
    let resp2 = e.handle_watch_push(&push_req(None), &data).expect("push ok");
    assert_eq!(resp2.total, Some(0));
    assert_eq!(resp2.data[0].get("pending_before"), Some(&json!(0)));

    // 字符串 id 形态（spec 兼容）
    let sub2 = e.observers.register_push_subscription("tx", None).unwrap();
    e.observers.dispatch_event(evt(Delete, "tx", 3, 102));
    let mut data2 = HashMap::new();
    data2.insert("subscription_id".to_string(), json!(sub2.to_string()));
    let resp3 = e.handle_watch_push(&push_req(None), &data2).expect("字符串 id 解析");
    assert_eq!(resp3.total, Some(1));
}

#[test]
fn watch_push_id_from_filters_fallback() {
    let e = executor();
    let sub = e.observers.register_push_subscription("tx", None).unwrap();
    e.observers.dispatch_event(evt(Insert, "tx", 9, 5));
    // data 无 id → filters 兜底
    let mut req = DsqpRequest {
        table: "tx".into(),
        ..Default::default()
    };
    req.filters
        .insert("subscription_id".to_string(), json!(sub));
    let resp = e.handle_watch_push(&req, &HashMap::new()).expect("filters 兜底");
    assert_eq!(resp.total, Some(1));
}

#[test]
fn watch_stop_cancels_and_cleans() {
    let e = executor();
    // 未知订阅：cancelled false 仍成功响应
    let mut unknown = HashMap::new();
    unknown.insert("subscription_id".to_string(), json!(u64::MAX - 1));
    let resp = e.handle_watch_stop(&push_req(None), &unknown).expect("stop ok");
    assert_eq!(resp.data[0].get("cancelled"), Some(&json!(false)));

    // 在册订阅：stop 后队列清理（后续事件不再入队）+ 订阅表名反查清除。
    // 钉死行为：cancelled 标志来自 unregister_observer（按 observer_id 键），
    // 传入 subscription_id 查不到 → 恒 false；真实清理走 cleanup_push_subscription。
    let sub = e.observers.register_push_subscription("tx", None).unwrap();
    let mut data = HashMap::new();
    data.insert("subscription_id".to_string(), json!(sub));
    let resp2 = e.handle_watch_stop(&push_req(None), &data).expect("stop ok");
    assert_eq!(resp2.data[0].get("cancelled"), Some(&json!(false)));
    e.observers.dispatch_event(evt(Insert, "tx", 1, 1));
    assert_eq!(e.observers.has_push_events(sub), 0, "清理后事件不入队");
    assert!(e.observers.subscription_table(sub).is_none());
}

#[test]
fn watch_stop_requires_subscription_id() {
    let e = executor();
    let err = e
        .handle_watch_stop(&push_req(None), &HashMap::new())
        .expect_err("缺 subscription_id 必须拒绝");
    assert!(err.to_string().contains("subscription_id"), "{err}");
}

#[test]
fn subscribe_pull_with_table_and_cursor() {
    let e = executor();
    e.observers.dispatch_event(evt(Insert, "tx", 1, 10));
    e.observers.dispatch_event(evt(Update, "tx", 2, 20));
    e.observers.dispatch_event(evt(Delete, "tx", 3, 30));

    let req = DsqpRequest {
        table: "tx".into(),
        since: Some(0),
        ..Default::default()
    };
    let resp = e.handle_subscribe_pull(&req).expect("pull ok");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(3));
    assert_eq!(resp.operation, "subscribe");
    // 游标回传 = 最大 timestamp
    assert_eq!(resp.latest_id, Some(30));
    // 事件形态：event_type 字符串化
    let types: Vec<String> = resp
        .data
        .iter()
        .filter_map(|r| r.get("event_type").and_then(|v| v.as_str().map(String::from)))
        .collect();
    assert!(types.contains(&"insert".to_string()));
    assert!(types.contains(&"update".to_string()));
    assert!(types.contains(&"delete".to_string()));
}

#[test]
fn subscribe_pull_since_filters_and_limit() {
    let e = executor();
    for ts in [1u64, 2, 3, 4] {
        e.observers.dispatch_event(evt(Insert, "tx", ts as i64, ts));
    }
    // since=2：只取 ts>2（严格大于语义见 observer pull_events）
    let req = DsqpRequest {
        table: "tx".into(),
        since: Some(2),
        ..Default::default()
    };
    let resp = e.handle_subscribe_pull(&req).expect("pull ok");
    assert_eq!(resp.total, Some(2), "since 过滤: {:?}", resp.data);

    // limit 收窄
    let mut req2 = DsqpRequest {
        table: "tx".into(),
        since: Some(0),
        ..Default::default()
    };
    req2.pagination = Some(pks_common::protocol_types::types::Pagination {
        limit: 2,
        offset: 0,
    });
    let resp2 = e.handle_subscribe_pull(&req2).expect("pull ok");
    assert_eq!(resp2.total, Some(2), "limit 收窄");
}

#[test]
fn subscribe_pull_resolves_table_from_subscription() {
    let e = executor();
    let sub = e.observers.register_push_subscription("tx", None).unwrap();
    e.observers.dispatch_event(evt(Insert, "tx", 7, 7));
    // spec §2.8：poll wire 只带 subscription_id 不带 table → 反查表名
    let mut req = DsqpRequest {
        table: String::new(),
        since: Some(0),
        ..Default::default()
    };
    req.data = json!({"subscription_id": sub});
    let resp = e.handle_subscribe_pull(&req).expect("反查 pull");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.table, "tx", "响应回填反查到的表名");
}

#[test]
fn change_event_to_row_three_states() {
    let ins = DsqpExecutor::change_event_to_row(&evt(Insert, "t", 1, 9));
    assert_eq!(ins.get("event_type"), Some(&json!("insert")));
    let upd = DsqpExecutor::change_event_to_row(&evt(Update, "t", 2, 9));
    assert_eq!(upd.get("event_type"), Some(&json!("update")));
    let del = DsqpExecutor::change_event_to_row(&evt(Delete, "t", 3, 9));
    assert_eq!(del.get("event_type"), Some(&json!("delete")));
    assert_eq!(del.get("timestamp"), Some(&json!(9)));
    assert_eq!(del.get("id"), Some(&json!(3)));
}
