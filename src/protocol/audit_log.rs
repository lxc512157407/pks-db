//! DSQP v1.5 审计日志 (§10.3.6)
//!
//! 所有写操作（insert/update/delete/actuate）必须记录审计 trail，
//! 含操作者、时间、操作类型、表名、过滤条件、结果、影响行数。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::RwLock;

/// 审计日志条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    /// ISO 8601 时间戳
    pub timestamp: String,
    /// 操作者 ID（agent_id / session_id）
    pub agent_id: String,
    /// 操作类型
    pub operation: String,
    /// 目标表
    pub table: String,
    /// 过滤条件（JSON）
    pub filters: Value,
    /// 执行结果: "success" | "error"
    pub result: String,
    /// 影响行数
    pub rows_affected: u64,
    /// trace_id（如有）
    pub trace_id: Option<String>,
    /// 来源 IP（如有）
    pub ip: Option<String>,
}

/// 全局审计日志缓冲区（环形缓冲，保留最近 10000 条）
// S-3 TODO: instance-ize — global static 破坏多实例隔离
#[doc(hidden)]
pub static AUDIT_LOG: once_cell::sync::Lazy<RwLock<AuditLogBuffer>> =
    once_cell::sync::Lazy::new(|| RwLock::new(AuditLogBuffer::new()));

/// 环形缓冲区
pub struct AuditLogBuffer {
    // 铁律 17 方案 2：集成测试（tests/audit_log_tests.rs）需直接操作底层字段
    // 来精确复现环形覆盖场景（capacity=3 + 写入 5 条），公共 API 无法表达此场景。
    #[doc(hidden)]
    pub entries: Vec<AuditEntry>,
    #[doc(hidden)]
    pub capacity: usize,
    #[doc(hidden)]
    pub head: usize,
    #[doc(hidden)]
    pub len: usize,
}

impl AuditLogBuffer {
    // 铁律 17 方案 2：集成测试需精确控制 capacity 以验证环形覆盖行为，
    // 公共 API 无法覆盖此场景，故通过 #[doc(hidden)] pub 暴露给 tests/
    #[doc(hidden)]
    pub fn new() -> Self {
        Self {
            entries: Vec::with_capacity(10000),
            capacity: 10000,
            head: 0,
            len: 0,
        }
    }

    /// 写入一条审计日志
    pub fn push(&mut self, entry: AuditEntry) {
        // 防御：零容量时无副作用返回，避免 `entries[0]` 越界与 `% 0` 除零 panic。
        // capacity 由 #[doc(hidden)] pub 字段暴露（测试可构造任意值），
        // 故必须对 0 做防御，不能假设恒为 new() 的 10000。
        if self.capacity == 0 {
            return;
        }
        if self.len < self.capacity {
            self.entries.push(entry);
            self.len += 1;
        } else {
            // 环形覆盖
            self.entries[self.head] = entry;
            self.head = (self.head + 1) % self.capacity;
        }
    }

    /// 读取最近 N 条审计日志（按时间倒序）
    pub fn recent(&self, limit: usize) -> Vec<AuditEntry> {
        let mut result = Vec::with_capacity(limit.min(self.len));
        // 从最新到最旧遍历
        for i in 0..self.len.min(limit) {
            let idx = if self.len < self.capacity {
                self.len - 1 - i
            } else {
                // 环形缓冲：head 的前一个是最新的
                (self.head + self.capacity - 1 - i) % self.capacity
            };
            result.push(self.entries[idx].clone());
        }
        result
    }

    /// 按表名过滤查询
    /// B18: 扫描全部条目再过滤，而非先取 recent(limit) 再过滤（避免遗漏数据）
    pub fn filter_by_table(&self, table: &str, limit: usize) -> Vec<AuditEntry> {
        let mut result: Vec<AuditEntry> = self
            .recent(self.len)
            .into_iter()
            .filter(|e| e.table == table)
            .collect();
        result.truncate(limit);
        result
    }

    /// 总条数
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// audit 调用输入（除 agent_id 与内部计算的 timestamp 外的字段）
pub struct AuditInput<'a> {
    pub operation: &'a str,
    pub table: &'a str,
    pub filters: &'a HashMap<String, Value>,
    pub result: &'a str,
    pub rows_affected: u64,
    pub trace_id: Option<&'a str>,
    pub ip: Option<&'a str>,
}

