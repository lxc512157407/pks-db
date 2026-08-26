//! v1.6 S3：admin 双通道测试（DSQP Admin + MCP admin 工具）
//!
//! 验证两入口一实现（D5）：
//! - DSQP 通道：DsqpOperation::Admin → execute_admin → dispatch_admin_action
//! - MCP 通道：call_admin → db.execute(DsqpOperation::Admin) → 同一条共享动作层
//!
//! 闸门：
//! - admin_enabled == false（默认）→ 直接拒绝
//! - admin_enabled == true → 超管校验 → 共享动作层

use pks_db::PksDb;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;
use pks_db::auth::PrincipalKind;
use pks_db::engine::PksDbBuilder;
use pks_db::mcp::server::McpServer;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

// ── 辅助 ──────────────────────────────────────────────────────────────

/// super_admin 身份执行（S23.0 fail-closed：anonymous DML 被拒，测试需显式身份）。
fn exec_admin<R>(f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("admin-test")), None, f)
}

/// non_admin 身份执行（验证超管校验）。
fn exec_non_admin<R>(f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(
        Some(Principal {
            id: "viewer".into(),
            kind: PrincipalKind::User,
            tenant_id: None,
            roles: vec![],
            enabled: true,
        }),
        None,
        f,
    )
}

// ── DSQP Admin 通道测试 ──────────────────────────────────────────────

#[test]
fn test_admin_disabled_by_default() {
    let db = PksDb::open_memory().expect("open_memory 应成功");
    // 默认 admin_enabled = false
    assert!(!db.admin_enabled);

    exec_admin(|| {
        let req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("list_tables".into()),
            ..Default::default()
        };
        let resp = db.execute(&req).expect("execute 应返回响应（不编译错误）");
        assert_eq!(resp.status, "error");
        assert_eq!(
            resp.error_code,
            Some(pks_db::protocol::DsqpErrorCode::OperationNotSupported)
        );
        assert!(
            resp.error
                .as_ref()
                .unwrap()
                .contains("admin operations are disabled")
        );
    });
}

#[test]
fn test_admin_enabled_list_tables() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    assert!(db.admin_enabled);

    exec_admin(|| {
        let req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("list_tables".into()),
            ..Default::default()
        };
        let resp = db.execute(&req).expect("list_tables 应成功");
        assert_eq!(resp.status, "success");
        assert_eq!(resp.operation, "list_tables");
        assert!(!resp.data.is_empty());
    });
}

#[test]
fn test_admin_enabled_get_stats() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        let req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("get_stats".into()),
            ..Default::default()
        };
        let resp = db.execute(&req).expect("get_stats 应成功");
        assert_eq!(resp.status, "success");
        assert_eq!(resp.operation, "get_stats");
        assert!(!resp.data.is_empty());
    });
}

#[test]
fn test_admin_enabled_create_table() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        let req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "admin_test",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "val", "field_type": "string"},
                ]
            }),
            ..Default::default()
        };
        let resp = db.execute(&req).expect("create_table 应成功");
        assert_eq!(resp.status, "success");
        assert_eq!(resp.operation, "create_table");
        assert_eq!(resp.data[0].get("table").unwrap(), "admin_test");
    });
}

#[test]
fn test_admin_enabled_get_intent_policy() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        // 先创建表（带 security_policy）
        let create_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "policy_test",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                ],
                "security_policy": {
                    "intent_labels": ["debug"],
                    "label_cap": 10,
                }
            }),
            ..Default::default()
        };
        db.execute(&create_req).expect("create_table 应成功");

        // 查询意图策略
        let get_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("get_intent_policy".into()),
            data: json!({"table": "policy_test"}),
            ..Default::default()
        };
        let resp = db.execute(&get_req).expect("get_intent_policy 应成功");
        assert_eq!(resp.status, "success");
        assert_eq!(resp.operation, "get_intent_policy");
        assert_eq!(resp.data[0].get("table").unwrap(), "policy_test");
    });
}

