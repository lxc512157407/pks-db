//! executor/audit/audit_log.rs 覆盖率驱动测试（v2：基于内置审计表；Plan34 自 protocol 挪入）
//!
//! v2 变更：审计记录从内存环形 buffer 迁移到内置系统表 `__audit_log`。
//! 原有的 buffer 环形覆盖测试已删除（buffer 不复存在）。本文件覆盖：
//! - AuditEntry 序列化/反序列化（含 extend 字段向后兼容）
//! - 全局 shim（degraded 模式：无 storage，audit 不 panic、查询返回空）
//! - AuditInput 构造（含 extend）
//!
//! 注：表写入/查询的端到端测试在 tests/ 集成测试中（需真实 PksDb + storage）。

use crate::executor::audit::audit_log::{AuditEntry, AuditInput, audit, audit_log_count, query_audit_log};
use serde_json::{Value, json};
use std::collections::HashMap;

// ====================================================================
// AuditEntry 序列化
// ====================================================================

#[test]
fn audit_entry_full_serde_roundtrip() {
    let e = AuditEntry {
        timestamp: "2026-08-06T12:00:00.000Z".into(),
        agent_id: "agent-1".into(),
        operation: "insert".into(),
        table: "users".into(),
        filters: json!({"id": {"$eq": 1}}),
        result: "success".into(),
        rows_affected: 3,
        trace_id: Some("trace-xyz".into()),
        ip: Some("10.0.0.1".into()),
        extend: Some(json!({"session": "abc", "meta": [1, 2, 3]})),
        old_value: None,
        new_value: None,
        prev_hash: None,
        record_type: "audit".into(),
    };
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
    // 旧 JSON 无 extend 字段，应反序列化为 None（向后兼容）
    let json_str = r#"{
        "timestamp":"t","agent_id":"a","operation":"op","table":"t",
        "filters":null,"result":"ok","rows_affected":0,
        "trace_id":null,"ip":null
    }"#;
    let e: AuditEntry = serde_json::from_str(json_str).unwrap();
    assert!(e.extend.is_none());
    assert!(e.trace_id.is_none());
    assert!(e.ip.is_none());
}

#[test]
fn audit_entry_extend_skip_serializing_when_none() {
    // extend 为 None 时序列化应省略该字段（skip_serializing_if）
    let e = AuditEntry {
        timestamp: "t".into(),
        agent_id: "a".into(),
        operation: "op".into(),
        table: "t".into(),
        filters: Value::Null,
        result: "ok".into(),
        rows_affected: 0,
        trace_id: None,
        ip: None,
        extend: None,
        old_value: None,
        new_value: None,
        prev_hash: None,
        record_type: "audit".into(),
    };
    let s = serde_json::to_string(&e).unwrap();
    assert!(
        !s.contains("extend"),
        "extend 为 None 时不应出现在序列化结果中: {s}"
    );
}

#[test]
fn audit_entry_extend_with_complex_json() {
    let extend = json!({
        "nested": {"deep": [1, 2, {"x": true}]},
        "tags": ["audit", "ddl"],
        "count": 42
    });
    let e = AuditEntry {
        timestamp: "t".into(),
        agent_id: "a".into(),
        operation: "create_table".into(),
        table: "users".into(),
        filters: Value::Null,
        result: "success".into(),
        rows_affected: 0,
        trace_id: None,
        ip: None,
        extend: Some(extend.clone()),
        old_value: None,
        new_value: None,
        prev_hash: None,
        record_type: "audit".into(),
    };
    let s = serde_json::to_string(&e).unwrap();
    let back: AuditEntry = serde_json::from_str(&s).unwrap();
    assert_eq!(back.extend.unwrap(), extend);
}

// ====================================================================
// 全局 shim（degraded 模式）
// ====================================================================

#[test]
fn global_shim_audit_does_not_panic_in_degraded_mode() {
    // 全局 shim 是降级实例（无 storage），audit 仅打日志不落表
    let filters = HashMap::new();
    audit(
        "test-shim",
        AuditInput {
            operation: "insert",
            table: "users",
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
    // 降级模式下查询返回空、count 为 0（无 storage）
    assert!(query_audit_log(10, None).is_empty());
    assert_eq!(audit_log_count(), 0);
}

#[test]
fn global_shim_query_with_table_filter_returns_empty() {
    // 降级模式：即使有 table_filter 也返回空
    let result = query_audit_log(100, Some("users"));
    assert!(result.is_empty());
}

// ====================================================================
// AuditInput 构造（含 extend）
// ====================================================================

#[test]
fn audit_input_with_extend_field() {
    // 验证 AuditInput 可携带 extend（仅编译期 + 不 panic）
    let filters = HashMap::new();
    let extra = json!({"request_id": "req-123"});
    let input = AuditInput {
        operation: "update",
        table: "orders",
        filters: &filters,
        result: "success",
        rows_affected: 5,
        trace_id: Some("trace-1"),
        ip: Some("192.168.1.1"),
        extend: Some(&extra),
        old_value: None,
        new_value: None,
    };
    // 构造成功即可（degraded 模式 audit 不落表）
    audit("test-extend", input);
}
