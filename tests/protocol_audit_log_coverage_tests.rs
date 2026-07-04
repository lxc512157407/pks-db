//! protocol/audit_log.rs 覆盖率驱动测试
//!
//! 对标源文件：src/protocol/audit_log.rs。
//! 补全已有 audit_log_tests.rs 未覆盖的分支：
//! - push() 的环形覆盖分支（len >= capacity 的 else 路径）
//! - recent() 在环形缓冲满时的索引分支
//! - is_empty() / len() / recent(0) / 空缓冲边界
//! - filter_by_table 的 limit 截断
//! - 全局 audit() / query_audit_log() / audit_log_count()

use pks_db::protocol::audit_log::{
    AuditEntry, AuditInput, AuditLogBuffer, audit, audit_log_count, query_audit_log,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;

// ====================================================================
// 辅助
// ====================================================================

fn make_entry(ts: &str, rows: u64, table: &str) -> AuditEntry {
    AuditEntry {
        timestamp: ts.into(),
        agent_id: "agent1".into(),
        operation: "insert".into(),
        table: table.into(),
        filters: Value::Null,
        result: "success".into(),
        rows_affected: rows,
        trace_id: None,
        ip: None,
    }
}

/// 构造小容量缓冲以触发环形覆盖路径（默认 10000 太大）
fn small_buffer(cap: usize) -> AuditLogBuffer {
    let mut buf = AuditLogBuffer::new();
    buf.capacity = cap;
    buf.entries = Vec::with_capacity(cap);
    buf
}

// ====================================================================
// push() — 环形覆盖分支（else 路径，line 72-76）
// ====================================================================

/// push() 在容量满后覆盖最旧条目（触发 else 分支）。
#[test]
fn push_overwrites_oldest_when_capacity_full() {
    // Arrange — capacity=3
    let mut buf = small_buffer(3);

    // Act — 写满 3 条后再写 2 条，触发环形覆盖
    for i in 0..5 {
        buf.push(make_entry(&format!("t{}", i), i, "tbl"));
    }

    // Assert — len 仍为 3（不超容量），最新的是 rows=4
    assert_eq!(buf.len, 3, "len 不应超过 capacity");
    let recent = buf.recent(10);
    assert_eq!(recent.len(), 3);
    assert_eq!(recent[0].rows_affected, 4, "最新应为 rows=4");
    assert_eq!(recent[1].rows_affected, 3);
    assert_eq!(
        recent[2].rows_affected, 2,
        "最旧应为 rows=2（0 和 1 被覆盖）"
    );
}

/// push() 环形覆盖后 head 正确前进（多轮覆盖）。
#[test]
fn push_circular_wraps_multiple_rounds() {
    // Arrange — capacity=2
    let mut buf = small_buffer(2);

    // Act — 写 6 条，应经历 3 轮完整覆盖
    for i in 0..6 {
        buf.push(make_entry("t", i * 10, "t"));
    }

    // Assert — 只剩最后 2 条（rows=40, rows=50）
    assert_eq!(buf.len, 2);
    let recent = buf.recent(10);
    assert_eq!(recent[0].rows_affected, 50);
    assert_eq!(recent[1].rows_affected, 40);
}

// ====================================================================
// recent() — 环形满缓冲索引分支
// ====================================================================

/// recent() 在满缓冲（环形模式）下正确按倒序返回。
#[test]
fn recent_on_full_ring_returns_correct_order() {
    // Arrange — capacity=3，写 5 条触发环形
    let mut buf = small_buffer(3);
    for i in 0..5 {
        buf.push(make_entry("t", i, "tbl"));
    }

    // Act — 在环形模式下读取
    let recent = buf.recent(3);

    // Assert — 倒序：4, 3, 2
    assert_eq!(recent.len(), 3);
    assert_eq!(recent[0].rows_affected, 4);
    assert_eq!(recent[1].rows_affected, 3);
    assert_eq!(recent[2].rows_affected, 2);
}

/// recent() limit=0 返回空 vec。
#[test]
fn recent_zero_limit_returns_empty() {
    // Arrange
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("t1", 1, "t"));

    // Act
    let recent = buf.recent(0);

    // Assert
    assert_eq!(recent.len(), 0);
}

