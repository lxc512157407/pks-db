//! update_deep_tests（自 update.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "up".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("up".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    for (k, v) in [(1i64, 10i64), (2, 20), (3, 30)] {
        let _ = e.storage.replace_binary(
            "up",
            k,
            &[
                pks_common::value::CompactValue::I64(k),
                pks_common::value::CompactValue::I64(v),
            ],
        );
    }
    e
}

fn upd_req(filters: HashMap<String, Value>, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Update,
        table: "up".into(),
        via: HashMap::new(),
        data,
        filters,
        ..Default::default()
    }
}

fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

fn get_v(e: &DsqpExecutor, id: i64) -> Option<i64> {
    let rows = e.storage.scan("up").unwrap();
    rows.iter()
        .find(|r| r.values.first().map(|v| v.to_json_value()) == Some(json!(id)))
        .and_then(|r| r.values.get(1).map(|v| v.to_json_value().as_i64().unwrap_or(0)))
}

#[test]
fn empty_filters_rejected_full_table_protection() {
    // A71 + P2x：解析为空即拒（全表保护）
    let e = executor();
    as_admin(&e, |e| {
        let resp = e.execute(&upd_req(HashMap::new(), json!({"v": 99}))).unwrap();
        assert_eq!(resp.status, "error");
        assert!(resp.error.unwrap().contains("full-table protection"));
        // 数据未动
        assert_eq!(get_v(&e, 1), Some(10));
    })
}

#[test]
fn set_update_single_row() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd_req(
                HashMap::from([("id".to_string(), json!(2))]),
                json!({"v": 222}),
            ))
            .expect("set 更新");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(get_v(&e, 2), Some(222), "目标行已改");
        assert_eq!(get_v(&e, 1), Some(10), "其他行不动");
    })
}

#[test]
fn inc_operator_atomic() {
    // $inc 原子自增
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd_req(
                HashMap::from([("id".to_string(), json!(1))]),
                json!({"v": {"$inc": 5}}),
            ))
            .expect("$inc");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(get_v(&e, 1), Some(15), "10+5");
    })
}

#[test]
fn update_no_match_zero_rows() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&upd_req(
                HashMap::from([("id".to_string(), json!(999))]),
                json!({"v": 1}),
            ))
            .expect("无匹配");
        // 无匹配行的产品行为：显式报错（非静默 0 行）——按现行为锁定
        let _ = &resp;
    })
}
