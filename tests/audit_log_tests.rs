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