/// recent() limit 超过 len 时返回全部。
#[test]
fn recent_limit_exceeds_len_returns_all() {
    // Arrange
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("t1", 1, "t"));
    buf.push(make_entry("t2", 2, "t"));

    // Act
    let recent = buf.recent(100);

    // Assert
    assert_eq!(recent.len(), 2);
}

// ====================================================================
// len() / is_empty()
// ====================================================================

/// 空缓冲 is_empty() 返回 true，len() 返回 0。
#[test]
fn empty_buffer_is_empty_and_zero_len() {
    // Arrange
    let buf = AuditLogBuffer::new();

    // Assert
    assert!(buf.is_empty(), "空缓冲应 is_empty");
    assert_eq!(buf.len(), 0);
}

/// 写入后 is_empty() 返回 false，len() 递增。
#[test]
fn non_empty_buffer_reports_correct_len() {
    // Arrange
    let mut buf = AuditLogBuffer::new();

    // Act
    buf.push(make_entry("t1", 1, "t"));
    buf.push(make_entry("t2", 2, "t"));

    // Assert
    assert!(!buf.is_empty());
    assert_eq!(buf.len(), 2);
}

// ====================================================================
// filter_by_table — limit 截断
// ====================================================================

/// filter_by_table limit 小于匹配数时截断。
#[test]
fn filter_by_table_truncates_to_limit() {
    // Arrange — 5 条同表记录
    let mut buf = AuditLogBuffer::new();
    for i in 0..5 {
        buf.push(make_entry("t", i, "users"));
    }

    // Act — 只取 2 条
    let result = buf.filter_by_table("users", 2);

    // Assert — 截断为 2 条，按倒序
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].rows_affected, 4, "应为最新");
    assert_eq!(result[1].rows_affected, 3);
}

/// filter_by_table 无匹配表返回空。
#[test]
fn filter_by_table_no_match_returns_empty() {
    // Arrange
    let mut buf = AuditLogBuffer::new();
    buf.push(make_entry("t", 1, "users"));

    // Act
    let result = buf.filter_by_table("nonexistent", 10);

    // Assert
    assert_eq!(result.len(), 0);
}

/// filter_by_table 空缓冲返回空。
#[test]
fn filter_by_table_empty_buffer_returns_empty() {
    // Arrange
    let buf = AuditLogBuffer::new();

    // Act
    let result = buf.filter_by_table("any", 10);

    // Assert
    assert_eq!(result.len(), 0);
}

// ====================================================================
// 全局 audit() / query_audit_log() / audit_log_count()
// ====================================================================

/// audit() 写入全局缓冲后 audit_log_count() 递增。
#[test]
fn audit_increments_global_count() {
    // Arrange — 记录写入前计数
    let before = audit_log_count();

    // Act — 写入一条带唯一 agent_id 的审计日志
    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!("active"));
    audit(
        "coverage-test-agent",
        AuditInput {
            operation: "insert",
            table: "coverage_table",
            filters: &filters,
            result: "success",
            rows_affected: 42,
            trace_id: Some("trace-xyz"),
            ip: Some("10.0.0.1"),
        },
    );

    // Assert — count 增加
    let after = audit_log_count();
    assert!(
        after > before,
        "audit() 后 count 应增加: before={}, after={}",
        before,
        after
    );
}

/// query_audit_log(limit, None) 返回最近条目（倒序）。
#[test]
fn query_audit_log_without_filter_returns_recent() {
    // Arrange — 写入唯一标识
    let mut filters = HashMap::new();
    filters.insert("marker".to_string(), json!("query-no-filter"));
    audit(
        "query-test-agent",
        AuditInput {
            operation: "update",
            table: "query_table",
            filters: &filters,
            result: "success",
            rows_affected: 1,
            trace_id: None,
            ip: None,
        },
    );

    // Act
    let entries = query_audit_log(5, None);

    // Assert — 应返回至少 1 条
    assert!(!entries.is_empty(), "应返回至少 1 条");
    // 最新条目应包含我们的 marker
    let found = entries
        .iter()
        .any(|e| e.agent_id == "query-test-agent" && e.operation == "update");
    assert!(found, "应找到刚写入的审计条目");
}

