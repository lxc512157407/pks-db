//! insert.rs B8 归属覆写 + TTL 过期点查深臂测试（plan41.1 P0 批次O 续）。
//! B8：受保护表（_pks_owner）+ RLS Owner 档下跨组撞键 → DENY_OR_MISSING
//!（Err 形态，不泄露存在性）。select TTL：过期行点查 → 空。
//!
//! 注意：set_rls_mode 是进程级全局态——测试尾部还原为 Off（隔离不依赖
//! 执行顺序）。

use crate::auth::{set_rls_mode, RlsMode};
use serial_test::serial;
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

/// 进程级全局态守卫：drop 时还原 RLS Off + 解除测试注册的身份 link
/// （panic/断言失败也不残留，防污染并行测试）。
struct RlsOwnerGuard {
    linked: Option<(&'static str, &'static str)>,
}
impl RlsOwnerGuard {
    fn new() -> Self {
        set_rls_mode(RlsMode::Owner);
        Self { linked: None }
    }
    fn link_test_pair(&mut self, agent: &'static str, user: &'static str) {
        crate::auth::identity_group::global_registry().link(agent, user);
        self.linked = Some((agent, user));
    }
}
impl Drop for RlsOwnerGuard {
    fn drop(&mut self) {
        if let Some((agent, _)) = self.linked {
            crate::auth::identity_group::global_registry().unlink(agent);
        }
        set_rls_mode(RlsMode::Off);
    }
}

#[test]
#[serial]
fn insert_cross_group_owner_conflict_denied() {
    let mut guard = RlsOwnerGuard::new();
    let e = protected_executor();
    // alice（read_write）建行：非超管 → 显式 owner 剥离，盖章 owner=alice
    as_user(&e, "alice", |e| {
        let own = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "doc".into(),
            data: json!({"id": 1, "v": 1}),
            ..Default::default()
        };
        e.execute(&own).expect("seed");
    });
    // bob 撞同 PK：盖章 owner=bob，现有行 owner=alice → 跨组 DENY_OR_MISSING
    //（Err 形态，不泄露存在性——insert.rs B8 臂）
    as_user(&e, "bob", |e| {
        let err = e
            .execute(&insert_doc("alice", 2))
            .expect_err("跨组撞键 → DENY_OR_MISSING");
        let msg = err.to_string();
        assert!(
            msg.contains("无权限") || msg.contains("denied"),
            "不泄露存在性: {msg}"
        );
    });
    set_rls_mode(RlsMode::Off);
}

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

#[test]
#[serial]
fn insert_same_group_owner_conflict_duplicate_hint() {
    // 身份组：bob 为 alice 的 agent（link 全局注册）→ 同组撞键走提示性
    // DuplicateKey（非 DENY_OR_MISSING——同组 = 自己的数据语义）
    set_rls_mode(RlsMode::Owner);
    let mut guard = RlsOwnerGuard::new();
    guard.link_test_pair("bob", "alice");
    let e = protected_executor();
    as_user(&e, "alice", |e| {
        let own = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "doc".into(),
            data: json!({"id": 1, "v": 1}),
            ..Default::default()
        };
        e.execute(&own).expect("seed");
    });
    as_user(&e, "bob", |e| {
        let err = e
            .execute(&insert_doc("alice", 2))
            .expect_err("同组撞键 → 提示性 DuplicateKey");
        assert!(err.to_string().contains("Duplicate"), "{err}");
    });
    set_rls_mode(RlsMode::Off);
}
