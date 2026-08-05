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

/// S-3 FIXED: 实例级审计日志管理器 — 支持多实例隔离
///
/// 实例级审计日志管理器。内存环形缓冲为主，可选挂接文件持久化（`AuditLogPersistence`）。
pub struct AuditLogManager {
    buffer: RwLock<AuditLogBuffer>,
    /// 🟠-1 修复（07-protocol）：可选文件持久化。None = 纯内存（默认/向后兼容）。
    persistence: Option<crate::protocol::audit_log_persist::AuditLogPersistence>,
}

impl Default for AuditLogManager {
    fn default() -> Self {
        Self {
            buffer: RwLock::new(AuditLogBuffer::new()),
            persistence: None,
        }
    }
}

impl AuditLogManager {
    /// 创建新的审计日志管理器（纯内存，默认）
    pub fn new() -> Self {
        Self::default()
    }

    /// 从 AuditConfig 创建。
    ///
    /// 🟠-1 修复（07-protocol）：当 `config.enabled == true` 时启用文件持久化，
    /// 否则纯内存（向后兼容）。`config.dir` 为绝对路径或相对当前工作目录。
    pub fn from_config(config: &crate::config::AuditConfig) -> crate::error::PksResult<Self> {
        let persistence = if config.enabled {
            match crate::protocol::audit_log_persist::AuditLogPersistence::new(&config.dir) {
                Ok(p) => {
                    tracing::info!(
                        dir = %config.dir,
                        fsync_interval_secs = config.fsync_interval_secs,
                        "审计日志文件持久化已启用"
                    );
                    Some(p)
                }
                Err(e) => {
                    // fail-open：持久化初始化失败不阻断启动，降级为纯内存并告警
                    tracing::warn!(
                        dir = %config.dir,
                        error = %e,
                        "审计日志持久化初始化失败，降级为纯内存（审计记录重启将丢失）"
                    );
                    None
                }
            }
        } else {
            None
        };
        Ok(Self {
            buffer: RwLock::new(AuditLogBuffer::new()),
            persistence,
        })
    }

    /// 记录审计日志
    pub fn audit(&self, agent_id: &str, input: AuditInput) -> crate::error::PksResult<()> {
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

        // PROTO-001 / E3：锁中毒不再静默丢弃——返回 Err，由调用方决定 fail-closed。
        // DDL（create/drop_table）propagate 拒绝操作；已提交写 / clear 用 `let _ =` 忽略
        // （audit 内部已 tracing::error，避免对已落盘操作返回假错误致客户端误重试）。
        match self.buffer.write() {
            Ok(mut buf) => {
                buf.push(entry.clone());
            }
            Err(_) => {
                tracing::error!(
                    agent = %entry.agent_id,
                    op = %entry.operation,
                    table = %entry.table,
                    "审计日志写入锁中毒，审计条目丢失（PROTO-001：返回 Err）"
                );
                return Err(crate::error::PksError::Internal(
                    "审计日志锁中毒，无法写入审计条目".into(),
                ));
            }
        }

        // 🟠-1 修复（07-protocol）：写入文件持久化（fail-open）。
        // 持久化失败仅记录错误日志，不阻断已成功的业务操作、不向调用方返回假错误。
        // 设计权衡：审计 fail-open（丢失审计条目）比 fail-closed（已落盘操作报错致客户端误重试）
        // 对业务更安全；若需 fail-closed，调用方可检查 persistence 是否 Some。
        if let Some(p) = &self.persistence {
            if let Err(e) = p.append(&entry) {
                tracing::warn!(
                    agent = %entry.agent_id,
                    op = %entry.operation,
                    table = %entry.table,
                    error = %e,
                    "审计日志文件持久化失败（fail-open：内存已记录，文件未写入）"
                );
            }
        }

        Ok(())
    }

    /// 查询审计日志
    pub fn query_audit_log(&self, limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
        match self.buffer.read() {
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
    pub fn audit_log_count(&self) -> usize {
        self.buffer.read().map(|buf| buf.len()).unwrap_or(0)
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

// D1：生产路径审计管理器已实例化（DsqpExecutor.audit_manager，消除多实例审计串扰）。
// 下列全局 free fn 保留为**测试兼容 shim**（委托静态 AuditLogManager），仅供遗留单实例测试使用；
// 生产代码已全部改走 `self.{executor.}audit_manager.<method>()`。同 RESULT_BUFFER 模式。
static GLOBAL_AUDIT_MANAGER: once_cell::sync::Lazy<AuditLogManager> =
    once_cell::sync::Lazy::new(AuditLogManager::new);

/// 记录审计日志（测试兼容 shim，委托全局实例；生产用 executor.audit_manager）
pub fn audit(agent_id: &str, input: AuditInput) {
    let _ = GLOBAL_AUDIT_MANAGER.audit(agent_id, input);
}

/// 查询审计日志（测试兼容 shim）
pub fn query_audit_log(limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
    GLOBAL_AUDIT_MANAGER.query_audit_log(limit, table_filter)
}

/// 审计日志总条数（测试兼容 shim）
pub fn audit_log_count() -> usize {
    GLOBAL_AUDIT_MANAGER.audit_log_count()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(dead_code)]
    fn e(table: &str) -> AuditEntry {
        AuditEntry {
            timestamp: "t".into(),
            agent_id: "a".into(),
            operation: "op".into(),
            table: table.into(),
            filters: Value::Null,
            result: "ok".into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
        }
    }
}
