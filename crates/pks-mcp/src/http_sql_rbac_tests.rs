//! `/sql` HTTP 端点 RBAC 端到端回归（2026-10-01）。
//!
//! 钉死生产身份管线三层链路（此前 `/sql` 完全不设防——身份注释存在、实现缺失）：
//! 1. `handle_sql_post_internal` 按 `resolve_principal` 解析身份并 `scope` 注入；
//! 2. `handle_sql_post` → `PksSqlRouter::new_identity_aware`：task 内有身份即
//!    enforcing（RBAC 门生效）；
//! 3. 无身份直调（嵌入式/测试）保持宽松语义（分界线 = 是否有身份上下文）。
//!
//! 端到端断言：GRANT 后放行、未授权操作拒绝、直调 handler（无 scope）不受影响。

use std::sync::Arc;

use pks_engine::PksDb;

use crate::auth::{Principal, scope_principal};
use crate::mcp::sql_http_handler::handle_sql_post;
use crate::sql_compat::SqlRequest;

fn db_with_table() -> Arc<PksDb> {
    let db = Arc::new(PksDb::open_memory().unwrap());
    let _ = db.create_table(pks_engine::entity::EntityDef {
        table_name: "t_rbac".into(),
        fields: vec![
            pks_engine::entity::FieldDef {
                name: "id".into(),
                field_type: pks_engine::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            pks_engine::entity::FieldDef {
                name: "v".into(),
                field_type: pks_engine::entity::FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    // 种子行（直写存储，绕过 SQL 层——测试只关心读路径鉴权）
    use pks_engine::storage::pks_backend::StorageBackend;
    let mut row = std::collections::HashMap::new();
    row.insert("id".to_string(), serde_json::json!(1));
    row.insert("v".to_string(), serde_json::json!(10));
    db.storage().insert("t_rbac", 1, row).unwrap();
    db
}

fn reader_principal() -> Principal {
    let mut p = Principal::anonymous();
    p.id = "u_reader".into();
    p.roles = vec!["reader".into()];
    p.enabled = true;
    p
}

/// GRANT SELECT 后：reader 身份经 SQL handler 可查询（端到端放行）。
#[tokio::test]
async fn sql_handler_rbac_grant_allows_select() {
    let db = db_with_table();
    let reg = db.role_registry();
    reg.create_role(pks_engine::auth::rbac::Role {
        name: "reader".into(),
        permissions: vec![],
        is_builtin: false,
    })
    .unwrap();
    reg.grant_permission(
        "reader",
        pks_engine::auth::rbac::Privilege::Select,
        pks_engine::auth::rbac::Resource::Table("t_rbac".into()),
    )
    .unwrap();

    // 身份 scope 内经 handler 执行（模拟 HTTP 入口管线：scope → new_identity_aware）
    let resp = scope_principal(Some(reader_principal()), async {
        handle_sql_post(
            SqlRequest {
                sql: "SELECT * FROM t_rbac".into(),
                transaction_id: None,
            },
            &db,
        )
        .await
    })
    .await;
    assert!(resp.success, "GRANT SELECT 后 reader 查询应放行: {:?}", resp.message);
    assert_eq!(resp.rows.len(), 1, "应查到种子行");
}

/// 无授权操作：reader 身份 INSERT 被拒（enforcing 生效）。
#[tokio::test]
async fn sql_handler_rbac_denies_unauthorized_write() {
    let db = db_with_table();
    let reg = db.role_registry();
    reg.create_role(pks_engine::auth::rbac::Role {
        name: "reader".into(),
        permissions: vec![],
        is_builtin: false,
    })
    .unwrap();
    // 不 GRANT INSERT

    let resp = scope_principal(Some(reader_principal()), async {
        handle_sql_post(
            SqlRequest {
                sql: "INSERT INTO t_rbac (id, v) VALUES (2, 20)".into(),
                transaction_id: None,
            },
            &db,
        )
        .await
    })
    .await;
    assert!(
        !resp.success,
        "reader 无 INSERT 权限时写应被拒（enforcing 生效），got success"
    );
}

/// 无身份直调（嵌入式/测试语义）：宽松放行——分界线是身份上下文而非调用方。
#[tokio::test]
async fn sql_handler_direct_call_without_identity_stays_permissive() {
    let db = db_with_table();
    let resp = handle_sql_post(
        SqlRequest {
            sql: "SELECT * FROM t_rbac".into(),
            transaction_id: None,
        },
        &db,
    )
    .await;
    assert!(
        resp.success,
        "无身份直调应保持宽松语义（new_identity_aware 读不到身份不 enforcing）: {:?}",
        resp.message
    );
}
