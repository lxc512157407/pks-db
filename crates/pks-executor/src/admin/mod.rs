//! DSQP 管理操作入口 — metrics 查询 / admin 动作分发。
//!
//! 职责：将 DsqpExecutor 实例级的 MonitoringSystem 快照序列化为 DsqpResponse；
//! 以及 Admin 动作的共享分发层（DSQP Admin + MCP admin 共用）。
//!
//! 设计说明：
//! - 仅读不写：metrics 由 execute() 埋点自动累积，此操作只导出快照
//! - 无副作用：可安全高频调用，不影响计数器
//! - Tier 2 范围：包含百分位延迟（P50/P95/P99）和缓存命中率
//!
//! 第十四拆（admin.rs 814 行 → admin/ 目录）：
//! - `ddl`：create_table / list_tables / get_stats
//! - `intent_policy`：get/set_intent_policy + add/revoke_intent_label

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use serde_json::{Value, json};
use std::collections::HashMap;

use ddl::{execute_create_table, execute_get_stats, execute_list_tables};
use intent_policy::{
    execute_add_intent_label, execute_get_intent_policy, execute_revoke_intent_label,
    execute_set_intent_policy,
};

use alter::{
    execute_alter_add_column, execute_alter_rename_column, execute_alter_rename_table,
};

mod alter;
mod ddl;
mod intent_policy;

