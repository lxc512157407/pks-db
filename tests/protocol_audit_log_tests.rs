#![allow(clippy::cognitive_complexity)]
//! protocol/audit_log.rs 内置审计表测试（v2）
//!
//! v2 变更：审计记录从内存环形 buffer 迁移到内置系统表 `__audit_log`，
//! 走异步 channel + 后台 writer 线程落表。本文件覆盖：
//! - AuditEntry 序列化（含 extend 字段向后兼容）
//! - 真实 PksDb：insert 触发审计 → 查询能读到记录
//! - query_audit_log 带/不带 table_filter
//! - 不可变表保护：DELETE/UPDATE/DROP 对 __audit_log 被拒绝
//! - 全局 shim degraded 模式（无 storage，audit 不 panic、查询返回空）
//!
//! 注：审计写入是异步的（后台线程攒批 flush），测试需短暂 sleep 等待落表。

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::audit_log::{AuditEntry, AuditInput, AuditLogManager};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 等待审计后台 writer 把 channel 内条目 flush 落表。
/// writer 攒批超时为 500ms，sleep 900ms 足够覆盖一轮 flush。
fn wait_audit_flush() {
    std::thread::sleep(std::time::Duration::from_millis(900));
}

/// 以 super_admin 身份执行一次 db.execute。
/// S23.1 后 RBAC fail-closed：匿名（public 角色）仅 Select，DML 需显式授权
/// （与 db_stress.rs exec_as_admin / datafusion_integration_tests.rs 同模式）。
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("audit-test")),
        None,
        || db.execute(req),
    )
}

/// 建一张带 i64 主键的测试表（id 字段）。
fn ensure_test_table(db: &PksDb, name: &str) {
    let entity = EntityDef {
        table_name: name.to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
}],
        relations: HashMap::new(),
        mode: Default::default(),
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
};
    db.create_table(entity).expect("建表失败");
}

fn dsqp_insert(table: &str, id: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: json!({"id": id}),
        filters: HashMap::new(),
        ..Default::default()
    }
}

// ===========================================================================
// AuditEntry 序列化
// ===========================================================================

fn entry_fixture() -> AuditEntry {
    AuditEntry {
        timestamp: "2026-08-06T12:00:00.000Z".into(),
        agent_id: "agent-1".into(),
        operation: "insert".into(),
        table: "users".into(),
        filters: json!({"id": {"$eq": 1}}),
        result: "success".into(),
        rows_affected: 3,
        trace_id: Some("trace-xyz".into()),
        ip: Some("10.0.0.1".into()),
        extend: Some(json!({"session": "abc"})),
        record_type: "audit".into(),
        old_value: None,
        new_value: None,
        prev_hash: None,
    }
}

#[test]
fn audit_entry_serde_roundtrips_all_fields() {
    let e = entry_fixture();
    let s = serde_json::to_string(&e).unwrap();
    let back: AuditEntry = serde_json::from_str(&s).unwrap();
    assert_eq!(back.timestamp, e.timestamp);
    assert_eq!(back.agent_id, e.agent_id);
    assert_eq!(back.operation, e.operation);
    assert_eq!(back.table, e.table);
    assert_eq!(back.filters, e.filters);
    assert_eq!(back.result, e.result);
    assert_eq!(back.rows_affected, e.rows_affected);
    assert_eq!(back.trace_id, e.trace_id);
    assert_eq!(back.ip, e.ip);
    assert_eq!(back.extend, e.extend);
}

#[test]
fn audit_entry_without_extend_backwards_compatible() {
    // 旧 JSON 无 extend 字段，应反序列化为 None
    let json_str = r#"{
        "timestamp":"t","agent_id":"a","operation":"op","table":"t",
        "filters":null,"result":"ok","rows_affected":0,
        "trace_id":null,"ip":null
    }"#;
    let e: AuditEntry = serde_json::from_str(json_str).unwrap();
    assert!(e.extend.is_none());
}

#[test]
fn audit_entry_extend_skipped_when_none() {
    let mut e = entry_fixture();
    e.extend = None;
    let s = serde_json::to_string(&e).unwrap();
    assert!(!s.contains("extend"), "extend 为 None 时应省略: {s}");
}

// ===========================================================================
// 真实 PksDb：insert 触发审计 → 查询能读到
// ===========================================================================

