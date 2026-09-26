use crate::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// 两表 harness：dup（重复值面，distinct 用）+ sel（标准 5 行面）
fn executor_with_dup() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "dup".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "grp".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("dup".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    // grp 值 a,b,a,c,b → distinct grp = 3 行
    for (i, g) in [(1i64, "a"), (2, "b"), (3, "a"), (4, "c"), (5, "b")] {
        let _ = e.storage.replace_binary(
            "dup",
            i,
            &[
                pks_common::value::CompactValue::I64(i),
                pks_common::value::CompactValue::SmallStr(
                    pks_common::value::SmallStr::new(g).unwrap(),
                ),
            ],
        );
    }
    e
}

fn dup_req() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "dup".into(),
        via: HashMap::new(),
        data: json!({}),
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

#[test]
fn distinct_dedups_before_pagination() {
    let e = executor_with_dup();
    as_admin(&e, |e| {
        let mut r = dup_req();
        r.distinct = true;
        r.fields = HashMap::from([("dup".to_string(), vec!["grp".to_string()])]);
        let resp = e.execute(&r).expect("distinct");
        // grp 投影后 a,b,a,c,b → 3 行；total 也是去重后计数（distinct 后
        // 分页前记录——A69 契约）
        assert_eq!(resp.data.len(), 3);
        assert_eq!(resp.total, Some(3), "total = 去重后行数");
        let mut grps: Vec<String> = resp
            .data
            .iter()
            .filter_map(|row| row.get("grp").and_then(|v| v.as_str().map(String::from)))
            .collect();
        grps.sort();
        assert_eq!(grps, vec!["a", "b", "c"]);
    })
}

#[test]
fn distinct_off_keeps_duplicates() {
    let e = executor_with_dup();
    as_admin(&e, |e| {
        let mut r = dup_req();
        r.fields = HashMap::from([("dup".to_string(), vec!["grp".to_string()])]);
        let resp = e.execute(&r).expect("no distinct");
        assert_eq!(resp.data.len(), 5, "不去重全保留");
    })
}

#[test]
fn pagination_echoes_page_and_page_size() {
    // ADR-010 分页回显契约：显式分页时 page/page_size 必回填
    let e = executor_with_dup();
    as_admin(&e, |e| {
        let mut r = dup_req();
        r.pagination = Some(Pagination { limit: 2, offset: 2 });
        r.order_by = vec![OrderBy { field: "id".into(), direction: SortDirection::Asc, nulls_first: None }];
        let resp = e.execute(&r).expect("分页回显");
        assert_eq!(resp.data.len(), 2);
        assert_eq!(resp.page_size, Some(2), "page_size 回显");
        assert_eq!(resp.page, Some(2), "offset=2/limit=2 → page 2");
        assert_eq!(resp.total, Some(5), "total 仍是全量");
    })
}

#[test]
fn no_pagination_no_echo_fields() {
    // 无显式分页：page/page_size 不回填（默认 None——不撒谎）
    let e = executor_with_dup();
    as_admin(&e, |e| {
        let resp = e.execute(&dup_req()).expect("无分页");
        assert_eq!(resp.page, None);
        assert_eq!(resp.page_size, None);
    })
}

#[test]
fn multi_key_sort_secondary_field() {
    // grp asc + id desc：a 组内 id 降序（3,1），b 组（5,2），c 组（4）
    let e = executor_with_dup();
    as_admin(&e, |e| {
        let mut r = dup_req();
        r.order_by = vec![
            OrderBy { field: "grp".into(), direction: SortDirection::Asc, nulls_first: None },
            OrderBy { field: "id".into(), direction: SortDirection::Desc, nulls_first: None },
        ];
        let resp = e.execute(&r).expect("多键排序");
        let ids: Vec<i64> = resp
            .data
            .iter()
            .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
            .collect();
        assert_eq!(ids, vec![3, 1, 5, 2, 4], "grp asc 主序 + id desc 次序");
    })
}

#[test]
fn in_operator_membership() {
    let e = executor_with_dup();
    as_admin(&e, |e| {
        let mut r = dup_req();
        r.filters = HashMap::from([(
            "grp".to_string(),
            json!({"$in": ["a", "c"]}),
        )]);
        let resp = e.execute(&r).expect("$in");
        let mut ids: Vec<i64> = resp
            .data
            .iter()
            .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![1, 3, 4], "$in a,c 命中三行");
    })
}

#[test]
fn pk_short_circuit_rechecks_non_pk_filters() {
    // 安全修复回归锚：PK 点查命中后非 PK 过滤条件必须二次校验——
    // {"id":3, "grp":{"$ne":"a"}} 中 id=3 的行 grp="a"，$ne 不满足 → 空集
    let e = executor_with_dup();
    as_admin(&e, |e| {
        let mut r = dup_req();
        r.filters = HashMap::from([
            ("id".to_string(), json!(3)),
            ("grp".to_string(), json!({"$ne": "a"})),
        ]);
        let resp = e.execute(&r).expect("短路+复核");
        assert_eq!(resp.data.len(), 0, "PK 命中但 grp=$ne a 不满足 → 拒绝该行");
        assert_eq!(resp.total, Some(0));
    })
}

#[test]
fn pk_short_circuit_allows_matching_non_pk_filters() {
    // 对照面：id=3 + grp=$ne "b"（grp 实为 a，满足）→ 命中
    let e = executor_with_dup();
    as_admin(&e, |e| {
        let mut r = dup_req();
        r.filters = HashMap::from([
            ("id".to_string(), json!(3)),
            ("grp".to_string(), json!({"$ne": "b"})),
        ]);
        let resp = e.execute(&r).expect("短路通过");
        assert_eq!(resp.data.len(), 1);
        assert_eq!(
            resp.data[0].get("id").and_then(|v| v.as_i64()),
            Some(3)
        );
    })
}
