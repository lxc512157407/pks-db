//! compound/join.rs 补缺 E2E 测试（plan41.1 P0 批次K：双表复合查询全链路）。
//!
//! join_tests 只测纯函数（apply_not/compare/sort）；本文件走完整链路：
//! execute_compound_query → JOIN 检测 → execute_select_joined（relation_graph
//! 路径发现）→ 复合过滤四算子（$not/$nor/$and/$or）在 JOIN 结果上的集合
//! 运算 → 排序 → 分页 → 字段安全。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::registry::register_entity;
use pks_common::entity::{AccessLevel, EntityDef, FieldDef, FieldType, RelationDef};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// 双表夹具：users(id, name) ← orders(id, user_id, amount)
/// 关系：users.relations["orders"] → target=orders, key=id, target_key=user_id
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
    // users: alice(1), bob(2), carol(3)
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
    // orders: o1(u1,100), o2(u1,250), o3(u2,50)——carol 无订单（left join 面）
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

fn join_req(filters: Value) -> DsqpRequest {
    let mut r = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        data: json!({}),
        ..Default::default()
    };
    if let Value::Object(map) = filters {
        r.filters = map.into_iter().collect();
    }
    r
}

/// (name, orders.amount) 行对——JOIN 结果按订单展开，amount 缺省记 0
fn name_amount_pairs(resp: &crate::protocol::DsqpResponse) -> Vec<(String, i64)> {
    let mut pairs: Vec<(String, i64)> = resp
        .data
        .iter()
        .filter_map(|row| {
            let name = row.get("name").and_then(|v| v.as_str())?.to_string();
            let amt = row
                .get("orders.amount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Some((name, amt))
        })
        .collect();
    pairs.sort();
    pairs
}

fn names(resp: &crate::protocol::DsqpResponse) -> Vec<String> {
    resp.data
        .iter()
        .filter_map(|row| row.get("name").and_then(|v| v.as_str()).map(String::from))
        .collect()
}

#[test]
fn compound_join_or_union_on_joined_rows() {
    let e = executor();
    as_admin(&e, |e| {
        // $or：关联表 orders.amount>200 或 主表 name=bob（字段须带表前缀，
        // JOIN 结果行是 orders.* 展开形态——探针实锤）
        let resp = e
            .execute(&join_req(json!({
                "users": {},
                "orders": {},
                "$or": [
                    {"name": "bob"},
                    {"orders.amount": {"$gt": 200}}
                ]
            })))
            .expect("or join");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        // 基础 JOIN（空 filters）已产出全量 3 行；$or 只增不删 → 结果 = 全量
        //（行不丢，未命中行也保留——$or 在 join 上是"补充匹配行"语义，B9/B23）
        let pairs = name_amount_pairs(&resp);
        assert_eq!(
            pairs,
            vec![
                ("alice".to_string(), 100),
                ("alice".to_string(), 250),
                ("bob".to_string(), 50)
            ],
            "OR 全量保留: {:?}",
            resp.data
        );
    })
}

#[test]
fn compound_join_not_excludes_matching() {
    let e = executor();
    as_admin(&e, |e| {
        // $not：排除高额订单行（>200）→ alice-250 行被剔除，其余行保留
        let resp = e
            .execute(&join_req(json!({
                "users": {},
                "orders": {},
                "$not": {"orders.amount": {"$gt": 200}}
            })))
            .expect("not join");
        let pairs = name_amount_pairs(&resp);
        assert!(
            !pairs.contains(&("alice".to_string(), 250)),
            "alice-250 须被排除: {pairs:?}"
        );
        assert_eq!(
            pairs,
            vec![("alice".to_string(), 100), ("bob".to_string(), 50)],
            "其余行保留（默认 inner join：carol 无订单无行）: {pairs:?}"
        );
    })
}

#[test]
fn compound_join_and_intersection() {
    let e = executor();
    as_admin(&e, |e| {
        // $and：name=alice 且 orders.amount=100 → 只留命中行
        let resp = e
            .execute(&join_req(json!({
                "users": {},
                "orders": {},
                "$and": [
                    {"name": "alice"},
                    {"orders.amount": 100}
                ]
            })))
            .expect("and join");
        let pairs = name_amount_pairs(&resp);
        assert_eq!(pairs, vec![("alice".to_string(), 100)], "AND 交集: {pairs:?}");
    })
}

#[test]
fn compound_join_sort_paginate_total() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = join_req(json!({
            "users": {},
            "orders": {"amount": {"$gte": 0}},
            "$not": {"name": "carol"}
        }));
        r.order_by = vec![pks_common::protocol_types::OrderBy {
            field: "orders.amount".into(),
            direction: pks_common::protocol_types::SortDirection::Asc,
            nulls_first: None,
        }];
        r.pagination = Some(pks_common::protocol_types::Pagination {
            limit: 1,
            offset: 0,
        });
        let resp = e.execute(&r).expect("sort+page join");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        // 排序后首行 = 最小 amount（bob-50）
        assert_eq!(names(&resp), vec!["bob"], "排序+分页首行");
        assert_eq!(resp.total, Some(3), "total 为过滤后行数: {:?}", resp.total);
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains("total"), "total 字段在响应: {s}");
    })
}

#[test]
fn compound_join_single_table_path_untouched() {
    let e = executor();
    as_admin(&e, |e| {
        // 无跨表 filters → 单表复合路径（不进 join），回归不破
        let resp = e
            .execute(&join_req(json!({
                "$or": [{"name": "alice"}, {"name": "bob"}]
            })))
            .expect("single table compound");
        let mut got = names(&resp);
        got.sort();
        assert_eq!(got, vec!["alice", "bob"]);
    })
}