#[test]
fn test_admin_enabled_set_intent_policy() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        // 先创建表
        let create_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "set_policy_test",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                ]
            }),
            ..Default::default()
        };
        db.execute(&create_req).expect("create_table 应成功");

        // 设置意图策略
        let set_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("set_intent_policy".into()),
            data: json!({
                "table": "set_policy_test",
                "policy": {
                    "intent_labels": ["admin", "debug"],
                    "label_cap": 10,
                }
            }),
            ..Default::default()
        };
        let resp = db.execute(&set_req).expect("set_intent_policy 应成功");
        assert_eq!(resp.status, "success");
        assert_eq!(resp.operation, "set_intent_policy");
        assert!(resp.data[0].get("old_policy").is_some());
        assert!(resp.data[0].get("new_policy").is_some());
    });
}

#[test]
fn test_admin_enabled_add_revoke_intent_label() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        // 先创建表
        let create_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "label_test",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                ]
            }),
            ..Default::default()
        };
        db.execute(&create_req).expect("create_table 应成功");

        // 添加标签
        let add_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("add_intent_label".into()),
            data: json!({
                "table": "label_test",
                "label": "migrate",
            }),
            ..Default::default()
        };
        let add_resp = db.execute(&add_req).expect("add_intent_label 应成功");
        assert_eq!(add_resp.status, "success");
        assert_eq!(add_resp.operation, "add_intent_label");

        // 撤销标签
        let revoke_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("revoke_intent_label".into()),
            data: json!({
                "table": "label_test",
                "label": "migrate",
            }),
            ..Default::default()
        };
        let revoke_resp = db.execute(&revoke_req).expect("revoke_intent_label 应成功");
        assert_eq!(revoke_resp.status, "success");
        assert_eq!(revoke_resp.operation, "revoke_intent_label");
    });
}

#[test]
fn test_admin_non_super_admin_rejected() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_non_admin(|| {
        let req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("list_tables".into()),
            ..Default::default()
        };
        let resp = db.execute(&req).expect("execute 应返回响应（不编译错误）");
        assert_eq!(resp.status, "error");
        assert_eq!(
            resp.error_code,
            Some(pks_db::protocol::DsqpErrorCode::ActionNotAllowed)
        );
        assert!(resp.error.as_ref().unwrap().contains("super_admin"));
    });
}

#[test]
fn test_admin_unknown_action_rejected() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        let req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("drop_database".into()),
            ..Default::default()
        };
        let err = db.execute(&req).unwrap_err();
        let err_str = err.to_string();
        assert!(err_str.contains("unknown admin action"));
    });
}

// ── MCP admin 通道测试 ──────────────────────────────────────────────

#[test]
fn test_mcp_admin_disabled_by_default() {
    let db = PksDb::open_memory().expect("open_memory 应成功");
    let server = McpServer::new(db);

    let args = json!({"action": "list_tables"});
    let result = server.call_admin(&args);
    assert!(result.is_err());
    assert!(result
        .unwrap_err()
        .contains("admin operations are disabled"));
}

#[test]
fn test_mcp_admin_enabled_list_tables() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);

    exec_admin(|| {
        let args = json!({"action": "list_tables"});
        let result = server.call_admin(&args);
        assert!(result.is_ok());
        let resp_str = result.unwrap();
        let resp: serde_json::Value = serde_json::from_str(&resp_str).unwrap();
        assert_eq!(resp.get("status").unwrap(), "success");
        assert_eq!(resp.get("operation").unwrap(), "list_tables");
    });
}

#[test]
fn test_mcp_admin_enabled_get_stats() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);

    exec_admin(|| {
        let args = json!({"action": "get_stats"});
        let result = server.call_admin(&args);
        assert!(result.is_ok());
        let resp_str = result.unwrap();
        let resp: serde_json::Value = serde_json::from_str(&resp_str).unwrap();
        assert_eq!(resp.get("status").unwrap(), "success");
        assert_eq!(resp.get("operation").unwrap(), "get_stats");
    });
}