/// 记录审计日志（公共接口）
pub fn audit(agent_id: &str, input: AuditInput) {
    let entry = AuditEntry {
        // PR5 修复：使用 RFC 3339 / ISO 8601 格式时间戳（UTC）
        // 格式：YYYY-MM-DDTHH:MM:SS.mmmZ
        timestamp: {
            let dur = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let secs = dur.as_secs();
            let millis = dur.subsec_millis();
            let (year, month, day, hour, minute, second) =
                super::audit_log_helpers::unix_to_utc(secs);
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
                year, month, day, hour, minute, second, millis
            )
        },
        agent_id: agent_id.to_string(),
        operation: input.operation.to_string(),
        table: input.table.to_string(),
        filters: serde_json::to_value(input.filters).unwrap_or(Value::Null),
        result: input.result.to_string(),
        rows_affected: input.rows_affected,
        trace_id: input.trace_id.map(|s| s.to_string()),
        ip: input.ip.map(|s| s.to_string()),
    };

    // PROTO-001 修复：锁失败不再静默丢弃审计条目（fail-open 但必须记录）
    match AUDIT_LOG.write() {
        Ok(mut buf) => buf.push(entry),
        Err(_) => {
            tracing::warn!(
                agent = %entry.agent_id,
                op = %entry.operation,
                table = %entry.table,
                "审计日志写入锁中毒，审计条目已丢弃"
            );
        }
    }
}

/// 查询审计日志（公共接口）
pub fn query_audit_log(limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
    match AUDIT_LOG.read() {
        Ok(buf) => match table_filter {
            Some(t) => buf.filter_by_table(t, limit),
            None => buf.recent(limit),
        },
        _ => {
            vec![]
        }
    }
}

/// 审计日志总条数
pub fn audit_log_count() -> usize {
    AUDIT_LOG.read().map(|buf| buf.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn e(table: &str) -> AuditEntry {
        AuditEntry { timestamp: "t".into(), agent_id: "a".into(), operation: "op".into(),
            table: table.into(), filters: Value::Null, result: "ok".into(),
            rows_affected: 1, trace_id: None, ip: None }
    }

    /// push 递增 len，recent 倒序
    #[test]
    fn push_recent_and_len() {
        let mut buf = AuditLogBuffer::new();
        assert!(buf.is_empty());
        buf.push(e("a")); buf.push(e("b"));
        assert_eq!(buf.len(), 2);
        let r = buf.recent(10);
        assert_eq!((r[0].table.as_str(), r[1].table.as_str()), ("b", "a"));
    }

    /// 环形覆盖 + filter_by_table 截断
    #[test]
    fn ring_overwrite_and_filter() {
        let mut buf = AuditLogBuffer { entries: Vec::new(), capacity: 3, head: 0, len: 0 };
        for i in 0..5 { buf.push(e(&format!("t{i}"))); }
        assert_eq!(buf.len(), 3);
        assert_eq!(buf.recent(10)[0].table, "t4");
        assert_eq!(buf.filter_by_table("t4", 10).len(), 1);
    }

    /// 全局函数 audit → query_audit_log → audit_log_count 端到端
    /// 串行执行避免全局 AUDIT_LOG 污染（不依赖并行顺序）
    #[test]
    fn global_audit_query_count_roundtrip() {
        let before = audit_log_count();
        let mut m = HashMap::new();
        m.insert("k".into(), Value::Null);
        audit(
            "agent1",
            AuditInput {
                operation: "insert",
                table: "roundtrip_tbl",
                filters: &m,
                result: "success",
                rows_affected: 1,
                trace_id: Some("t1"),
                ip: None,
            },
        );
        assert!(audit_log_count() > before, "count must increase after audit()");
        let entries = query_audit_log(100, Some("roundtrip_tbl"));
        assert!(entries.iter().any(|x| x.agent_id == "agent1"), "query must find inserted audit");
        assert!(query_audit_log(100, Some("nonexistent_tbl")).is_empty(), "miss table returns empty");
    }
}
