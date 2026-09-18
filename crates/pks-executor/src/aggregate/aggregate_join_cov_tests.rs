//! aggregate/mod.rs 补缺单元测试（plan41.1 P0 批次M：JOIN 聚合路由 +
//! count(*) 快速路径 + GROUP BY/HAVING）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::registry::register_entity;
use pks_common::entity::{AccessLevel, EntityDef, FieldDef, FieldType, RelationDef};
use pks_common::protocol_types::types::{AggregateField, AggregateFunction, AggregateSpec};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// 双表夹具：users(id, name) ← orders(id, user_id, amount)
fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let mut users = EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    users.relations.insert(
        "orders".into(),
        RelationDef {
            target_table: "orders".into(),
            key: "id".into(),
            target_key: "user_id".into(),
            access: AccessLevel::Auto,
        },
    );
    let orders = EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "amount".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    register_entity(&e.entity_graph, &e.relation_graph, users);
    register_entity(&e.entity_graph, &e.relation_graph, orders);
    let _ = e.storage.create_table(&e.entity_graph.get("users").unwrap().clone());
    let _ = e.storage.create_table(&e.entity_graph.get("orders").unwrap().clone());
    for (k, name) in [(1i64, "alice"), (2, "bob"), (3, "carol")] {
        let _ = e.storage.replace_binary(
            "users",
            k,
            &[
                pks_common::value::CompactValue::I64(k),
                pks_common::value::CompactValue::String(name.into()),
            ],
        );
    }
    // orders: alice×2 (100, 250), bob×1 (50)
    for (k, uid, amt) in [(1i64, 1i64, 100i64), (2, 1, 250), (3, 2, 50)] {
        let _ = e.storage.replace_binary(
            "orders",
            k,
            &[
                pks_common::value::CompactValue::I64(k),
                pks_common::value::CompactValue::I64(uid),
                pks_common::value::CompactValue::I64(amt),
            ],
        );
    }
    e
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

fn agg_req(table: &str, agg: AggregateSpec, filters: serde_json::Value) -> DsqpRequest {
    let mut r = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: table.into(),
        ..Default::default()
    };
    r.aggregate = Some(agg);
    if let Value::Object(map) = filters {
        r.filters = map.into_iter().collect();
    }
    r
}

fn count_star() -> AggregateSpec {
    AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Count,
            field: Some("*".into()),
            alias: None,
        }],
        group_by: vec![],
        having: HashMap::new(),
    }
}

#[test]
fn count_star_fast_path() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e.execute(&agg_req("users", count_star(), json!({}))).expect("count");
        assert_eq!(resp.status, "success");
        let s = serde_json::to_string(&resp.data).unwrap();
        assert!(s.contains('3'), "users 3 行: {s}");
    })
}

#[test]
fn group_by_sum_with_having() {
    let e = executor();
    as_admin(&e, |e| {
        let agg = AggregateSpec {
            aggregates: vec![
                AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("amount".into()),
                    alias: Some("total".into()),
                },
                AggregateField {
                    function: AggregateFunction::Count,
                    field: None,
                    alias: Some("cnt".into()),
                },
            ],
            group_by: vec!["user_id".into()],
            having: HashMap::from([("total".to_string(), json!({"$gt": 100}))]),
        };
        let resp = e.execute(&agg_req("orders", agg, json!({}))).expect("group by");
        // 两组：u1 total=350（留），u2 total=50（HAVING $gt 100 剔除）
        assert_eq!(resp.data.len(), 1, "HAVING 过滤后一组: {:?}", resp.data);
        assert_eq!(resp.data[0].get("total"), Some(&json!(350.0)), "聚合值为 f64");
        assert_eq!(resp.data[0].get("cnt"), Some(&json!(2)), "count 聚合为整型（Sum 才走浮点）");
    })
}

#[test]
fn join_aggregate_route_groups_over_joined_rows() {
    let e = executor();
    as_admin(&e, |e| {
        // 跨表聚合：users JOIN orders 按 name 分组 count
        let agg = AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: None,
                alias: Some("orders_cnt".into()),
            }],
            group_by: vec!["name".into()],
            having: HashMap::new(),
        };
        let mut r = agg_req("users", agg, json!({}));
        r.filters = json!({"orders": {}}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&r).expect("join aggregate");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        // JOIN 展开 3 行（alice×2 + bob×1；carol 无订单 inner join 无行）→ 按 name 两组
        assert_eq!(resp.data.len(), 2, "按 name 两组: {:?}", resp.data);
        let s = serde_json::to_string(&resp.data).unwrap();
        assert!(s.contains("alice") && s.contains("bob"), "{s}");
        let alice = resp
            .data
            .iter()
            .find(|row| row.get("name").and_then(|v| v.as_str()) == Some("alice"))
            .unwrap();
        assert_eq!(alice.get("orders_cnt"), Some(&json!(2)), "alice 两订单");
    })
}

#[test]
fn aggregate_missing_spec_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let r = DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "users".into(),
            ..Default::default()
        };
        let err = e.execute(&r).expect_err("缺 aggregate spec 必须拒");
        assert!(err.to_string().contains("aggregate spec"), "{err}");
    })
}

#[test]
fn sum_min_max_over_orders() {
    let e = executor();
    as_admin(&e, |e| {
        let agg = AggregateSpec {
            aggregates: vec![
                AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("amount".into()),
                    alias: None,
                },
                AggregateField {
                    function: AggregateFunction::Min,
                    field: Some("amount".into()),
                    alias: None,
                },
                AggregateField {
                    function: AggregateFunction::Max,
                    field: Some("amount".into()),
                    alias: None,
                },
            ],
            group_by: vec![],
            having: HashMap::new(),
        };
        let resp = e.execute(&agg_req("orders", agg, json!({}))).expect("sum/min/max");
        let row = &resp.data[0];
        assert_eq!(row.get("Sum_amount"), Some(&json!(400.0)));
        assert_eq!(row.get("Min_amount"), Some(&json!(50.0)));
        assert_eq!(row.get("Max_amount"), Some(&json!(250.0)));
    })
}
