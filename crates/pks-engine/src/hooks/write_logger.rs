//! 写操作日志插件 + 操作敏感度分级。
//!
//! 旧钩子体系（`HookManager` + `LeaderDmlBeforeHook`/`LeaderDmlAfterHook`/
//! `ApplyBeforeHook`/`ApplyAfterHook` 四 trait + `DmlContext`/`ApplyContext`/
//! `BeforeAction` + 四个内置 impl）已整体删除。横切能力（权限/新鲜度/审计）
//! 现以 `PksHook` 适配器形式直接挂到 `HookRegistry`（见 [`crate::hooks::adapters`]），
//! 不再经旧 trait 委托。
//!
//! 本文件保留下列两类仍被引用的基础设施：
//! - **审计 logger**：`WriteLogger` trait + `LogContext` + `AuditLogManagerLogger`
//!   + `NoopWriteLogger`。被审计适配器（`AuditLeaderHook`/`AuditNodeHook`）持有，
//!   也供用户/插件经 `PluginRegistry` 注入自定义实现（写 Kafka/ES 等）。
//! - **操作敏感度分级**：`map_wal_op_to_sensitivity`（新鲜度门用）。

use crate::storage::wal::WalOpType;

use std::collections::HashMap;
use std::sync::Arc;

use crate::protocol::audit_log::{AuditInput, AuditLogManager};

// ── 日志上下文与插件 trait ─────────────────────────────────────────────

/// 写操作日志上下文（供 `WriteLogger` 插件消费）。
#[derive(Debug, Clone)]
pub struct LogContext {
    pub agent_id: String,
    pub operation: String,
    pub table: String,
    pub filters: HashMap<String, serde_json::Value>,
    pub result: String,
    pub rows_affected: u64,
    pub trace_id: Option<String>,
    pub ip: Option<String>,
    pub extend: Option<serde_json::Value>,
}

/// 写操作日志插件 trait（审计/合规/CDC/第三方日志）。
///
/// 参照权限系统 `Authorizer` 的插件化设计：内置 `AuditLogManagerLogger` 默认注册，
/// 用户/插件可通过 `PluginRegistry` 注入自定义实现（如写入 Kafka、Elasticsearch）。
///
/// 旧钩子体系删除后，本 trait 不再挂在 `HookManager`（已删）；它由新适配器
/// `AuditLeaderHook`/`AuditNodeHook`（`crate::hooks::adapters`）直接持有并调用。
pub trait WriteLogger: Send + Sync {
    fn log_write(&self, ctx: &LogContext);
}

/// 内置审计日志适配器：把 `LogContext` 转成 `AuditLogManager::audit()` 调用。
///
/// 使用 `Arc<AuditLogManager>` 而非 `&AuditLogManager`，满足 `WriteLogger` 的
/// `Send + Sync` 约束，可安全放入审计适配器的插件链。
pub struct AuditLogManagerLogger {
    manager: Arc<AuditLogManager>,
}

impl AuditLogManagerLogger {
    pub fn new(manager: Arc<AuditLogManager>) -> Self {
        Self { manager }
    }
}

impl WriteLogger for AuditLogManagerLogger {
    fn log_write(&self, ctx: &LogContext) {
        // 🟡-1 修复（审计丢失无告警）：审计落盘失败仍不阻塞主路径（合规设计），
        // 但不应静默吞掉——磁盘满/表锁等故障会让审计悄悄丢失而无任何痕迹，
        // 违反合规可观测性。失败时打 error 日志，运维可见。
        if let Err(e) = self.manager.audit(
            &ctx.agent_id,
            AuditInput {
                operation: &ctx.operation,
                table: &ctx.table,
                filters: &ctx.filters,
                result: &ctx.result,
                rows_affected: ctx.rows_affected,
                trace_id: ctx.trace_id.as_deref(),
                ip: ctx.ip.as_deref(),
                extend: ctx.extend.as_ref(),
                old_value: None,
                new_value: None,
            },
        ) {
            tracing::error!(
                error = %e,
                agent = %ctx.agent_id,
                op = %ctx.operation,
                table = %ctx.table,
                trace_id = ?ctx.trace_id,
                "audit log write failed (main path not blocked), compliance evidence lost, check storage/disk"
            );
        }
    }
}

/// 空操作日志插件（测试/降级用）。
#[derive(Default)]
pub struct NoopWriteLogger;

impl WriteLogger for NoopWriteLogger {
    fn log_write(&self, _ctx: &LogContext) {}
}