#[test]
fn insert_operation_is_audited_to_table() {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    ensure_test_table(&db, "users");
    exec_as_admin(&db, &dsqp_insert("users", 1)).expect("插入失败");
    wait_audit_flush();

    let entries = db.query_audit_log(100, None);
    assert!(
        entries
            .iter()
            .any(|e| e.operation == "insert" && e.table == "users"),
        "应能查到 insert users 的审计记录，实际 operations: {:?}",
        entries.iter().map(|e| &e.operation).collect::<Vec<_>>()
    );
}

#[test]
fn audit_log_count_increments_after_insert() {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    ensure_test_table(&db, "t");
    let before = db.audit_log_count();
    exec_as_admin(&db, &dsqp_insert("t", 1)).expect("插入失败");
    wait_audit_flush();
    let after = db.audit_log_count();
    assert!(
        after > before,
        "insert 后审计条数应递增（{before} → {after}）"
    );
}

#[test]
fn query_with_table_filter_isolates_audit_table() {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    ensure_test_table(&db, "users");
    ensure_test_table(&db, "orders");
    exec_as_admin(&db, &dsqp_insert("users", 1))
        .expect("插入 users 失败");
    exec_as_admin(&db, &dsqp_insert("orders", 1))
        .expect("插入 orders 失败");
    wait_audit_flush();

    let users_audit = db.query_audit_log(100, Some("users"));
    assert!(
        users_audit.iter().all(|e| e.table == "users"),
        "table_filter=users 应只返回 users 相关审计"
    );
    assert!(
        users_audit
            .iter()
            .any(|e| e.operation == "insert" && e.table == "users"),
        "应包含 insert users"
    );
}

// ===========================================================================
// 不可变表保护（第一层：DSQP validate_request + 第三层：drop_table）
// ===========================================================================

#[test]
fn delete_on_audit_log_is_rejected() {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "__audit_log".to_string(),
        filters: HashMap::new(),
        data: Value::Null,
        ..Default::default()
    };
    let resp = db.execute(&req);
    assert!(resp.is_err(), "DELETE __audit_log 应被拒绝（不可变表保护）");
}

#[test]
fn update_on_audit_log_is_rejected() {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "__audit_log".to_string(),
        filters: HashMap::new(),
        data: json!({"result": "tampered"}),
        ..Default::default()
    };
    let resp = db.execute(&req);
    assert!(resp.is_err(), "UPDATE __audit_log 应被拒绝（不可变表保护）");
}

#[test]
fn drop_audit_log_is_rejected() {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    // __audit_log 在 attach_storage 时已建表，drop 应被第三层防御拒绝
    let result = db.drop_table("__audit_log");
    assert!(
        result.is_err(),
        "drop_table __audit_log 应被拒绝（不可变表保护）"
    );
}

#[test]
fn select_on_audit_log_is_allowed() {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    ensure_test_table(&db, "t");
    exec_as_admin(&db, &dsqp_insert("t", 1)).expect("插入失败");
    wait_audit_flush();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "__audit_log".to_string(),
        filters: HashMap::new(),
        data: Value::Null,
        ..Default::default()
    };
    let resp = db.execute(&req);
    assert!(
        resp.is_ok(),
        "SELECT __audit_log 应被允许，错误: {:?}",
        resp.err()
    );
}

#[test]
fn clear_all_schemas_preserves_audit_table() {
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    ensure_test_table(&db, "t");
    exec_as_admin(&db, &dsqp_insert("t", 1)).expect("插入失败");
    wait_audit_flush();
    let before = db.audit_log_count();
    assert!(before > 0, "clear 前应有审计记录");

    db.clear_all_schemas();

    // 审计表数据应保留
    let after = db.audit_log_count();
    assert_eq!(after, before, "clear_all_schemas 不应清空审计表数据");
}

// ===========================================================================
// 全局 shim（degraded 模式）
// ===========================================================================

#[test]
fn global_shim_degraded_mode_audit_does_not_panic() {
    // 降级模式（无 storage）的 AuditLogManager：audit 仅打日志，查询返回空
    let mgr = AuditLogManager::new();
    let filters = HashMap::new();
    let _ = mgr.audit(
        "shim-test",
        AuditInput {
            operation: "insert",
            table: "x",
            filters: &filters,
            result: "success",
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: None,
            old_value: None,
            new_value: None,
        },
    );
    assert!(mgr.query_audit_log(10, None).is_empty());
    let _ = mgr.audit_log_count();
}
