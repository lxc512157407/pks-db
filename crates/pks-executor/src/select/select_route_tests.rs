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

// F12（wire_compare 2026-10-07）：pgwire 文本参数代换产物 = 字符串探针打 INT 列
// （`WHERE id = '5000'`）。scan/eq_json 已修，此处验证 executor 完整 select 链
// （含 PK 短路/GSI/scan 调度）对字符串探针不静默丢行。
#[test]
fn select_string_probe_on_pk_int_column() {
    let e = executor();
    let mut f = HashMap::new();
    f.insert("id".into(), json!("3"));
    let resp = as_admin(&e, |e| e.execute(&sel_req(f, None, vec![])).expect("exec"));
    assert_eq!(resp.status, "success", "resp error: {:?}", resp.error);
    assert_eq!(resp.total, Some(1), "字符串探针 '3' 须命中 I64 主键行");

    // 数值探针对照（原行为不回归）
    let mut f2 = HashMap::new();
    f2.insert("id".into(), json!(3));
    let resp2 = as_admin(&e, |e| e.execute(&sel_req(f2, None, vec![])).expect("exec2"));
    assert_eq!(resp2.total, Some(1));
}

// F14（wire_compare 2026-10-07）：数字字符串探针必须走 PK O(1) 短路而非全表扫
// （实测 '4321' 10.9ms vs 裸值 0.26ms——as_i64 对字符串 None 回退 scan 全表）。
#[test]
fn pk_short_circuit_accepts_numeric_string_probe() {
    let e = executor();
    // extract_pk_key：字符串数字与数值探针等价
    let mut f = HashMap::new();
    f.insert("id".into(), json!("3"));
    let key = e.extract_pk_key("sel", &f);
    assert_eq!(key, Some(3), "字符串探针 '3' 必须提取出 PK i64");
    // 非数字字符串不是 PK（None，回退普通过滤语义）
    let mut f2 = HashMap::new();
    f2.insert("id".into(), json!("abc"));
    assert_eq!(e.extract_pk_key("sel", &f2), None);
    // try_pk_lookup 直达
    let row = as_admin(&e, |e| e.try_pk_lookup("sel", &f));
    assert!(row.is_ok_and(|r| r.is_some()), "字符串探针走 PK 点查");
}

// F7'（wire_compare 2026-10-07 v4）：显式事务读己写——UPDATE 挂工作集后，
// 同事务 SELECT 同 key 必须读到 pending 行（autocommit 语义对照组不变）。
#[test]
fn txn_update_then_select_reads_own_write() {
    let e = executor();

    // 开事务（同 pgwire run_txn：executor Begin 产 txn_id）
    let begin = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: String::new(),
        via: HashMap::new(),
        data: json!({}),
        filters: HashMap::new(),
        ..Default::default()
    };
    let resp = as_admin(&e, |e| e.execute(&begin).expect("begin"));
    let txn_id = resp.data.first()
        .and_then(|m| m.get("transaction_id"))
        .and_then(|v| v.as_str())
        .expect("txn_id in begin resp")
        .to_string();

    // UPDATE id=3 挂工作集（via.transaction_id）
    let mut f = HashMap::new();
    f.insert("id".into(), json!(3));
    let up_req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "sel".into(),
        via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
        data: json!({"v": 999}),
        filters: f.clone(),
        ..Default::default()
    };
    let up = as_admin(&e, |e| e.execute(&up_req).expect("update"));
    assert_eq!(up.rows_affected, Some(1), "update 匹配 1 行");

    // 同事务 SELECT 同 key：必须读到 v=999（read-your-writes）
    let sel = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel".into(),
        via: HashMap::from([("transaction_id".to_string(), txn_id.clone())]),
        data: json!({}),
        filters: f,
        ..Default::default()
    };
    let sr = as_admin(&e, |e| e.execute(&sel).expect("select"));
    assert_eq!(sr.total, Some(1), "事务内 SELECT 须命中 pending 行，实得 {:?}", sr.data);
    assert_eq!(sr.data.first().and_then(|m| m.get("v")).and_then(|v| v.as_i64()), Some(999));
}
