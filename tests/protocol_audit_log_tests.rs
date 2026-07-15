//! protocol/audit_log.rs 环形缓冲 + 审计管理器加固测试
//!
//! 对标源文件：src/protocol/audit_log.rs（AuditLogBuffer 环形缓冲 + AuditLogManager）。
//! 定位：既有覆盖仅 61%；**环形覆盖（capacity 满后 head 回绕）/ capacity=0 防御 /
//! AuditLogManager.audit 时间戳与查询** 未充分测试。内嵌 mod tests 仅有 helper 无用例。
//!
//! 加固要点（test-quality-hardening 7 步）：
//! - 步骤 B：环形缓冲边界（未满追加 / 满后覆盖 / capacity=0 / limit=0）
//! - 步骤 C：proptest ≥3（容量不变量 / recent 倒序 / filter_by_table 一致）
//! - 步骤 G：query_audit_log 带/不带 table_filter 两条分支

use pks_db::protocol::audit_log::{AuditEntry, AuditInput, AuditLogBuffer, AuditLogManager};
use proptest::prelude::*;
use serde_json::Value;
use std::collections::HashMap;

fn entry(table: &str, op: &str) -> AuditEntry {
    AuditEntry {
        timestamp: "t".into(),
        agent_id: "a".into(),
        operation: op.into(),
        table: table.into(),
        filters: Value::Null,
        result: "success".into(),
        rows_affected: 1,
        trace_id: None,
        ip: None,
    }
}

fn buffer_with_capacity(cap: usize) -> AuditLogBuffer {
    let mut b = AuditLogBuffer::new();
    b.capacity = cap;
    b
}

// ===========================================================================
// 基础追加 + recent 倒序
// ===========================================================================

#[test]
fn push_appends_and_recent_returns_reverse_chronological() {
    let mut buf = buffer_with_capacity(10);
    buf.push(entry("t1", "insert"));
    buf.push(entry("t1", "update"));
    buf.push(entry("t1", "delete"));

    assert_eq!(buf.len(), 3);
    assert!(!buf.is_empty());

    let recent = buf.recent(10);
    // 倒序：最新在前
    assert_eq!(recent[0].operation, "delete");
    assert_eq!(recent[1].operation, "update");
    assert_eq!(recent[2].operation, "insert");
}

#[test]
fn recent_limit_truncates_to_most_recent() {
    let mut buf = buffer_with_capacity(10);
    for i in 0..5 {
        buf.push(entry("t", &format!("op{i}")));
    }
    let recent = buf.recent(2);
    assert_eq!(recent.len(), 2, "limit=2 应只返回 2 条");
    assert_eq!(recent[0].operation, "op4", "最新在前");
    assert_eq!(recent[1].operation, "op3");
}

#[test]
fn recent_zero_returns_empty() {
    let mut buf = buffer_with_capacity(10);
    buf.push(entry("t", "op"));
    assert!(buf.recent(0).is_empty(), "limit=0 应返回空");
}

// ===========================================================================
// 环形覆盖（步骤 B 核心边界）
// ===========================================================================

/// capacity=3，写入 5 条 → 仅保留最后 3 条（head 回绕覆盖最旧）。
#[test]
fn ring_buffer_overwrites_oldest_when_full() {
    let mut buf = buffer_with_capacity(3);
    for op in ["op0", "op1", "op2", "op3", "op4"] {
        buf.push(entry("t", op));
    }

    assert_eq!(buf.len(), 3, "满容量后 len 应锁定为 capacity");
    let recent = buf.recent(3);
    // 应保留 op2/op3/op4（最旧的 op0/op1 被覆盖），最新 op4 在前
    assert_eq!(recent[0].operation, "op4");
    assert_eq!(recent[1].operation, "op3");
    assert_eq!(recent[2].operation, "op2");
}

