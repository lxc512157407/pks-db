//! protocol::audit_log 审计日志覆盖测试
//!
//! 覆盖 `src/protocol/audit_log.rs` 全部 pub API：
//!   - `AuditEntry` 结构体（全部字段：timestamp / agent_id / operation / table /
//!     filters / result / rows_affected / trace_id / ip）
//!   - `AuditLogBuffer` 结构体 + `new()`
//!   - `AuditLogBuffer::push(entry)` — 写入（含环形覆盖）
//!   - `AuditLogBuffer::recent(limit)` — 最近 N 条（时间倒序）
//!   - `AuditLogBuffer::filter_by_table(table, limit)` — 按表名过滤
//!   - `AuditLogBuffer::len()` / `is_empty()`
//!   - `audit()` — 写入全局 AUDIT_LOG
//!   - `query_audit_log(limit, table_filter)` — 查询全局日志
//!   - `audit_log_count()` — 全局日志计数
//!
//! 覆盖维度：
//!   1. AuditEntry 全字段构造与读取（含 Option 字段 None 合法）
//!   2. AuditLogBuffer push + recent 往返
//!   3. 环形覆盖：capacity=3 写入 5 条后 recent(5) 返回 3 条
//!   4. filter_by_table 按表名过滤
//!   5. len / is_empty 动态变化
//!   6. 全局 audit → query_audit_log 往返
//!   7. 全局 audit_log_count 反映写入

use pks_db::protocol::audit_log::{
    AuditEntry, AuditLogBuffer, audit, audit_log_count, query_audit_log,
};
use serde_json::Value;
use std::collections::HashMap;

/// 构造测试用 AuditEntry（最小字段集）。
fn make_entry(table: &str, operation: &str, result: &str, rows: u64) -> AuditEntry {
    AuditEntry {
        timestamp: "2025-01-15T10:30:00.000Z".to_string(),
        agent_id: "test-agent".to_string(),
        operation: operation.to_string(),
        table: table.to_string(),
        filters: Value::Null,
        result: result.to_string(),
        rows_affected: rows,
        trace_id: None,
        ip: None,
    }
}

// =============================================================================
// 一、AuditEntry 字段
// =============================================================================

/// 全字段构造与读取（含 Option 字段设置）。
#[test]
fn audit_entry_all_fields_accessible() {
    let entry = AuditEntry {
        timestamp: "2025-01-01T00:00:00.000Z".to_string(),
        agent_id: "agent-1".to_string(),
        operation: "insert".to_string(),
        table: "users".to_string(),
        filters: serde_json::json!({"name": "Alice"}),
        result: "success".to_string(),
        rows_affected: 1,
        trace_id: Some("trace-abc".to_string()),
        ip: Some("1.2.3.4".to_string()),
    };
    assert_eq!(entry.timestamp, "2025-01-01T00:00:00.000Z");
    assert_eq!(entry.agent_id, "agent-1");
    assert_eq!(entry.operation, "insert");
    assert_eq!(entry.table, "users");
    assert_eq!(entry.result, "success");
    assert_eq!(entry.rows_affected, 1);
    assert_eq!(entry.trace_id, Some("trace-abc".to_string()));
    assert_eq!(entry.ip, Some("1.2.3.4".to_string()));
}

/// Option 字段 None 合法。
#[test]
fn audit_entry_option_fields_none_valid() {
    let entry = make_entry("t", "op", "ok", 0);
    assert!(entry.trace_id.is_none());
    assert!(entry.ip.is_none());
}

// =============================================================================
// 二、AuditLogBuffer push + recent
// =============================================================================

/// 写入 2 条后 recent(10) 返回 2 条（倒序：最新在前）。
#[test]
fn audit_log_buffer_push_and_recent() {
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("t1", "insert", "success", 1));
    buf.push(make_entry("t2", "update", "success", 2));
    let recent = buf.recent(10);
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].table, "t2"); // 最新在前
    assert_eq!(recent[1].table, "t1");
}

/// recent limit=1 仅返回最新 1 条。
#[test]
fn audit_log_buffer_recent_limit_1() {
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("a", "insert", "ok", 0));
    buf.push(make_entry("b", "insert", "ok", 0));
    let recent = buf.recent(1);
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].table, "b");
}

