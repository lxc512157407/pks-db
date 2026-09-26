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
        table_name: "src".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("src".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn view_req(data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::CreateView,
        table: "src".into(),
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
fn create_view_missing_name_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e.execute(&view_req(json!({"view_type": "latest_n"}))).unwrap();
        assert_eq!(resp.status, "error");
        assert!(resp.error.unwrap().contains("view_name"));
    })
}

#[test]
fn create_view_unknown_type_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&view_req(json!({"view_name": "v1", "view_type": "no_such"})))
            .unwrap();
        assert_eq!(resp.status, "error");
        assert!(resp.error.unwrap().contains("unknown view_type"));
    })
}

#[test]
fn create_view_unknown_source_table_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let mut r = view_req(json!({"view_name": "v2", "view_type": "latest_n"}));
        r.table = "ghost_src".into();
        let resp = e.execute(&r).unwrap();
        // 幽灵源表：error 态锁（消息形态由 invalid_view_response/manager 分支定）
        assert_eq!(resp.status, "error", "{:?}", resp.error);
    })
}
