use crate::protocol::operation::DsqpOperation;
use crate::protocol::{DsqpRequest, OrderBy, Pagination, SortDirection};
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
        table_name: "sel".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("sel".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    for i in 1..=5i64 {
        let _ = e.storage.replace_binary(
            "sel",
            i,
            &[
                pks_common::value::CompactValue::I64(i),
                pks_common::value::CompactValue::I64(i * 10),
            ],
        );
    }
    e
}

fn sel_req(filters: HashMap<String, Value>, pagination: Option<Pagination>, order_by: Vec<OrderBy>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel".into(),
        via: HashMap::new(),
        data: json!({}),
        filters,
        pagination,
        order_by,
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

fn ids(resp: &crate::protocol::DsqpResponse) -> Vec<i64> {
    resp.data
        .iter()
        .filter_map(|r| r.get("id").and_then(|v| v.as_i64()))
        .collect()
}

#[test]
fn full_scan_returns_all() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e.execute(&sel_req(HashMap::new(), None, vec![])).expect("全表");
        assert_eq!(resp.total, Some(5));
    })
}

#[test]
fn pk_point_lookup_short_circuit() {
    // P0 主键点查短路
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&sel_req(HashMap::from([("id".to_string(), json!(3))]), None, vec![]))
            .expect("点查");
        assert_eq!(resp.total, Some(1));
        assert_eq!(ids(&resp), vec![3]);
    })
}

#[test]
fn range_filter_with_operators() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&sel_req(
                HashMap::from([("v".to_string(), json!({"$gte": 30, "$lt": 50}))]),
                None,
                vec![],
            ))
            .expect("范围查");
        assert_eq!(ids(&resp), vec![3, 4], "v∈[30,50)");
    })
}

#[test]
fn pagination_limit_offset() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&sel_req(
                HashMap::new(),
                Some(Pagination { limit: 2, offset: 2 }),
                vec![OrderBy { field: "id".into(), direction: SortDirection::Asc, nulls_first: None }],
            ))
            .expect("分页");
        // id 升序 offset=2 limit=2 → 3,4（total 仍是全量 5）
        assert_eq!(resp.data.len(), 2);
        let mut got = ids(&resp);
        got.sort_unstable();
        assert_eq!(got, vec![3, 4]);
    })
}

#[test]
fn order_by_desc_full() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&sel_req(
                HashMap::new(),
                None,
                vec![OrderBy { field: "id".into(), direction: SortDirection::Desc, nulls_first: None }],
            ))
            .expect("降序");
        assert_eq!(ids(&resp), vec![5, 4, 3, 2, 1]);
    })
}

#[test]
fn projection_fields_subset() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = sel_req(HashMap::new(), None, vec![]);
        r.fields = HashMap::from([("sel".to_string(), vec!["id".to_string()])]);
        let resp = e.execute(&r).expect("投影");
        assert!(!resp.data.is_empty());
        // 只投影 id：行不含 v
        assert!(resp.data.iter().all(|row| !row.contains_key("v")), "v 被裁剪");
    })
}

#[test]
fn ne_operator_excludes() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&sel_req(
                HashMap::from([("id".to_string(), json!({"$ne": 3}))]),
                None,
                vec![],
            ))
            .expect("$ne");
        assert_eq!(ids(&resp).len(), 4, "排除 id=3");
    })
}