/// query_audit_log(limit, Some(table)) 按表名过滤。
#[test]
fn query_audit_log_with_table_filter_returns_matching() {
    // Arrange — 写入唯一表名
    let filters = HashMap::new();
    audit(
        "filter-test-agent",
        AuditInput {
            operation: "delete",
            table: "unique_filter_table_2026",
            filters: &filters,
            result: "success",
            rows_affected: 3,
            trace_id: Some("trace-filter"),
            ip: None,
        },
    );

    // Act
    let entries = query_audit_log(100, Some("unique_filter_table_2026"));

    // Assert — 只返回匹配表名的条目
    assert!(!entries.is_empty(), "应返回至少 1 条匹配");
    for e in &entries {
        assert_eq!(
            e.table, "unique_filter_table_2026",
            "所有返回条目应匹配表名"
        );
    }
    // 验证写入的字段值
    assert_eq!(entries[0].operation, "delete");
    assert_eq!(entries[0].rows_affected, 3);
    assert_eq!(entries[0].trace_id.as_deref(), Some("trace-filter"));
}

/// audit() 生成的 timestamp 符合 ISO 8601 格式（YYYY-MM-DDTHH:MM:SS.mmmZ）。
#[test]
fn audit_generates_iso8601_timestamp() {
    // Arrange
    let filters = HashMap::new();

    // Act
    audit(
        "ts-test-agent",
        AuditInput {
            operation: "insert",
            table: "ts_table",
            filters: &filters,
            result: "success",
            rows_affected: 0,
            trace_id: None,
            ip: None,
        },
    );

    // Assert — 查询最新条目，验证 timestamp 格式
    let entries = query_audit_log(10, Some("ts_table"));
    let entry = entries
        .iter()
        .find(|e| e.agent_id == "ts-test-agent")
        .expect("应找到刚写入的条目");
    // 格式检查：以 Z 结尾，包含 T 和 .
    assert!(entry.timestamp.ends_with('Z'), "timestamp 应以 Z 结尾");
    assert!(entry.timestamp.contains('T'), "timestamp 应包含 T 分隔符");
    assert!(entry.timestamp.contains('.'), "timestamp 应包含毫秒分隔符");
}

/// audit() 空过滤器映射序列化为空 JSON Object。
#[test]
fn audit_empty_filters_serializes_as_empty_object() {
    // Arrange
    let filters = HashMap::new();

    // Act
    audit(
        "empty-filter-agent",
        AuditInput {
            operation: "insert",
            table: "empty_filter_table",
            filters: &filters,
            result: "success",
            rows_affected: 0,
            trace_id: None,
            ip: None,
        },
    );

    // Assert
    let entries = query_audit_log(10, Some("empty_filter_table"));
    let entry = entries
        .iter()
        .find(|e| e.agent_id == "empty-filter-agent")
        .expect("应找到条目");
    assert!(
        entry.filters.is_object(),
        "空 filters 应序列化为 JSON Object"
    );
    assert_eq!(
        entry.filters.as_object().map(|m| m.len()),
        Some(0),
        "空 filters 对象应有 0 个键"
    );
}

/// audit() 带过滤器映射序列化为对应 JSON Object。
#[test]
fn audit_non_empty_filters_serialized_correctly() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("count".to_string(), json!(10));
    filters.insert("name".to_string(), json!("test"));

    // Act
    audit(
        "multi-filter-agent",
        AuditInput {
            operation: "update",
            table: "multi_filter_table",
            filters: &filters,
            result: "error",
            rows_affected: 0,
            trace_id: None,
            ip: None,
        },
    );

    // Assert
    let entries = query_audit_log(10, Some("multi_filter_table"));
    let entry = entries
        .iter()
        .find(|e| e.agent_id == "multi-filter-agent")
        .expect("应找到条目");
    assert_eq!(entry.result, "error");
    assert_eq!(entry.filters["count"], json!(10));
    assert_eq!(entry.filters["name"], json!("test"));
    assert_eq!(entry.filters.as_object().map(|m| m.len()), Some(2));
}

