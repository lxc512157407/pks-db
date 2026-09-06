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