// ── 操作敏感度分级（FreshnessHook 用）────────────────────────────────

/// `WalOpType` → 操作敏感度（决定需要多近的 SM9 完整验签）。
///
/// 与 [`crate::auth::session::OpSensitivity`] 对齐：
/// - `CreateTable` / `DropTable` → `Schema`（结构性破坏，需很新鲜的验签）
/// - `Insert` / `Update` / `Delete` → `Write`
/// - 其他（Begin/Commit/Checkpoint/...）→ `None`（非用户写，不强制新鲜度）
///
/// 返回 `None` 的操作（如内部 Checkpoint/CLR）跳过新鲜度检查——它们不是
/// 用户发起的破坏性写， freshness 门不约束系统内部操作。
pub fn map_wal_op_to_sensitivity(op: &WalOpType) -> Option<crate::auth::session::OpSensitivity> {
    use crate::auth::session::OpSensitivity;
    match op {
        WalOpType::CreateTable | WalOpType::DropTable => Some(OpSensitivity::Schema),
        WalOpType::Insert | WalOpType::Update | WalOpType::Delete => Some(OpSensitivity::Write),
        // 系统内部操作（事务控制 / 检查点 / 冷淘汰 / ACL / 分片变更）非用户破坏性写
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_log_manager_logger_implements_write_logger() {
        // 编译期断言：WriteLogger 实现存在且可构造（不真正写表）。
        let mgr = Arc::new(AuditLogManager::new());
        let logger = AuditLogManagerLogger::new(mgr);
        // NoopWriteLogger 满足 trait（Default 可构造）
        let _noop: Arc<dyn WriteLogger> = Arc::new(NoopWriteLogger);
        // 不 panic 即通过（log_write fail-open，不关心 storage 是否已 attach）
        logger.log_write(&LogContext {
            agent_id: "system".into(),
            operation: "insert".into(),
            table: "t".into(),
            filters: HashMap::new(),
            result: "success".into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: None,
        });
    }

    #[test]
    fn map_wal_op_to_sensitivity_classifies_user_writes() {
        use crate::auth::session::OpSensitivity;
        assert_eq!(
            map_wal_op_to_sensitivity(&WalOpType::Insert),
            Some(OpSensitivity::Write)
        );
        assert_eq!(
            map_wal_op_to_sensitivity(&WalOpType::DropTable),
            Some(OpSensitivity::Schema)
        );
        assert_eq!(map_wal_op_to_sensitivity(&WalOpType::Checkpoint), None);
    }
}

#[cfg(test)]
mod coverage_deep_tests {
    use super::*;
    use crate::auth::session::OpSensitivity;

    /// 敏感度分级全矩阵：DML→Write / DDL→Schema / 事务控制与系统操作→None
    #[test]
    fn map_wal_op_to_sensitivity_full_matrix() {
        for op in [WalOpType::Insert, WalOpType::Update, WalOpType::Delete] {
            assert_eq!(map_wal_op_to_sensitivity(&op), Some(OpSensitivity::Write));
        }
        for op in [WalOpType::CreateTable, WalOpType::DropTable] {
            assert_eq!(map_wal_op_to_sensitivity(&op), Some(OpSensitivity::Schema));
        }
        // 事务控制 / 检查点 / CLR / Abort：非用户破坏性写，不强制新鲜度
        for op in [
            WalOpType::Begin,
            WalOpType::Commit,
            WalOpType::Checkpoint,
            WalOpType::CLR,
            WalOpType::Abort,
        ] {
            assert_eq!(map_wal_op_to_sensitivity(&op), None, "{op:?} 应为 None");
        }
    }

    /// NoopWriteLogger 消费任意 LogContext 不 panic；LogContext Clone/Debug 派生可用
    #[test]
    fn noop_logger_consumes_log_context() {
        let ctx = LogContext {
            agent_id: "u1".into(),
            operation: "delete".into(),
            table: "orders".into(),
            filters: {
                let mut m = HashMap::new();
                m.insert("id".to_string(), serde_json::json!(7));
                m
            },
            result: "success".into(),
            rows_affected: 1,
            trace_id: Some("tr-1".into()),
            ip: Some("127.0.0.1".into()),
            extend: Some(serde_json::json!({"via": "test"})),
        };
        let cloned = ctx.clone();
        assert!(format!("{cloned:?}").contains("orders"), "Debug 派生应可用");
        NoopWriteLogger.log_write(&ctx);
    }
}