#[test]
fn test_mcp_admin_enabled_create_table() {
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");
    let server = McpServer::new(db);

    exec_admin(|| {
        let args = json!({
            "action": "create_table",
            "table_name": "mcp_admin_test",
            "fields": [
                {"name": "id", "field_type": "i64", "primary_key": true},
                {"name": "val", "field_type": "string"},
            ]
        });
        let result = server.call_admin(&args);
        assert!(result.is_ok());
        let resp_str = result.unwrap();
        let resp: serde_json::Value = serde_json::from_str(&resp_str).unwrap();
        assert_eq!(resp.get("status").unwrap(), "success");
        assert_eq!(resp.get("operation").unwrap(), "create_table");
    });
}

#[test]
fn test_mcp_admin_dsqp_dual_channel_equivalence() {
    // 验证 DSQP Admin 和 MCP admin 走的是同一条共享动作层（D5 两入口一实现）
    // 两个通道使用独立的 db 实例，结果应一致（共享动作层 dispatch_admin_action）。
    exec_admin(|| {
        // DSQP 通道
        let db_dsqp = PksDbBuilder::memory()
            .with_admin_enabled(true)
            .build()
            .expect("build 应成功");
        let dsqp_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("list_tables".into()),
            ..Default::default()
        };
        let dsqp_resp = db_dsqp.execute(&dsqp_req).expect("DSQP 应成功");

        // MCP 通道
        let db_mcp = PksDbBuilder::memory()
            .with_admin_enabled(true)
            .build()
            .expect("build 应成功");
        let server = McpServer::new(db_mcp);
        let mcp_args = json!({"action": "list_tables"});
        let mcp_result = server.call_admin(&mcp_args).expect("MCP 应成功");
        let mcp_resp: serde_json::Value = serde_json::from_str(&mcp_result).unwrap();

        // 两个通道返回相同的操作名和状态（共享动作层保证一致性）
        assert_eq!(dsqp_resp.operation, mcp_resp.get("operation").unwrap().as_str().unwrap());
        assert_eq!(dsqp_resp.status, mcp_resp.get("status").unwrap().as_str().unwrap());
    });
}

// ── admin_enabled 配置持久化测试 ────────────────────────────────────

#[test]
fn test_admin_enabled_config_roundtrip() {
    use pks_db::config::PksConfig;
    use std::fs;

    let tmp_dir = std::env::temp_dir().join("pks_admin_enabled_test");
    fs::create_dir_all(&tmp_dir).unwrap();
    let config_path = tmp_dir.join("pks.toml");

    let mut cfg = PksConfig::default();
    cfg.admin_enabled = true;
    cfg.save(&config_path).expect("save 应成功");

    let loaded = PksConfig::load(&config_path).expect("load 应成功");
    assert!(loaded.admin_enabled);

    fs::remove_dir_all(&tmp_dir).ok();
}

// ── 上帝视角审计回归（2026-08-27）：admin 写的策略必须对闸门可见 ────