/// 环形缓冲连续多轮覆盖：写入 capacity×2 条后仍只保留最后 capacity 条。
#[test]
fn ring_buffer_survives_multiple_wraparound_cycles() {
    let cap = 4;
    let mut buf = buffer_with_capacity(cap);
    for i in 0..(cap * 3) {
        buf.push(entry("t", &format!("op{i}")));
    }
    assert_eq!(buf.len(), cap);
    let recent = buf.recent(cap);
    // 最后 cap 条：op(3*cap-cap)..(3*cap-1) = op8..op11（cap=4）
    let expected: Vec<String> = (cap * 3 - cap..cap * 3).map(|i| format!("op{i}")).collect();
    let got: Vec<String> = recent.iter().map(|e| e.operation.clone()).collect();
    // recent 倒序：最新在前
    let mut want = expected.clone();
    want.reverse();
    assert_eq!(got, want, "多轮覆盖后应只剩最后 capacity 条（倒序）");
}

/// capacity=0：push 无副作用，recent 返回空（防 % 0 / 越界 panic）。
#[test]
fn zero_capacity_buffer_push_is_noop_and_never_panics() {
    let mut buf = buffer_with_capacity(0);
    buf.push(entry("t", "op"));
    buf.push(entry("t", "op2"));

    assert_eq!(buf.len(), 0, "capacity=0 不应累积");
    assert!(buf.is_empty());
    assert!(buf.recent(5).is_empty(), "capacity=0 recent 应空");
}

// ===========================================================================
// filter_by_table
// ===========================================================================

#[test]
fn filter_by_table_returns_only_matching_entries_truncated() {
    let mut buf = buffer_with_capacity(10);
    buf.push(entry("users", "insert"));
    buf.push(entry("orders", "insert"));
    buf.push(entry("users", "update"));
    buf.push(entry("users", "delete"));

    let users = buf.filter_by_table("users", 10);
    assert_eq!(users.len(), 3, "应返回 3 条 users");
    assert!(users.iter().all(|e| e.table == "users"));

    // limit 截断
    let limited = buf.filter_by_table("users", 1);
    assert_eq!(limited.len(), 1);

    // 不存在的表 → 空
    assert!(buf.filter_by_table("nonexistent", 10).is_empty());
}

// ===========================================================================
// AuditLogManager（实例级，可隔离）
// ===========================================================================

fn input<'a>(op: &'a str, table: &'a str, filters: &'a HashMap<String, Value>) -> AuditInput<'a> {
    AuditInput {
        operation: op,
        table,
        filters,
        result: "success",
        rows_affected: 1,
        trace_id: Some("trace-1"),
        ip: Some("10.0.0.1"),
    }
}

#[test]
fn manager_audit_records_and_query_returns_entries() {
    let mgr = AuditLogManager::new();
    let filters = HashMap::new();

    mgr.audit("agent-A", input("insert", "users", &filters))
        .expect("audit 应成功");
    mgr.audit("agent-B", input("insert", "orders", &filters))
        .expect("audit 应成功");

    assert_eq!(mgr.audit_log_count(), 2, "应记录 2 条");

    let all = mgr.query_audit_log(10, None);
    assert_eq!(all.len(), 2);
    // 最新在前
    assert_eq!(all[0].agent_id, "agent-B");
    assert_eq!(all[0].table, "orders");
    assert_eq!(all[0].trace_id.as_deref(), Some("trace-1"));
    assert_eq!(all[0].ip.as_deref(), Some("10.0.0.1"));
    // 时间戳为 ISO 8601 格式（含 T 与 Z）
    assert!(
        all[0].timestamp.ends_with('Z') && all[0].timestamp.contains('T'),
        "时间戳应为 ISO 8601，实际 {}",
        all[0].timestamp
    );
}

/// query_audit_log 带 table_filter 分支（步骤 G）。
#[test]
fn manager_query_with_table_filter_isolates_table() {
    let mgr = AuditLogManager::new();
    let filters = HashMap::new();
    mgr.audit("a", input("insert", "users", &filters)).unwrap();
    mgr.audit("a", input("insert", "orders", &filters)).unwrap();
    mgr.audit("a", input("update", "users", &filters)).unwrap();

    let users = mgr.query_audit_log(10, Some("users"));
    assert_eq!(users.len(), 2);
    assert!(users.iter().all(|e| e.table == "users"));
}

