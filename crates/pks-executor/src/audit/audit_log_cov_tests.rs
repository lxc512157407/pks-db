//! audit_log.rs 补缺单元测试（plan41.1 P0 批次I：record_access/config_change/
//! query/count/verify_chain 经由真实 writer 刷盘的全链路）。
//!
//! 既有测试走直插 storage 的路线（绕过 writer）；本文件走 audit()→writer→
//! shutdown 刷盘→查询 的真实管线（覆盖 flush_batch 链式哈希），并复用同文件
//! tests 子模块的 setup/插行助手做篡改检测。

use super::tests::{insert_audit_rows_with_ts, setup_manager_with_storage};
use super::AuditLogManager;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// audit() 入队后经 shutdown_writer 确定性刷盘（不等后台超时）。
/// 先 sleep 让 writer 把通道排干（shutdown 检查在 recv 之前，直关会丢通道残余）。
fn flush_deterministically(mgr: &mut AuditLogManager) {
    std::thread::sleep(std::time::Duration::from_millis(300));
    mgr.shutdown_writer();
}

#[test]
fn record_access_roundtrip_via_writer() {
    let (mut mgr, _storage, _graph, _rel) = setup_manager_with_storage();
    mgr.record_access("POST", "/dsqp", "alice", "attempt", Some("trace-1"), Some("10.0.0.1"))
        .expect("record_access");
    mgr.record_access("GET", "/sql", "bob", "denied", None, None)
        .expect("record_access");
    flush_deterministically(&mut mgr);

    let all = mgr.query_audit_log(100, None);
    assert!(all.len() >= 2, "两条访问记录都落表: {}", all.len());
    let cnt = mgr.audit_log_count();
    assert!(cnt >= 2, "计数与行数一致: {cnt}");
    // limit 截断（最新在前）
    assert_eq!(mgr.query_audit_log(1, None).len(), 1);
    // table_filter 按 path 过滤（访问记录的 table = path）
    let dsqp_only = mgr.query_audit_log(100, Some("/dsqp"));
    assert_eq!(dsqp_only.len(), 1, "按路径过滤: {}", dsqp_only.len());
}

#[test]
fn record_config_change_roundtrip_via_writer() {
    let (mut mgr, _storage, _graph, _rel) = setup_manager_with_storage();
    let changes = json!([
        {"field": "max_connections", "old_value": 10, "new_value": 20},
        {"field": "log_level", "old_value": "info", "new_value": "debug"}
    ]);
    mgr.record_config_change("admin_root", changes, "success", Some("10.0.0.9"))
        .expect("record_config_change");
    flush_deterministically(&mut mgr);

    let cfg_rows = mgr.query_audit_log(100, Some("pks_config"));
    assert_eq!(cfg_rows.len(), 1, "整批一条入表");
    let entry = &cfg_rows[0];
    assert_eq!(entry.record_type, "config_change");
    assert_eq!(entry.rows_affected, 2, "rows_affected = 变更字段数");
    assert_eq!(entry.operation, "config_update");
}

#[test]
fn audit_entries_chain_verify_via_writer_flush() {
    let (mut mgr, _storage, _graph, _rel) = setup_manager_with_storage();
    for i in 0..3 {
        let empty = HashMap::new();
        mgr.audit(
            "agent_x",
            crate::audit::AuditInput {
                operation: "insert",
                table: Box::leak(format!("t{i}").into_boxed_str()),
                filters: &empty,
                result: "success",
                rows_affected: 1,
                trace_id: None,
                ip: None,
                extend: None,
                old_value: None,
                new_value: None,
            },
        )
        .expect("audit");
    }
    flush_deterministically(&mut mgr);

    assert_eq!(mgr.audit_log_count(), 3, "三条审计全部落表");
    if let Some(e0) = mgr.query_audit_log(3, None).into_iter().last() {
        eprintln!("PROBE readback entry = {}", serde_json::to_string(&e0).unwrap());
    }
    // flush_batch 逐条链式哈希 → 全链验证通过
    mgr.verify_audit_chain().expect("SM3 链完整");
}

#[test]
fn verify_chain_detects_head_table_divergence() {
    let (mut mgr, storage, _graph, _rel) = setup_manager_with_storage();
    // ① writer 刷一条 → head_hash 前进到 h1（≠ 全零）
    mgr.audit(
        "agent_x",
        crate::audit::AuditInput {
            operation: "insert",
            table: "t",
            filters: &HashMap::new(),
            result: "success",
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: None,
            old_value: None,
            new_value: None,
        },
    )
    .expect("audit");
    flush_deterministically(&mut mgr);
    assert_eq!(mgr.audit_log_count(), 1);

    // ② 直插一条 key=100、prev 与链游标脱节的行（key 取 100 避开 writer 的
    //    key=1——同键直插会覆盖 writer 行；prev_hash 取全零，必不等于期望值）
    let entry = crate::audit::audit_log::AuditEntry {
        timestamp: "2026-01-02T00:00:00Z".into(),
        agent_id: "agent_y".into(),
        operation: "insert".into(),
        table: "t".into(),
        filters: serde_json::Value::Null,
        result: "success".into(),
        rows_affected: 1,
        trace_id: None,
        ip: None,
        extend: None,
        old_value: None,
        new_value: None,
        prev_hash: Some("00".repeat(32)),
        record_type: "audit".into(),
    };
    let (k, values) = super::entry_to_row_values(super::AuditEntryWithKey  { key: 100, entry,
});
    storage
        .insert_many_binary("__audit_log", &[(k, values.as_slice())])
        .expect("insert divergent row");

    // ③ verify 扫到 key=100：其 prev（全零）≠ 期望 hash(row1h, e100) → 断裂
    let err = mgr
        .verify_audit_chain()
        .expect_err("链游标脱节必须检出断裂");
    assert!(err.contains("断裂"), "{err}");
}

#[test]
fn degraded_manager_query_returns_empty() {
    // 未 attach storage：query/count 恒空不 panic（Weak 升级失败分支）
    let mgr = AuditLogManager::new();
    assert!(mgr.query_audit_log(10, None).is_empty());
    assert_eq!(mgr.audit_log_count(), 0);
    mgr.record_access("GET", "/x", "a", "attempt", None, None).expect("降级模式不报错");
}