/// 缺陷 1 回归锚：admin `set_intent_policy` 写入后，**独立 store 实例**（模拟
/// executor 常驻闸门 store / IntentDefenseHook store 首次回源）必须能从系统表
/// 读回策略。原缺陷：`set` 走 bitcask ensure_namespace 只建热区 namespace，
/// pax tables/entity_graph 未注册 → 新 store `scan` 报 table not found →
/// `Ok(None)` 静默吞——策略写入即丢，且同 store 缓存命中让既有测试全绿（假象）。
#[test]
fn test_admin_set_policy_visible_to_independent_store() {
    use pks_db::executor::intent_gate::{GovernanceMode, IntentPolicyStore};
    use pks_db::storage::StorageBackend;

    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        let set_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("set_intent_policy".into()),
            data: json!({
                "table": "audit_visibility_t",
                "policy": {
                    "intent_labels": ["debug"],
                    "governance_mode": "enforce",
                    "label_cap": 10,
                }
            }),
            ..Default::default()
        };
        let resp = db.execute(&set_req).expect("set_intent_policy 应成功");
        assert_eq!(resp.status, "success");
    });

    // executor 闸门视角：全新 store（无缓存），必须走表回源读到策略
    let gate_store = IntentPolicyStore::new(db.storage());
    let policy = gate_store
        .get("audit_visibility_t")
        .expect("回源读不应报错")
        .expect("策略必须存在（写入即丢 = 缺陷 1 回归）");
    assert_eq!(policy.governance_mode, GovernanceMode::Enforce);
    assert!(policy.intent_labels.contains(&"debug".to_string()));
}

/// 缺陷 1 同源场景：建表即颁策略（create_table security_policy）路径同样落表。
#[test]
fn test_admin_create_table_policy_visible_to_independent_store() {
    use pks_db::executor::intent_gate::IntentPolicyStore;

    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("build 应成功");

    exec_admin(|| {
        let create_req = DsqpRequest {
            operation: DsqpOperation::Admin,
            action: Some("create_table".into()),
            data: json!({
                "table_name": "audit_create_policy_t",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                ],
                "security_policy": {
                    "intent_labels": ["debug"],
                    "label_cap": 10,
                }
            }),
            ..Default::default()
        };
        db.execute(&create_req).expect("create_table 应成功");
    });

    let gate_store = IntentPolicyStore::new(db.storage());
    let policy = gate_store
        .get("audit_create_policy_t")
        .expect("回源读不应报错")
        .expect("建表即颁的策略必须存在");
    assert!(policy.intent_labels.contains(&"debug".to_string()));
}

// ── v1.6 S4 验收：分页 legacy limit/offset 拒绝 + page/page_size 正常 ──

#[test]
fn test_pagination_limit_offset_rejected() {
    let db = PksDbBuilder::memory().build().expect("build 应成功");
    let server = McpServer::new(db);

    // legacy limit 应被拒绝
    let args = json!({"operation": "select", "table": "t", "limit": 10});
    let result = server.call_dsqp(&args);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("legacy pagination parameters"));

    // legacy offset 应被拒绝
    let args = json!({"operation": "select", "table": "t", "offset": 5});
    let result = server.call_dsqp(&args);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("legacy pagination parameters"));

    // limit + offset 同时出现也应被拒绝
    let args = json!({"operation": "select", "table": "t", "limit": 10, "offset": 5});
    let result = server.call_dsqp(&args);
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("legacy pagination parameters"));
}

#[test]
fn test_pagination_page_page_size_accepted() {
    let db = PksDbBuilder::memory().build().expect("build 应成功");
    let server = McpServer::new(db);

    // page + page_size 应被接受（不报错）
    let args = json!({"operation": "select", "table": "t", "page": 1, "page_size": 10});
    let result = server.call_dsqp(&args);
    if let Err(ref e) = result {
        eprintln!("call_dsqp error: {}", e);
    }
    // 表不存在应返回空结果而非分页错误；若表存在则返回成功
    // 关键是：不应因分页参数格式被拒
    match result {
        Ok(resp_str) => {
            let resp: serde_json::Value = serde_json::from_str(&resp_str).unwrap();
            // 成功响应或 error_code=INVALID_REQUEST 以外的错误均可
            let code = resp.get("error_code");
            if let Some(c) = code {
                assert_ne!(c.as_str(), Some("INVALID_REQUEST"), "分页参数不应触发 INVALID_REQUEST");
            }
        }
        Err(e) => {
            // 非分页错误（如表不存在）不阻塞验收
            assert!(!e.contains("legacy pagination"), "不应触发 legacy 分页拒绝");
        }
    }
}
