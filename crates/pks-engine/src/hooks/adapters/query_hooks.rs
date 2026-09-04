use crate::auth::ColumnSecurity;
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
/// plan40 P0 迁移项：原 executor 主路径 `column_security.filter_response`
/// 的插件化——**纯搬运**（复用 `ColumnSecurity::filter_row`，语义/顺序
/// 与原调用点完全一致：结果组装完、返回前）。空策略（permissive）=
/// 零移除，与原"零开销 retain"等价。无状态（策略在 `ColumnSecurity`
/// 内只读），禁持锁约束天然满足。
pub struct ColumnSecurityHook {
    security: ColumnSecurity,
}

impl ColumnSecurityHook {
    pub fn new(security: ColumnSecurity) -> Self {
        Self { security }
    }
}

impl PksHook for ColumnSecurityHook {
    fn name(&self) -> &'static str {
        "column_security"
    }

    fn on_result(&self, ctx: &super::QueryCtx, rows: &mut [HashMap<String, serde_json::Value>]) {
        // 未认证路径（嵌入式无 auth）不过滤——与原调用点
        // `if let Some(principal) = current()` 语义一致。
        let Some(principal) = crate::auth::principal_context::current() else {
            return;
        };
        let table = ctx.tables.first().map(String::as_str).unwrap_or("");
        for row in rows.iter_mut() {
            self.security.filter_row(row, table, &principal);
        }
    }
}
