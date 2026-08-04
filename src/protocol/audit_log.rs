//! DSQP v1.5 审计日志 (§10.3.6)
//!
//! 所有写操作（insert/update/delete/actuate）必须记录审计 trail，
//! 含操作者、时间、操作类型、表名、过滤条件、结果、影响行数。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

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
/// 🟠-2 修复（07-protocol 审计）：新增可选文件持久化（append-only jsonl + fsync）。
/// 默认纯内存（向后兼容）；启用后审计日志同时写入内存缓冲和磁盘文件。
pub struct AuditLogManager {
    buffer: RwLock<AuditLogBuffer>,
    /// 🟠-2：可选文件持久化器（None = 纯内存，默认）
    persistence: Option<Arc<super::audit_log_persist::AuditPersistence>>,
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

    /// 🟠-2 修复：创建带文件持久化的审计日志管理器
    ///
    /// 审计日志同时写入内存缓冲（供近期查询）和 `{dir}/{date}.jsonl`（持久化）。
    /// fail-closed：持久化失败返回 Err，由调用方决定 propagate vs ignore。
    pub fn with_persistence(
        dir: impl Into<std::path::PathBuf>,
        fsync_interval_secs: u64,
    ) -> crate::error::PksResult<Self> {
        let persistence = Arc::new(super::audit_log_persist::AuditPersistence::new(
            dir,
            fsync_interval_secs,
        )?);
        Ok(Self {
            buffer: RwLock::new(AuditLogBuffer::new()),
            persistence: Some(persistence),
        })
    }

    /// 🟠-2：从 AuditConfig 创建（enabled=false 时返回纯内存实例）
    pub fn from_config(config: &crate::config::AuditConfig) -> crate::error::PksResult<Self> {
        if config.enabled {
            Self::with_persistence(&config.dir, config.fsync_interval_secs)
        } else {
            Ok(Self::new())
        }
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

        // 🟠-2：持久化到磁盘（如果启用）
        // fail-closed：持久化失败返回 Err，与锁中毒策略一致。
        // 异步执行避免阻塞调用线程；但为确保审计不丢失，这里同步等待。
        if let Some(ref persistence) = self.persistence {
            let json_line = serde_json::to_string(&entry).unwrap_or_else(|_| "{}".to_string());
            // 使用 blocking 让异步持久化在同步上下文中执行
            // （调用方多为同步 executor.audit() 路径）
            let persistence_clone = Arc::clone(persistence);
            tokio::task::block_in_place(|| {
                // 直接调用 async append，用 handle_nowait 模式
                // 注：此处假设 runtime 已存在（executor 在 tokio runtime 内运行）
                let rt = tokio::runtime::Handle::current();
                rt.block_on(persistence_clone.append(&json_line))
            })?;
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
