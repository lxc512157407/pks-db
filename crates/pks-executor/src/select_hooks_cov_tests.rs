//! select/insert 残余深臂补缺（plan41.1 P0 批次O：复合与 JOIN 路径 on_result、
//! 重复主键冲突）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::registry::register_entity;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn tx_executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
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

/// 结果打标钩子（on_result 改写行）
struct TagHook;

impl pks_hooks::PksHook for TagHook {
    fn name(&self) -> &'static str {
        "tag_hook_batch_o"
    }
    fn on_result(
        &self,
        _ctx: &pks_hooks::QueryCtx,
        rows: &mut [HashMap<String, serde_json::Value>],
    ) {
        for row in rows.iter_mut() {
            row.insert("tagged".into(), json!(true));
        }
    }
}

fn tagged_executor() -> DsqpExecutor {
    let mut e = tx_executor();
    let reg = Arc::new(pks_hooks::HookRegistry::new());
    reg.register(Arc::new(TagHook));
    e.hook_registry = Some(reg);
    e
}

fn seed_two(e: &DsqpExecutor) {
    as_admin(e, |e| {
        for (id, v) in [(1i64, 100i64), (2, 200)] {
            let mut ins = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "tx".into(),
                data: json!({"id": id, "v": v}),
                ..Default::default()
            };
            ins.data = ins.data.clone();
            e.execute(&ins).expect("seed");
        }
    })
}

#[test]
fn compound_path_on_result_fires() {
    let e = tagged_executor();
    seed_two(&e);
    as_admin(&e, |e| {
        // 复合查询（$or）路径的 on_result 出口钩子
        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx".into(),
            ..Default::default()
        };
        r.filters = json!({"$or": [{"v": 100}, {"v": 200}]})
            .as_object()
            .unwrap()
            .clone()
            .into_iter()
            .collect();
        let resp = e.execute(&r).expect("compound select");
        assert_eq!(resp.data.len(), 2);
        assert!(
            resp.data.iter().all(|row| row.get("tagged") == Some(&json!(true))),
            "复合路径 on_result 打标: {:?}",
            resp.data
        );
    })
}

#[test]
fn join_path_on_result_fires() {
    // 双表 JOIN + TagHook：JOIN 路径 on_query 放行 + on_result 打标
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let mut e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let reg = Arc::new(pks_hooks::HookRegistry::new());
    reg.register(Arc::new(TagHook));
    e.hook_registry = Some(reg);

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
        pks_common::entity::RelationDef {
            target_table: "orders".into(),
            key: "id".into(),
            target_key: "user_id".into(),
            access: pks_common::entity::AccessLevel::Auto,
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
        ],
        ..Default::default()
    };
    register_entity(&e.entity_graph, &e.relation_graph, users);
    register_entity(&e.entity_graph, &e.relation_graph, orders);
    let _ = e.storage.create_table(&e.entity_graph.get("users").unwrap().clone());
    let _ = e.storage.create_table(&e.entity_graph.get("orders").unwrap().clone());

    as_admin(&e, |e| {
        let mut ins = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"id": 1, "name": "alice"}),
            ..Default::default()
        };
        ins.data = ins.data.clone();
        e.execute(&ins).expect("user");
        let mut o = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders".into(),
            data: json!({"id": 1, "user_id": 1}),
            ..Default::default()
        };
        o.data = o.data.clone();
        e.execute(&o).expect("order");

        let mut r = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        };
        r.filters = json!({"orders": {"id": 1}}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&r).expect("join select");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
        assert!(
            resp.data.iter().all(|row| row.get("tagged") == Some(&json!(true))),
            "JOIN 路径 on_result 打标: {:?}",
            resp.data
        );
    })
}

#[test]
fn duplicate_primary_key_rejected() {
    let e = tx_executor();
    as_admin(&e, |e| {
        seed_two(&e);
        let mut dup = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "tx".into(),
            data: json!({"id": 1, "v": 777}),
            ..Default::default()
        };
        dup.data = dup.data.clone();
        let err = e.execute(&dup).expect_err("重复主键必须拒");
        assert!(err.to_string().contains("Duplicate"), "{err}");
        // 原行不被覆盖
        let row = e.storage.get("tx", 1).unwrap().expect("row");
        let v = row.get("v").map(|x| x.to_json_value());
        assert_eq!(v, Some(json!(100)), "拒绝后原行保持");
    })
}
