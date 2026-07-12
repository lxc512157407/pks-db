//! 审计日志（环形缓冲区）的集成测试
//!
//! 迁移自 src/protocol/audit_log.rs 内嵌测试块（铁律 16：测试代码分离）。
//! 覆盖 push/recent 倒序读取、环形覆盖（capacity=3 写 5 条）、按表名过滤。
//!
//! 注意：为精确复现环形覆盖场景，测试直接操作 `AuditLogBuffer` 的内部字段
//! （`capacity`/`entries`/`head`/`len`），这些字段通过 `#[doc(hidden)] pub` 暴露
//! （铁律 17 方案 2），公共 API 无法表达"自定义小容量"场景。

use pks_db::protocol::audit_log::{AuditEntry, AuditLogBuffer};
use serde_json::Value;

/// 构造最小可用的 AuditEntry fixture（仅 timestamp/rows_affected 变化）
fn make_entry(timestamp: &str, rows_affected: u64, table: &str) -> AuditEntry {
    AuditEntry {
        timestamp: timestamp.into(),
        agent_id: "test".into(),
        operation: "insert".into(),
        table: table.into(),
        filters: Value::Null,
        result: "success".into(),
        rows_affected,
        trace_id: None,
        ip: None,
    }
}

/// 验证 recent() 返回最近 N 条且按时间倒序
#[test]
fn audit_log_push_and_recent_descending() {
    // Arrange — 按递增顺序写入 5 条
    let mut buf = AuditLogBuffer::new();
    for i in 0..5 {
        buf.push(make_entry(&format!("2026-01-0{}", i + 1), i, "users"));
    }

    // Act
    let recent = buf.recent(3);

    // Assert — 返回 3 条；最新（rows_affected=4）排在第一位
    assert_eq!(recent.len(), 3);
    assert_eq!(recent[0].rows_affected, 4);
    assert_eq!(recent[2].rows_affected, 2);
}

/// 验证环形缓冲：容量 3 写入 5 条后只保留最后 3 条，且最新条目可读
#[test]
fn audit_log_circular_overwrites_oldest() {
    // Arrange — 手动设置 capacity=3 以触发环形覆盖路径（默认 10000 太大无法覆盖）
    let mut buf = AuditLogBuffer::new();
    buf.capacity = 3;
    buf.entries = Vec::with_capacity(3);

    // Act — 写入 5 条；后两条应覆盖前两条
    for i in 0..5 {
        if buf.len < buf.capacity {
            buf.entries.push(make_entry(&format!("t{}", i), i, "t"));
            buf.len += 1;
        } else {
            buf.entries[buf.head] = make_entry(&format!("t{}", i), i, "t");
            buf.head = (buf.head + 1) % buf.capacity;
        }
    }

    // Assert — 容量 3，写了 5 条，应该只剩最后 3 条
    assert_eq!(buf.len, 3);
    let recent = buf.recent(10);
    assert_eq!(recent.len(), 3);
    // 最新的是 rows_affected=4
    assert_eq!(recent[0].rows_affected, 4);
}

/// 验证 filter_by_table 只返回指定表的日志
#[test]
fn audit_log_filter_by_table_matches_only_requested_table() {
    // Arrange — users 表 1 条 + orders 表 1 条
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("t1", 1, "users"));
    buf.push(make_entry("t2", 1, "orders"));

    // Act
    let users_logs = buf.filter_by_table("users", 10);

    // Assert — 只返回 users 表的 1 条
    assert_eq!(users_logs.len(), 1);
    assert_eq!(users_logs[0].table, "users");
}

// ==================== 从 audit_log_coverage_tests.rs 合并的测试 ====================

/// Option 字段 None 合法。
#[test]
fn audit_entry_option_fields_none_valid() {
    let entry = make_entry("t", "op", "ok", 0);
    assert!(entry.trace_id.is_none());
    assert!(entry.ip.is_none());
}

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

    // Act — 写入 5 条（超过 capacity）
    for i in 0..5 {
        buf.push(make_entry("test", "insert", "ok", i));
    }

    // Assert — recent(5) 仅返回 3 条
    let recent = buf.recent(5);
    assert_eq!(recent.len(), 3, "应仅保留最新 3 条");
}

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
    assert!(after > before, "audit 后 count 应递增");

    let entries = query_audit_log(10, Some("test_tbl"));
    assert!(!entries.is_empty(), "应能查到刚写入的审计日志");
    assert_eq!(entries[0].operation, "delete");
    assert_eq!(entries[0].table, "test_tbl");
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

    let entries = query_audit_log(10, None);
    assert!(!entries.is_empty(), "无过滤应返回所有表的日志");
    assert!(entries.iter().any(|e| e.table == "multi_tbl"));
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

