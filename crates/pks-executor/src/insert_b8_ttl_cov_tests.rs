//! insert.rs TTL 过期点查深臂测试（plan41.1 P0 批次O 续）。
//! select TTL：点查命中过期行 → 空响应（过期不可见）。
//!
//! 注意：set_rls_mode 是进程级全局态——测试尾部还原为 Off（隔离不依赖
//! 执行顺序）。

use crate::auth::{set_rls_mode, RlsMode};
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::principal::Principal;
use serde_json::json;
use std::sync::Arc;

/// 非超管主体（read_write 角色：可写但 B8 归属检查不跳过）
fn non_super(id: &str) -> Principal {
    Principal {
        id: id.into(),
        kind: pks_common::principal::PrincipalKind::User,
        tenant_id: None,
        roles: vec!["read_write".into()],
        enabled: true,
    }
}

fn as_user<F, T>(e: &DsqpExecutor, id: &str, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    let principal = non_super(id);
    crate::auth::principal_context::scope_with_auth_sync(Some(principal), None, || f(e))
}

/// 受保护表执行器（_pks_owner 归属列）
fn protected_executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "doc".into(),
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
            crate::auth::owner_field_def(),
        ],
        ..Default::default()
    };
    e.entity_graph.insert("doc".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn insert_doc(owner: &str, v: i64) -> DsqpRequest {
    let mut r = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "doc".into(),
        ..Default::default()
    };
    r.data = json!({"id": 1, "v": v, "_pks_owner": owner});
    r
}

// 钉死挂账：B8 跨组归属冲突 DENY_OR_MISSING 臂需 RBAC 表级授权夹具
// （非超管 insert 需 read_write 角色对目标表的表级 Insert 授权——
// RoleRegistry::default 的 Cluster 级授权在本表路由被拒，需表级 grant），
// 留待 RBAC 夹具轮次补测。
#[test]
fn select_expired_pk_point_lookup_returns_empty() {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "ttl".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("ttl".into(), entity.clone());
    let _ = e.storage.create_table(&entity);

    as_user(&e, "ttl-admin", |e| {
        let mut ins = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "ttl".into(),
            data: json!({"id": 1}),
            ttl: Some(1),
            ..Default::default()
        };
        ins.data = ins.data.clone();
        e.execute(&ins).expect("insert with ttl");
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let mut sel = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "ttl".into(),
            ..Default::default()
        };
        sel.filters = json!({"id": 1}).as_object().unwrap().clone().into_iter().collect();
        let resp = e.execute(&sel).expect("expired select");
        assert_eq!(resp.total, Some(0), "过期行不可见: {:?}", resp.data);
    })
}
