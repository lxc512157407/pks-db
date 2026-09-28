use crate::auth::ColumnSecurity;
use crate::hooks::PksHook;
use std::collections::HashMap;

// ── plan40 P0 RLS 读侧迁出：列级安全钩子（on_result）──────────────────

/// 列级安全钩子（`on_result`）：按主体角色移除不可见列（等保/GDPR）。
///
/// plan40 迁移项：原 executor 主路径 `column_security.filter_response`
/// 的插件化——**纯搬运**（复用 `ColumnSecurity::filter_row`，语义/顺序
/// 与原调用点完全一致：结果组装完、返回前）。空策略（permissive）=
/// 零移除，与原"零开销 retain"等价（executor 构造时据此跳过注册）。
/// 无状态（策略在 `ColumnSecurity` 内只读），禁持锁约束天然满足。
///
/// 定义在 pks-executor（而非 pks-engine adapters）的原因：消费者是
/// DsqpExecutor 自身（select 四路径的 on_result），且 `build_hook_registry`
/// 在非 distributed 面返回 None——engine 侧注册会漏掉嵌入式/单机 C-S 形态。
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

    fn on_result(&self, ctx: &crate::hooks::QueryCtx, rows: &mut [HashMap<String, serde_json::Value>]) {
        // 未认证路径（嵌入式无 auth）不过滤——与原调用点
        // `if let Some(principal) = current()` 语义一致。
        let Some(principal) = crate::auth::principal_context::current() else {
            return;
        };
        let table = ctx.tables.first().map(String::as_str).unwrap_or("");
        for row in rows.iter_mut() {
            self.security
                .filter_row_resolved(row, table, &principal, ctx.column_source_map.as_ref());
        }
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod column_security_hook_tests {
    use super::*;
    use crate::hooks::QueryCtx;

    /// 未认证路径（无 principal）：on_result 零操作（行原样保留）
    #[test]
    fn unauthenticated_passthrough() {
        let hook = ColumnSecurityHook::new(crate::auth::ColumnSecurity::permissive());
        let ctx = QueryCtx {
            statement: "DSQP op=Query table=t filters=[] fields=[]".into(),
            tables: vec!["t".into()],
            principal_id: None,
            column_source_map: None,
        };
        let mut rows = vec![{
            let mut m = HashMap::new();
            m.insert("secret".to_string(), serde_json::json!("v"));
            m
        }];
        hook.on_result(&ctx, &mut rows);
        assert_eq!(rows[0].get("secret"), Some(&serde_json::json!("v")), "无 principal 不过滤");
    }

    /// 钩子元数据：name 固定
    #[test]
    fn hook_name() {
        let hook = ColumnSecurityHook::new(crate::auth::ColumnSecurity::permissive());
        assert_eq!(hook.name(), "column_security");
    }
}
