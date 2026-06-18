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
pub static AUDIT_LOG: once_cell::sync::Lazy<RwLock<AuditLogBuffer>> =
    once_cell::sync::Lazy::new(|| RwLock::new(AuditLogBuffer::new()));

/// 环形缓冲区
pub struct AuditLogBuffer {
    entries: Vec<AuditEntry>,
    capacity: usize,
    head: usize,
    len: usize,
}

impl AuditLogBuffer {
    fn new() -> Self {
        Self {
            entries: Vec::with_capacity(10000),
            capacity: 10000,
            head: 0,
            len: 0,
        }
    }

    /// 写入一条审计日志
    pub fn push(&mut self, entry: AuditEntry) {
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

/// 记录审计日志（公共接口）
#[allow(clippy::too_many_arguments)]
pub fn audit(
    agent_id: &str,
    operation: &str,
    table: &str,
    filters: &HashMap<String, Value>,
    result: &str,
    rows_affected: u64,
    trace_id: Option<&str>,
    ip: Option<&str>,
) {
    let entry = AuditEntry {
        // PR5 修复：使用 RFC 3339 / ISO 8601 格式时间戳（UTC）
        // 格式：YYYY-MM-DDTHH:MM:SS.mmmZ
        timestamp: {
            let dur = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let secs = dur.as_secs();
            let millis = dur.subsec_millis();
            // 将 Unix 时间戳转换为 UTC 日历时间（不依赖 chrono）
            let (year, month, day, hour, minute, second) = unix_to_utc(secs);
            format!(
                "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
                year, month, day, hour, minute, second, millis
            )
        },
        agent_id: agent_id.to_string(),
        operation: operation.to_string(),
        table: table.to_string(),
        filters: serde_json::to_value(filters).unwrap_or(Value::Null),
        result: result.to_string(),
        rows_affected,
        trace_id: trace_id.map(|s| s.to_string()),
        ip: ip.map(|s| s.to_string()),
    };

    if let Ok(mut buf) = AUDIT_LOG.write() {
        buf.push(entry);
    }
}

/// 查询审计日志（公共接口）
pub fn query_audit_log(limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
    if let Ok(buf) = AUDIT_LOG.read() {
        match table_filter {
            Some(t) => buf.filter_by_table(t, limit),
            None => buf.recent(limit),
        }
    } else {
        vec![]
    }
}

/// 审计日志总条数
pub fn audit_log_count() -> usize {
    AUDIT_LOG.read().map(|buf| buf.len()).unwrap_or(0)
}

/// PR5: 将 Unix 时间戳（秒）转换为 UTC 日历时间组件
///
/// 纯算术实现，不依赖 chrono。基于公历历法规则。
fn unix_to_utc(secs: u64) -> (u32, u32, u32, u32, u32, u32) {
    let total_days = secs / 86400;
    let rem_secs = secs % 86400;
    let hour = (rem_secs / 3600) as u32;
    let minute = ((rem_secs % 3600) / 60) as u32;
    let second = (rem_secs % 60) as u32;

    // 从 1970-01-01 开始计算年月日
    let mut year = 1970u32;
    let mut days_left = total_days as u32;

    loop {
        let days_in_year = if is_leap_year(year) { 366 } else { 365 };
        if days_left < days_in_year {
            break;
        }
        days_left -= days_in_year;
        year += 1;
    }

    let month_lens = if is_leap_year(year) {
        [31u32, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    } else {
        [31u32, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    };

    let mut month = 1u32;
    for &ml in &month_lens {
        if days_left < ml {
            break;
        }
        days_left -= ml;
        month += 1;
    }
    let day = days_left + 1;
    (year, month, day, hour, minute, second)
}

/// 判断闰年
fn is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_audit_log_push_and_recent() {
        let mut buf = AuditLogBuffer::new();
        for i in 0..5 {
            buf.push(AuditEntry {
                timestamp: format!("2026-01-0{}", i + 1),
                agent_id: "test".into(),
                operation: "insert".into(),
                table: "users".into(),
                filters: Value::Null,
                result: "success".into(),
                rows_affected: i,
                trace_id: None,
                ip: None,
            });
        }
        let recent = buf.recent(3);
        assert_eq!(recent.len(), 3);
        // 最新的是 rows_affected=4
        assert_eq!(recent[0].rows_affected, 4);
        assert_eq!(recent[2].rows_affected, 2);
    }

    #[test]
    fn test_audit_log_circular() {
        let mut buf = AuditLogBuffer::new();
        buf.capacity = 3;
        buf.entries = Vec::with_capacity(3);
        for i in 0..5 {
            if buf.len < buf.capacity {
                buf.entries.push(AuditEntry {
                    timestamp: format!("t{}", i),
                    agent_id: "t".into(),
                    operation: "insert".into(),
                    table: "t".into(),
                    filters: Value::Null,
                    result: "success".into(),
                    rows_affected: i,
                    trace_id: None,
                    ip: None,
                });
                buf.len += 1;
            } else {
                buf.entries[buf.head] = AuditEntry {
                    timestamp: format!("t{}", i),
                    agent_id: "t".into(),
                    operation: "insert".into(),
                    table: "t".into(),
                    filters: Value::Null,
                    result: "success".into(),
                    rows_affected: i,
                    trace_id: None,
                    ip: None,
                };
                buf.head = (buf.head + 1) % buf.capacity;
            }
        }
        // 容量 3，写了 5 条，应该只剩最后 3 条
        assert_eq!(buf.len, 3);
        let recent = buf.recent(10);
        assert_eq!(recent.len(), 3);
        // 最新的是 rows_affected=4
        assert_eq!(recent[0].rows_affected, 4);
    }

    #[test]
    fn test_audit_filter_by_table() {
        let mut buf = AuditLogBuffer::new();
        buf.push(AuditEntry {
            timestamp: "t1".into(),
            agent_id: "a".into(),
            operation: "insert".into(),
            table: "users".into(),
            filters: Value::Null,
            result: "success".into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
        });
        buf.push(AuditEntry {
            timestamp: "t2".into(),
            agent_id: "a".into(),
            operation: "delete".into(),
            table: "orders".into(),
            filters: Value::Null,
            result: "success".into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
        });

        let users_logs = buf.filter_by_table("users", 10);
        assert_eq!(users_logs.len(), 1);
        assert_eq!(users_logs[0].table, "users");
    }
}