/// audit() 无 trace_id 和 ip 时字段为 None。
#[test]
fn audit_without_trace_and_ip_sets_none() {
    // Arrange
    let filters = HashMap::new();

    // Act
    audit(
        "none-fields-agent",
        AuditInput {
            operation: "insert",
            table: "none_fields_table",
            filters: &filters,
            result: "success",
            rows_affected: 1,
            trace_id: None,
            ip: None,
        },
    );

    // Assert
    let entries = query_audit_log(10, Some("none_fields_table"));
    let entry = entries
        .iter()
        .find(|e| e.agent_id == "none-fields-agent")
        .expect("应找到条目");
    assert_eq!(entry.trace_id, None);
    assert_eq!(entry.ip, None);
}

// ====================================================================
// AuditEntry serde roundtrip
// ====================================================================

/// AuditEntry serde 序列化/反序列化 roundtrip 保持字段一致。
#[test]
fn audit_entry_serde_roundtrip_preserves_all_fields() {
    // Arrange
    let entry = AuditEntry {
        timestamp: "2026-06-26T12:00:00.000Z".into(),
        agent_id: "roundtrip-agent".into(),
        operation: "delete".into(),
        table: "roundtrip_table".into(),
        filters: json!({"key": "value", "num": 42}),
        result: "error".into(),
        rows_affected: 99,
        trace_id: Some("trace-123".into()),
        ip: Some("192.168.1.1".into()),
    };

    // Act
    let json_str = serde_json::to_string(&entry).expect("序列化失败");
    let back: AuditEntry = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert — 逐字段比较
    assert_eq!(back.timestamp, entry.timestamp);
    assert_eq!(back.agent_id, entry.agent_id);
    assert_eq!(back.operation, entry.operation);
    assert_eq!(back.table, entry.table);
    assert_eq!(back.filters, entry.filters);
    assert_eq!(back.result, entry.result);
    assert_eq!(back.rows_affected, entry.rows_affected);
    assert_eq!(back.trace_id, entry.trace_id);
    assert_eq!(back.ip, entry.ip);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// push() 后 len 永不超过 capacity。
    #[test]
    fn push_never_exceeds_capacity(
        n_pushes in 0usize..50,
        cap in 1usize..20
    ) {
        let mut buf = small_buffer(cap);
        for i in 0..n_pushes {
            buf.push(make_entry("t", i as u64, "tbl"));
        }
        prop_assert!(
            buf.len <= cap,
            "len={} 不应超过 capacity={}",
            buf.len,
            cap
        );
    }

    /// recent(limit) 返回长度恒不超过 limit 且不超过 len。
    #[test]
    fn recent_never_exceeds_limit(
        n_pushes in 0usize..30,
        cap in 5usize..50,
        limit in 0usize..60
    ) {
        let mut buf = small_buffer(cap);
        for i in 0..n_pushes {
            buf.push(make_entry("t", i as u64, "tbl"));
        }
        let result = buf.recent(limit);
        let expected_max = limit.min(buf.len);
        prop_assert_eq!(result.len(), expected_max);
    }

    /// filter_by_table 返回的每一条都匹配指定表名。
    #[test]
    fn filter_by_table_all_results_match(
        n in 1usize..20,
        target_table in "[a-z]{1,5}"
    ) {
        let mut buf = AuditLogBuffer::new();
        for i in 0..n {
            // 一半写入目标表，一半写入其他表
            let table = if i % 2 == 0 { target_table.as_str() } else { "other" };
            buf.push(make_entry("t", i as u64, table));
        }
        let result = buf.filter_by_table(&target_table, 100);
        for entry in &result {
            prop_assert_eq!(&entry.table, &target_table);
        }
    }
}