// plan41.1 P0 批次H：metrics + 工单管理 + 共享动作层分发矩阵
#[cfg(test)]
#[path = "admin_cov_tests.rs"]
mod admin_cov_tests;
impl DsqpExecutor {
    /// 执行 metrics 查询，返回实例级监控快照
    pub fn execute_metrics(&self, _req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let perf = self.metrics.performance_snapshot();
        let cache = self.cache_manager.result_stats();
        let total_cache = cache.total_hits + cache.entries as u64;
        let cache_hit_rate = if total_cache > 0 {
            cache.total_hits as f64 / total_cache as f64
        } else {
            0.0
        };

        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert("query_count".into(), Value::from(perf.total_queries));
        row.insert("error_count".into(), Value::from(perf.total_errors));
        row.insert(
            "total_latency_us".into(),
            Value::from(perf.total_latency_us),
        );
        row.insert(
            "avg_latency_us".into(),
            Value::from(
                perf.total_latency_us
                    .checked_div(perf.total_queries)
                    .unwrap_or(0),
            ),
        );
        if let Some((_, p50)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.5) {
            row.insert("p50_latency_us".into(), Value::from(*p50));
        }
        if let Some((_, p95)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.95) {
            row.insert("p95_latency_us".into(), Value::from(*p95));
        }
        if let Some((_, p99)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.99) {
            row.insert("p99_latency_us".into(), Value::from(*p99));
        }
        row.insert("cache_entries".into(), Value::from(cache.entries));
        row.insert("cache_total_hits".into(), Value::from(cache.total_hits));
        row.insert("cache_hit_rate".into(), Value::from(cache_hit_rate));
        Ok(DsqpResponse {
            status: "ok".into(),
            data: vec![row],
            total: Some(1),
            operation: "metrics".into(),
            table: String::new(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

// ── S3 admin 双通道共享动作实现层 ───────────────────────────────────

// v1.6 S3：admin 双通道共享动作实现层（两入口一实现，D5）。
//
// 提供 MCP `tools_admin` 与 DSQP `DsqpOperation::Admin` 共用的动作校验 /
// 超管校验 / 审计收口一层。动作清单：
// - create_table（可选 `security_policy` 写入意图策略表）
// - list_tables / get_stats
// - get_intent_policy / set_intent_policy
// - add_intent_label / revoke_intent_label
// - backup / restore

/// Admin 动作名（DSQP `request.action` / MCP `args.action` 双入口统一）。
pub mod actions {
    pub const CREATE_TABLE: &str = "create_table";
    pub const LIST_TABLES: &str = "list_tables";
    pub const GET_STATS: &str = "get_stats";
    // ALTER 三动作（2026-09-29）：DSQP Admin 面补齐 schema 演进能力——与引擎
    // Plan52（pks-engine/src/alter.rs）同语义。此前内核已有此能力但仅 SQL
    // router 路径可达，DSQP（面向 AI Agent 的一等协议面）反而缺失。
    pub const ALTER_ADD_COLUMN: &str = "alter_add_column";
    pub const ALTER_RENAME_COLUMN: &str = "alter_rename_column";
    pub const ALTER_RENAME_TABLE: &str = "alter_rename_table";
    pub const GET_INTENT_POLICY: &str = "get_intent_policy";
    pub const SET_INTENT_POLICY: &str = "set_intent_policy";
    pub const ADD_INTENT_LABEL: &str = "add_intent_label";
    pub const REVOKE_INTENT_LABEL: &str = "revoke_intent_label";
    pub const BACKUP: &str = "backup";
    pub const RESTORE: &str = "restore";
    // v1.6 收尾：verify 档审批工单管理（StaticTicketVerifier 仓）
    pub const SET_APPROVAL_TICKET: &str = "set_approval_ticket";
    pub const REVOKE_APPROVAL_TICKET: &str = "revoke_approval_ticket";
    pub const LIST_APPROVAL_TICKETS: &str = "list_approval_tickets";

    pub const ALL: &[&str] = &[
        CREATE_TABLE,
        LIST_TABLES,
        GET_STATS,
        ALTER_ADD_COLUMN,
        ALTER_RENAME_COLUMN,
        ALTER_RENAME_TABLE,
        GET_INTENT_POLICY,
        SET_INTENT_POLICY,
        ADD_INTENT_LABEL,
        REVOKE_INTENT_LABEL,
        BACKUP,
        RESTORE,
        SET_APPROVAL_TICKET,
        REVOKE_APPROVAL_TICKET,
        LIST_APPROVAL_TICKETS,
    ];
}

/// Admin 动作分发入口（DSQP Admin + MCP admin 共用）。
///
/// 前置条件（调用方保证）：
/// - `admin_enabled == true`（DSQP 路由 / MCP call_dsqp 已闸门）
/// - `principal.is_super_admin()`（动作层超管校验）
///
/// 返回 `DsqpResponse`（DSQP 协议面）或 MCP 工具可自行包装为 JSON 字符串。
pub fn dispatch_admin_action(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    action: &str,
    args: &Value,
    entity_registrar: Option<&dyn Fn(&crate::entity::EntityDef)>,
) -> PksResult<DsqpResponse> {
    match action {
        actions::CREATE_TABLE => execute_create_table(storage, args, entity_registrar),
        actions::LIST_TABLES => execute_list_tables(storage),
        // ALTER 三动作需 executor 全句柄（entity_graph/cache/persist/audit），
        // 共享层（仅 storage）不可达——与 backup/restore 同款 executor-bound 拒绝。
        actions::ALTER_ADD_COLUMN | actions::ALTER_RENAME_COLUMN | actions::ALTER_RENAME_TABLE => {
            Err(crate::error::PksError::ValidationError(
                "alter actions require the executor-bound dispatch path; use DsqpExecutor::execute_admin"
                    .into(),
            ))
        }
        // "stats" 是 spec §2.10 的 action 名；get_stats 为历史名，双形态兼容
        "stats" | actions::GET_STATS => execute_get_stats(storage),
        actions::GET_INTENT_POLICY => execute_get_intent_policy(storage, args),
        actions::SET_INTENT_POLICY => execute_set_intent_policy(storage, args),
        actions::ADD_INTENT_LABEL => execute_add_intent_label(storage, args),
        actions::REVOKE_INTENT_LABEL => execute_revoke_intent_label(storage, args),
        // F46 已接线：execute_admin 无条件拦截 BACKUP/RESTORE，委托
        // DsqpExecutor::execute_backup/execute_restore（backup_ops 完整实现，
        // 含意图闸门前置拦截）。本共享分发层不应再收到这两个动作；
        // 显式报错而非吞进 unknown 分支（ALL 提示里含 backup/restore，
        // 掉进 "unknown admin action: 'backup'" 会自相矛盾）。
        actions::BACKUP | actions::RESTORE => Err(crate::error::PksError::ValidationError(
            "admin backup/restore requires the executor-bound dispatch path; \
             use DsqpExecutor::execute_admin"
                .into(),
        )),
        actions::SET_APPROVAL_TICKET => Err(crate::error::PksError::ValidationError(
            "set_approval_ticket requires the intent_gate ticket verifier; \
             use the executor-bound dispatch path"
                .into(),
        )),
        actions::REVOKE_APPROVAL_TICKET => Err(crate::error::PksError::ValidationError(
            "revoke_approval_ticket requires the intent_gate ticket verifier; \
             use the executor-bound dispatch path"
                .into(),
        )),
        actions::LIST_APPROVAL_TICKETS => Err(crate::error::PksError::ValidationError(
            "list_approval_tickets requires the intent_gate ticket verifier; \
             use the executor-bound dispatch path"
                .into(),
        )),
        _ => Err(crate::error::PksError::ValidationError(format!(
            "unknown admin action: '{}' (expected: {})",
            action,
            actions::ALL.join("|")
        ))),
    }
}

// ── create_table ─────────────────────────────────────────────────────

impl DsqpExecutor {
    /// v1.6 S3：DSQP Admin 协议通道入口。
    ///
    /// 1. `admin_enabled` 闸门（false → `OPERATION_NOT_SUPPORTED`）
    /// 2. `action` 非空校验
    /// 3. 超管校验（`principal.is_super_admin()`）
    /// 4. 分派共享动作层 `dispatch_admin_action`
    pub fn execute_admin(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if !self.admin_enabled {
            return Ok(DsqpResponse {
                status: "error".into(),
                error_code: Some(crate::protocol::DsqpErrorCode::OperationNotSupported),
                error: Some(
                    "admin operations are disabled (set admin_enabled=true in config)".into(),
                ),
                operation: "admin".into(),
                ..Default::default()
            });
        }

        let action = req.action.as_deref().ok_or_else(|| {
            crate::error::PksError::ValidationError("admin action is required".into())
        })?;

        let principal = crate::auth::principal_context::current()
            .unwrap_or_else(crate::auth::Principal::anonymous);
        if !principal.is_super_admin() {
            return Ok(DsqpResponse {
                status: "error".into(),
                error_code: Some(crate::protocol::DsqpErrorCode::ActionNotAllowed),
                error: Some("admin actions require super_admin".into()),
                operation: "admin".into(),
                ..Default::default()
            });
        }

        // v1.6 收尾：工单管理动作在 executor 侧处理（需要 intent_gate 的
        // 工单仓——静态分发层无 executor 引用）。与其余动作共享超管闸门。
        // create_table 传 registrar：DSQP 面建表同步注册 entity_graph +
        // relation_graph（含 spec §3.3 反向边）+ schema 持久化，与
        // PksDb::create_table 直调路径同语义；缺这步 admin 建的表对
        // verify_entity_table / 点号跨表推断不可见。
        let entity_graph = &self.entity_graph;
        let relation_graph = &self.relation_graph;
        // D29 修复：持久实例上 admin 建表必须落盘 entity graph——此前恒传
        // None（executor 拿不到持久目录），重开后 verify_entity_table 报
        // TableNotFound（storage catalog 在、schema 图丢失）。auto_id 同步
        // 持久化，防重开后自增键漂移撞 PK。内存实例 None = 跳过落盘。
        let persist_dir_opt = self.persist_dir.clone();
        let registrar = move |entity: &crate::entity::EntityDef| {
            crate::entity::register_entity(entity_graph, relation_graph, entity.clone());
            if let Some(ref dir) = persist_dir_opt {
                if let Err(e) = crate::executor::entity_persist::save_entity_graph(
                    &persist_dir_opt,
                    entity_graph,
                ) {
                    tracing::error!(error = %e, table = %entity.table_name,
                        "admin create_table: entity graph persist failed");
                }
                if let Err(e) = crate::executor::save_auto_id_to_file(self, dir) {
                    tracing::warn!(error = %e, "admin create_table: auto_id persist failed");
                }
            }
        };
        let resp = match action {
            actions::SET_APPROVAL_TICKET => self.admin_set_approval_ticket(&req.data),
            actions::REVOKE_APPROVAL_TICKET => self.admin_revoke_approval_ticket(&req.data),
            actions::LIST_APPROVAL_TICKETS => self.admin_list_approval_tickets(),
            // ALTER 三动作（2026-09-29）：与引擎 Plan52 同语义的 schema 演进。
            // 非毁灭性（元数据级，零块重写/零数据迁移），不入意图闸门危险集，
            // 与 create_table 同档：超管闸门（上方 is_super_admin）+ 审计留痕。
            actions::ALTER_ADD_COLUMN => execute_alter_add_column(self, &req.data),
            actions::ALTER_RENAME_COLUMN => execute_alter_rename_column(self, &req.data),
            actions::ALTER_RENAME_TABLE => execute_alter_rename_table(self, &req.data),
            // F46 接线（spec §2.10）：admin backup/restore 委托独立
            // Backup/Restore 操作的完整实现（向量快照 + KV 刷盘 + 原子写）。
            // 此前为 TODO stub（"待 dispatch 接线"），spec 明文功能不可用。
            // 意图闸门已在 execute_admin 之前作为无条件危险集拦截（L2/L3），
            // 走到这里即已通过挑战-响应或放行判定。
            actions::BACKUP | actions::RESTORE => {
                let path = req
                    .data
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        crate::error::PksError::ValidationError(pks_common::i18n::msg(
                            "{0} missing path",
                            &[action],
                        ))
                    })?;
                crate::protocol::validate::validate_backup_path(path)?;
                let inner = DsqpRequest {
                    operation: if action == actions::BACKUP {
                        DsqpOperation::Backup
                    } else {
                        DsqpOperation::Restore
                    },
                    backup_path: Some(path.to_string()),
                    ..Default::default()
                };
                if action == actions::BACKUP {
                    self.execute_backup(&inner)
                } else {
                    self.execute_restore(&inner)
                }
            }
            _ => dispatch_admin_action(&self.storage, action, &req.data, Some(&registrar)),
        };
        // 策略写动作后失效 executor 侧缓存：IntentPolicyStore 按实例独立缓存，
        // admin 分发的临时 store 实例写的缓存对 self.intent_policy_store 不可见，
        // 其 miss 期缓存的 None 会压制新策略最多 5 秒 TTL（observe/enforce 判定
        // 在 set 后紧随的写操作上全走默认档）。
        if matches!(
            action,
            "set_intent_policy" | "add_intent_label" | "revoke_intent_label"
        ) && resp.is_ok()
            && let Some(t) = req.data.get("table").and_then(|v| v.as_str())
        {
            self.intent_policy_store.invalidate_cache(t);
        }
        resp
    }

    /// admin `set_approval_ticket`：写 verify 档工单（upsert 语义）。
    fn admin_set_approval_ticket(&self, args: &Value) -> PksResult<DsqpResponse> {
        let t: crate::intent_gate::approval::ApprovalTicket = serde_json::from_value(args.clone())
            .map_err(|e| {
                crate::error::PksError::ValidationError(pks_common::i18n::msg(
                    "approval ticket deserialization failed (requires ticket_id/token/allowed_why/max_rows/subject): {0}",
                    &[&e.to_string()],
                ))
            })?;
        if t.ticket_id.is_empty() || t.token.is_empty() {
            return Err(crate::error::PksError::ValidationError(
                "ticket_id/token must not be empty".into(),
            ));
        }
        self.intent_gate.ticket_verifier().upsert(t.clone());
        Ok(DsqpResponse {
            status: "success".into(),
            operation: actions::SET_APPROVAL_TICKET.into(),
            data: vec![
                serde_json::from_value(json!({
                    "ticket_id": t.ticket_id,
                    "subject": t.subject,
                    "allowed_why": t.allowed_why,
                    "max_rows": t.max_rows,
                }))
                .map_err(crate::error::PksError::from)?,
            ],
            ..Default::default()
        })
    }

    /// admin `revoke_approval_ticket`：撤销工单（幂等；不存在返回 found=false）。
    fn admin_revoke_approval_ticket(&self, args: &Value) -> PksResult<DsqpResponse> {
        let ticket_id = args
            .get("ticket_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| crate::error::PksError::ValidationError("missing ticket_id".into()))?;
        let found = self.intent_gate.ticket_verifier().revoke(ticket_id);
        Ok(DsqpResponse {
            status: "success".into(),
            operation: actions::REVOKE_APPROVAL_TICKET.into(),
            data: vec![
                serde_json::from_value(json!({
                    "ticket_id": ticket_id,
                    "found": found,
                }))
                .map_err(crate::error::PksError::from)?,
            ],
            ..Default::default()
        })
    }

    /// admin `list_approval_tickets`：枚举在册工单（不回显 token——持有证明
    /// 不暴露管理面）。
    fn admin_list_approval_tickets(&self) -> PksResult<DsqpResponse> {
        let ids: Vec<Value> = self
            .intent_gate
            .ticket_verifier()
            .ticket_ids()
            .into_iter()
            .map(Value::String)
            .collect();
        Ok(DsqpResponse {
            status: "success".into(),
            operation: actions::LIST_APPROVAL_TICKETS.into(),
            data: vec![
                serde_json::from_value(json!({
                    "ticket_ids": ids,
                    "count": ids.len(),
                }))
                .map_err(crate::error::PksError::from)?,
            ],
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod admin_route_tests {
    use super::*;
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn admin_executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage).with_admin_enabled(true)
    }

    fn admin_req(action: &str) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Admin,
            table: String::new(),
            via: HashMap::new(),
            data: json!({}),
            action: Some(action.into()),
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    #[test]
    fn admin_disabled_returns_operation_not_supported() {
        let e = {
            let storage = Arc::new(
                pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
            );
            DsqpExecutor::new(storage) // 默认 admin_enabled=false
        };
        as_admin(&e, |e| {
            let resp = e.execute_admin(&admin_req("list_tables")).unwrap();
            assert_eq!(resp.status, "error");
            assert!(resp.error.unwrap().contains("disabled"), "未启用 admin");
        })
    }

    #[test]
    fn admin_missing_action_rejected() {
        let e = admin_executor();
        as_admin(&e, |e| {
            let mut r = admin_req("list_tables");
            r.action = None;
            let err = e.execute_admin(&r).unwrap_err();
            assert!(err.to_string().contains("action"), "{err}");
        })
    }

    #[test]
    fn admin_non_super_user_denied() {
        let e = admin_executor();
        // anonymous 非 super_admin → ActionNotAllowed
        let resp = e.execute_admin(&admin_req("list_tables")).unwrap();
        assert_eq!(resp.status, "error");
        assert_eq!(
            resp.error_code,
            Some(crate::protocol::DsqpErrorCode::ActionNotAllowed)
        );
    }

    #[test]
    fn admin_list_tables_roundtrip() {
        let e = admin_executor();
        as_admin(&e, |e| {
            let resp = e.execute_admin(&admin_req("list_tables")).unwrap();
            assert_eq!(resp.status, "success", "{:?}", resp.error);
        })
    }

    #[test]
    fn admin_stats_action_alias() {
        let e = admin_executor();
        as_admin(&e, |e| {
            // "stats" spec 名与 "get_stats" 历史名双形态
            let r1 = e.execute_admin(&admin_req("stats"));
            let r2 = e.execute_admin(&admin_req("get_stats"));
            assert!(r1.is_ok() && r2.is_ok(), "双名同路由");
        })
    }

    #[test]
    fn admin_unknown_action_rejected() {
        let e = admin_executor();
        as_admin(&e, |e| {
            // unknown action → ValidationError（含全部合法 action 清单供自愈）
            let err = e.execute_admin(&admin_req("no_such_action")).unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("unknown admin action"), "{msg}");
            assert!(msg.contains("create_table"), "提示合法集: {msg}");
        })
    }

    #[test]
    fn admin_backup_via_shared_dispatch_rejected() {
        // F46：共享分发层收到 backup → 显式报错指回 executor 绑定路径
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        ) as Arc<dyn crate::storage::pks_backend::StorageBackend>;
        let err = dispatch_admin_action(&storage, "backup", &json!({}), None);
        assert!(err.is_err(), "backup 必须走 executor 绑定路径");
        let err = dispatch_admin_action(&storage, "restore", &json!({}), None);
        assert!(err.is_err(), "restore 同上");
    }
}
