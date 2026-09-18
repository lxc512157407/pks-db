//! actuate.rs 补缺单元测试（plan41.1 P0 批次I：trigger/script 执行与懒建表面）。
//!
//! 既有测试盖 notify 通道/危险名校验/payload 上限；本文件补 execute_trigger
//! 全分支（空名拒/懒建 trigger_log/registered 双态）与 execute_script 的
//! 沙箱放行 + script_log 懒建路径、ensure_actuate_log_table 幂等。

use super::DsqpExecutor;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    DsqpExecutor::new(Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    ))
}

#[test]
fn trigger_empty_name_rejected() {
    let e = executor();
    let err = e
        .execute_trigger("", &json!({"k": 1}))
        .expect_err("空 trigger 名必须拒绝");
    assert!(err.to_string().contains("name"), "{err}");
}

#[test]
fn trigger_fires_and_lazily_creates_log_table() {
    let e = executor();
    let out = e.execute_trigger("on_order_created", &json!({"order": 42})).expect("触发");
    assert_eq!(out["status"], "fired");
    assert_eq!(out["trigger"], "on_order_created");
    assert_eq!(out["registered"], false, "未注册触发器 → registered=false");
    // 懒建生效：trigger_log 进 entity_graph 且行已落
    assert!(e.entity_graph.get("trigger_log").is_some(), "冷库首用懒建 trigger_log");
    let key = out["log_key"].as_i64().expect("log_key");
    let row = e.storage.get("trigger_log", key).unwrap().expect("log row");
    let tn = row.get("trigger_name").map(|v| v.to_json_value());
    assert_eq!(tn, Some(json!("on_order_created")));
}

#[test]
fn trigger_registered_flag_true_when_registered() {
    let e = executor();
    // 预注册：trigger_registry 表 + 同名条目
    let entity = pks_common::entity::EntityDef {
        table_name: "trigger_registry".into(),
        fields: vec![pks_common::entity::FieldDef {
            name: "name".into(),
            field_type: pks_common::entity::FieldType::String,
            ..Default::default()
        }],
        ..Default::default()
    };
    let _ = e.storage.create_table(&entity);
    e.storage
        .insert("trigger_registry", 1, HashMap::from([("name".to_string(), json!("on_user_signup"))]))
        .expect("register trigger");

    let out = e.execute_trigger("on_user_signup", &json!({})).expect("触发");
    assert_eq!(out["registered"], true, "已注册触发器 → registered=true");
}

#[test]
fn trigger_fires_are_idempotent_per_call() {
    let e = executor();
    let o1 = e.execute_trigger("t", &json!({})).expect("第一次");
    let o2 = e.execute_trigger("t", &json!({})).expect("第二次");
    assert_ne!(o1["log_key"], o2["log_key"], "每次触发独立落行");
}

#[test]
fn ensure_actuate_log_table_idempotent() {
    let e = executor();
    e.ensure_actuate_log_table("notif_log_x", &["channel"], &["sent"], &["fired_at"]).expect("首建");
    e.ensure_actuate_log_table("notif_log_x", &["channel"], &["sent"], &["fired_at"]).expect("重复调用幂等");
    assert!(e.entity_graph.get("notif_log_x").is_some());
    // 字段形态：id PK + string/bool/i64 三类
    let entity = e.entity_graph.get("notif_log_x").unwrap();
    let names: Vec<&str> = entity.fields.iter().map(|f| f.name.as_str()).collect();
    for expect in ["id", "channel", "sent", "fired_at"] {
        assert!(names.contains(&expect), "缺列 {expect}: {names:?}");
    }
}

#[test]
fn script_executes_and_lazily_creates_script_log() {
    let e = executor();
    // 无沙箱策略（空 sandbox）→ 放行
    let out = e.execute_script("cleanup_tmp", &json!({"older_than": 7})).expect("执行");
    assert_eq!(out["status"], "executed", "{out}");
    assert_eq!(out["script"], "cleanup_tmp", "{out}");
    assert!(e.entity_graph.get("script_log").is_some(), "懒建 script_log");
}