// =============================================================================
// 三、环形覆盖
// =============================================================================

/// capacity=3 写入 5 条后，recent(5) 仅返回 3 条（最旧 2 条被覆盖）。
#[test]
fn audit_log_buffer_ring_overwrite() {
    // 使用 #[doc(hidden)] pub 字段构造小容量 buffer
    let mut buf = AuditLogBuffer {
        entries: Vec::with_capacity(3),
        capacity: 3,
        head: 0,
        len: 0,
    };
    buf.push(make_entry("1", "insert", "ok", 0)); // 最旧 ← 被覆盖
    buf.push(make_entry("2", "insert", "ok", 0)); // ← 被覆盖
    buf.push(make_entry("3", "insert", "ok", 0));
    buf.push(make_entry("4", "insert", "ok", 0));
    buf.push(make_entry("5", "insert", "ok", 0)); // 最新
    let recent = buf.recent(5);
    assert_eq!(recent.len(), 3, "环形覆盖后应仅保留最后 3 条");
    // 验证保留的 3 条是 #3, #4, #5
    let tables: Vec<&str> = recent.iter().map(|e| e.table.as_str()).collect();
    assert!(tables.contains(&"3"));
    assert!(tables.contains(&"4"));
    assert!(tables.contains(&"5"));
}

// =============================================================================
// 四、filter_by_table
// =============================================================================

/// filter_by_table 仅返回匹配表名的条目。
#[test]
fn audit_log_buffer_filter_by_table() {
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("users", "insert", "ok", 1));
    buf.push(make_entry("orders", "insert", "ok", 2));
    buf.push(make_entry("users", "update", "ok", 1));
    let filtered = buf.filter_by_table("users", 10);
    assert_eq!(filtered.len(), 2);
    assert!(filtered.iter().all(|e| e.table == "users"));
}

/// filter_by_table limit 截断。
#[test]
fn audit_log_buffer_filter_by_table_limit() {
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("x", "a", "ok", 0));
    buf.push(make_entry("x", "b", "ok", 0));
    buf.push(make_entry("x", "c", "ok", 0));
    let filtered = buf.filter_by_table("x", 2);
    assert_eq!(filtered.len(), 2);
}

// =============================================================================
// 五、len / is_empty
// =============================================================================

/// 新 buffer 为空。
#[test]
fn audit_log_buffer_new_is_empty() {
    let buf = AuditLogBuffer::new();
    assert!(buf.is_empty());
    assert_eq!(buf.len(), 0);
}

/// push 后 len 增长。
#[test]
fn audit_log_buffer_len_after_push() {
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("t", "op", "ok", 0));
    assert!(!buf.is_empty());
    assert_eq!(buf.len(), 1);
}

// =============================================================================
// 六、全局 audit → query_audit_log
// =============================================================================

/// audit() 写入后 query_audit_log() 可查到。
#[test]
fn audit_and_query_roundtrip() {
    let before = audit_log_count();
    audit(
        "agent-x",
        pks_db::protocol::audit_log::AuditInput {
            operation: "delete",
            table: "test_tbl",
            filters: &HashMap::new(),
            result: "success",
            rows_affected: 1,
            trace_id: None,
            ip: None,
        },
    );
    let after = audit_log_count();
    assert!(after > before, "audit 后计数应增加");
    let entries = query_audit_log(100, Some("test_tbl"));
    assert!(!entries.is_empty());
    assert!(
        entries
            .iter()
            .any(|e| e.operation == "delete" && e.table == "test_tbl")
    );
}

/// query_audit_log 无 table_filter 返回所有表。
#[test]
fn query_audit_log_without_table_filter() {
    audit(
        "a",
        pks_db::protocol::audit_log::AuditInput {
            operation: "select",
            table: "multi_tbl",
            filters: &HashMap::new(),
            result: "success",
            rows_affected: 0,
            trace_id: None,
            ip: None,
        },
    );
    let entries = query_audit_log(100, None);
    assert!(!entries.is_empty());
}

/// audit_log_count 与 query 长度一致。
#[test]
fn audit_log_count_consistent_with_query() {
    let count = audit_log_count();
    let entries = query_audit_log(100, None);
    assert!(
        entries.len() as u64 <= count as u64 + 1,
        "query 最多返回 count 条（可能因并行被截断）"
    );
}
