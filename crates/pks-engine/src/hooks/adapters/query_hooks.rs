use crate::hooks::PksHook;
use std::collections::HashMap;

// ── plan40 P0 读路径示例插件 ──────────────────────────────────────────

/// 查询审计钩子（`on_query`）：SELECT 执行前记审计日志（谁/查了哪张表）。
///
/// P0 示例：只记不拦（限流/防火墙短路是后续插件的活）。每查询一次调用
/// （非每 batch）。
pub struct QueryAuditHook;

impl PksHook for QueryAuditHook {
    fn name(&self) -> &'static str {
        "query_audit"
    }

    fn on_query(&self, ctx: &super::QueryCtx) -> super::QueryAction {
        tracing::info!(
            target: "audit",
            principal = ctx.principal_id.as_deref().unwrap_or("<anonymous>"),
            tables = ?ctx.tables,
            "query_audit: SELECT executed"
        );
        super::QueryAction::Allow
    }

    /// 只读观测型：只记日志不改结果集（plan51 P0-b）——显式声明 false，
    /// 不拖垮 Arrow 列式直通（默认 true 是 fail-closed，见 PksHook 文档）。
    fn mutates_result(&self) -> bool {
        false
    }
}

/// 出口脱敏钩子（`on_result`）：结果返回前对配置列做掩码替换。
///
/// P0 示例：`masked_columns` 指定的列值替换为 `"***"`。同步阻塞语义——
/// 每次结果集过一次（O(行×配置列)）；本插件无状态、不持锁，天然满足
/// batch 粒度局部状态约束。
pub struct MaskingHook {
    /// 需要脱敏的列名集合（表无关——命中列名即脱敏）。
    pub masked_columns: std::collections::HashSet<String>,
}

impl PksHook for MaskingHook {
    fn name(&self) -> &'static str {
        "masking"
    }

    fn on_result(&self, ctx: &super::QueryCtx, rows: &mut [HashMap<String, serde_json::Value>]) {
        if self.masked_columns.is_empty() || rows.is_empty() {
            return;
        }
        for row in rows.iter_mut() {
            for col in &self.masked_columns {
                if let Some(v) = row.get_mut(col) {
                    *v = serde_json::Value::String("***".into());
                }
            }
        }
        tracing::debug!(
            target: "security",
            rows = rows.len(),
            tables = ?ctx.tables,
            "masking: result rewritten"
        );
    }
}

/// 列级安全钩子（`on_result`）：按主体角色移除不可见列（等保/GDPR）。
///
/// plan40 RLS 读侧迁出（2026-09-06）：**真身已迁 pks-executor**
/// （`pks_executor::column_security_hook`）——消费者是 DsqpExecutor 的
/// select 路径，且 `build_hook_registry` 在非 distributed 面返回 None，
/// engine 侧注册会漏嵌入式/单机 C-S 形态。executor 在
/// `with_column_security`/`with_hook_registry` 两装配点自注册；
/// 本处仅转发类型（保 `pks_db::engine::hooks::adapters::ColumnSecurityHook`
/// 路径不断链），不再持有第二份定义。
pub use pks_executor::column_security_hook::ColumnSecurityHook;

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::hooks::{QueryAction, QueryCtx};

    fn ctx(tables: &[&str]) -> QueryCtx {
        QueryCtx {
            statement: "DSQP op=Query table=t filters=[] fields=[]".into(),
            tables: tables.iter().map(|s| s.to_string()).collect(),
            principal_id: Some("alice".into()),
            column_source_map: None,
        }
    }

    /// on_query 只记不拦：恒 Allow（P0 示例语义钉死）
    #[test]
    fn query_audit_hook_allows_and_names() {
        let h = QueryAuditHook;
        assert_eq!(h.name(), "query_audit");
        assert!(matches!(h.on_query(&ctx(&["t"])), QueryAction::Allow));
    }

    /// on_result 掩码：命中列替换 "***"，未配置列原值保留
    #[test]
    fn masking_hook_masks_configured_columns_only() {
        let h = MaskingHook {
            masked_columns: ["phone".to_string()].into(),
        };
        assert_eq!(h.name(), "masking");
        let mut row: HashMap<String, serde_json::Value> = HashMap::new();
        row.insert("id".into(), serde_json::json!(1));
        row.insert("phone".into(), serde_json::json!("13800000000"));
        let mut rows = vec![row];
        h.on_result(&ctx(&["t"]), &mut rows);
        assert_eq!(rows[0]["phone"], serde_json::json!("***"), "命中列应掩码");
        assert_eq!(rows[0]["id"], serde_json::json!(1), "未配置列不应被改写");
    }

    /// 早退臂：空配置 / 空行集（O(1) 零成本契约）
    #[test]
    fn masking_hook_early_returns() {
        let h = MaskingHook {
            masked_columns: Default::default(),
        };
        let mut rows = vec![HashMap::new()];
        h.on_result(&ctx(&["t"]), &mut rows);
        assert!(rows[0].is_empty(), "空配置不应改写任何行");
        let h2 = MaskingHook {
            masked_columns: ["v".to_string()].into(),
        };
        let mut empty: Vec<HashMap<String, serde_json::Value>> = vec![];
        h2.on_result(&ctx(&["t"]), &mut empty);
        assert!(empty.is_empty());
    }
}
