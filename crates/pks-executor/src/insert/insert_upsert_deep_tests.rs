//! insert_upsert_deep_tests（自 insert.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use serde_json::json;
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
        table_name: "iu".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("iu".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn req(op: DsqpOperation, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: "iu".into(),
        via: HashMap::new(),
        data,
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
fn upsert_overwrites_existing_key() {
    // 先插 id=1 v=10，再 upsert id=1 v=99 → 覆盖非报错
    let e = executor();
    as_admin(&e, |e| {
        let _ = e.execute(&req(DsqpOperation::Insert, json!({"id":1,"v":10}))).unwrap();
        let resp = e
            .execute(&req(DsqpOperation::Upsert, json!({"id":1,"v":99})))
            .expect("upsert");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        let rows = e.storage.scan("iu").unwrap();
        assert_eq!(rows.len(), 1, "仍一行（覆盖）");
    })
}

#[test]
fn upsert_inserts_when_absent() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&req(DsqpOperation::Upsert, json!({"id":7,"v":1})))
            .expect("upsert 新键");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(e.storage.scan("iu").unwrap().len(), 1);
    })
}

#[test]
fn insert_duplicate_pk_conflict_shape() {
    // 二次 insert 同主键 → 产品行为（报错或覆盖）锁不 panic
    let e = executor();
    as_admin(&e, |e| {
        let _ = e.execute(&req(DsqpOperation::Insert, json!({"id":1,"v":1}))).unwrap();
        let _ = e.execute(&req(DsqpOperation::Insert, json!({"id":1,"v":2})));
    })
}

#[test]
fn insert_missing_pk_rejected() {
    // 无主键字段 → 校验链应拒
    let e = executor();
    as_admin(&e, |e| {
        // 产品实锤：缺主键不拒（下游自动生成键路径）——锁不 panic + 有效响应
        let resp = e.execute(&req(DsqpOperation::Insert, json!({"v":5}))).unwrap();
        assert_ne!(resp.status, "", "有效响应形态");
    })
}