/// AuditEntry serde 往返。
#[test]
fn audit_entry_serde_roundtrips() {
    let e = entry("t", "op");
    let json = serde_json::to_string(&e).expect("序列化");
    let back: AuditEntry = serde_json::from_str(&json).expect("反序列化");
    assert_eq!(back.table, "t");
    assert_eq!(back.operation, "op");
}

// ===========================================================================
// 全局 free fn shim（audit / query_audit_log / audit_log_count）
// 注：三者委托全局静态 GLOBAL_AUDIT_MANAGER（跨测试共享），故只断言单调/非空，不断言精确数。
// ===========================================================================

/// 全局 shim 三函数联动：audit 写入后 count 递增、query 可读到。
#[test]
fn global_shim_audit_query_count_are_consistent() {
    use pks_db::protocol::audit_log::{audit, audit_log_count, query_audit_log};

    let before = audit_log_count();
    let filters = HashMap::new();
    // Act — 全局写入一条
    audit("global-agent", input("insert", "global_table", &filters));

    // Assert — count 至少递增 1，query 能读到刚写入的表
    let after = audit_log_count();
    assert!(
        after > before,
        "全局 audit 后 count 应递增（{before} → {after}）"
    );

    let entries = query_audit_log(1000, Some("global_table"));
    assert!(
        entries
            .iter()
            .any(|e| e.agent_id == "global-agent" && e.table == "global_table"),
        "全局 query 应能读到刚写入的 global_table 条目"
    );
}

// ===========================================================================
// proptest 不变量（步骤 C，≥3）
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// C1 容量不变量：写入 N 条到 capacity C 的缓冲，len 恒等于 min(N, C)。
    #[test]
    fn ring_buffer_len_is_min_of_pushes_and_capacity(
        c in 1u32..50, n in 0u32..120
    ) {
        let mut buf = buffer_with_capacity(c as usize);
        for i in 0..n {
            buf.push(entry("t", &format!("op{i}")));
        }
        let expected = (n as usize).min(c as usize);
        prop_assert_eq!(buf.len(), expected, "len 必须 == min(N, capacity)");
    }

    /// C2 recent 倒序一致性：recent(len) 长度 == len，且每条 operation 单调递减（最新在前）。
    #[test]
    fn recent_returns_all_in_reverse_order(
        c in 5u32..20, n in 1u32..20
    ) {
        let mut buf = buffer_with_capacity(c as usize);
        for i in 0..n {
            buf.push(entry("t", &format!("op{i}")));
        }
        let recent = buf.recent(buf.len());
        prop_assert_eq!(recent.len(), buf.len());
        // 每条都比前一条更旧（operation 数字非增）—— 仅在未覆盖阶段（n<=c）严格递减
        if (n as usize) <= c as usize {
            for w in recent.windows(2) {
                let a: u32 = w[0].operation[2..].parse().unwrap_or(0);
                let b: u32 = w[1].operation[2..].parse().unwrap_or(0);
                prop_assert!(a > b, "recent 应倒序（最新在前），{} <= {}", a, b);
            }
        }
    }

    /// C3 filter_by_table 一致性：filter(table) ⊆ all，且全部 table 匹配。
    #[test]
    fn filter_by_table_is_subset_of_all_matching(
        c in 10u32..30
    ) {
        let mut buf = buffer_with_capacity(c as usize);
        for i in 0..c {
            let table = if i % 2 == 0 { "even" } else { "odd" };
            buf.push(entry(table, &format!("op{i}")));
        }
        let evens = buf.filter_by_table("even", c as usize);
        prop_assert!(evens.iter().all(|e| e.table == "even"), "过滤结果必须全部匹配");
        let even_count = (c as usize + 1) / 2; // i=0,2,4,... < c
        prop_assert_eq!(evens.len(), even_count);
    }
}
