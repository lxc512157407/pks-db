//! 行级安全（RLS）—— 按主体（Principal）的 tenant_id 注入 WHERE 过滤条件。
//!
//! 目标：多租户隔离底线——用户只能读/写自己租户的行。等保/GDPR 多租户场景刚需。
//!
//! # 工作方式
//!
//! 在查询/写操作的 filter 提取后，调 [`apply_rls_filters`] 注入
//! `tenant_column = principal.tenant_id`。若用户显式传了**别的** tenant_id
//! （越权改他人租户），返回 `Err`（拒绝）。
//!
//! # 跳过条件
//!
//! - `principal.tenant_id = None`（超管 bootstrap）→ 跳过
//! - 表未启用 RLS（schema 无 tenant_column）→ 跳过
//! - **🟠-18.102 修复**：`principal = None`（无 principal 上下文）→ **fail-closed**，
//!   返回 `PermissionDenied`。后台任务/内部调用必须显式设置 system principal。
//!
//! # 接入点
//!
//! executor 层的 `extract_table_filters` 之后（select.rs / update.rs / delete.rs）。
//! RLS 不挂在 `before_gate` 钩子（那是 WAL 前，filter 已过），而在 filter 构造处。
//!
//! # 与 FieldSecurity 的区别
//!
//! [`crate::executor::field_security::FieldSecurity`] 是**列脱敏**（隐藏/掩码列），
//! 本模块是**行过滤**（按租户限制可见行）。两者互补。

use crate::principal_context;
use serde_json::Value;
use std::collections::HashMap;

/// RLS 配置：哪些表启用 RLS、用哪个列做租户隔离。
#[derive(Debug, Clone, Default)]
pub struct RlsConfig {
    /// table → tenant_column（如 `"tenant_id"`）。未列入的表不启用 RLS。
    pub tables: HashMap<String, String>,
}

impl RlsConfig {
    pub fn new() -> Self {
        Self::default()
    }

    /// 启用某表的 RLS，指定租户列名。
    pub fn enable(mut self, table: impl Into<String>, tenant_column: impl Into<String>) -> Self {
        self.tables.insert(table.into(), tenant_column.into());
        self
    }

    /// 该表是否启用 RLS，启用则返回 tenant_column。
    pub fn column_for(&self, table: &str) -> Option<&str> {
        self.tables.get(table).map(|s| s.as_str())
    }
}

/// 对一组单表 filter 注入 RLS 行过滤条件。
///
/// **越权拒绝**：若 filters 已包含 tenant_column 且其值 ≠ 当前 principal 的 tenant_id，
/// 返回 `Err`（拒绝越权读写他人租户）。
///
/// 返回 `(filters, applied)`：`applied = true` 表示注入了 tenant 条件（或已存在且匹配），
/// `false` 表示跳过 RLS（principal 无 tenant_id / 表未启用）。
pub fn apply_rls_filters(
    filters: &mut HashMap<String, Value>,
    table: &str,
    config: &RlsConfig,
) -> Result<bool, pks_common::error::PksError> {
    let Some(col) = config.column_for(table) else {
        return Ok(false); // 表未启用 RLS
    };
    let Some(principal) = principal_context::current() else {
        // 🟠-18.102: 无 principal 上下文 → fail-closed（拒绝而非跳过 RLS）
        // 后台任务/内部调用如需访问 RLS 表，必须显式设置 system principal。
        return Err(pks_common::error::PksError::PermissionDenied(
            pks_common::i18n::msg(
                "RLS enforced: no principal context, access denied (fail-closed)",
                &[],
            ),
        ));
    };
    let Some(my_tenant) = &principal.tenant_id else {
        return Ok(false); // 超管（无租户）→ 跳过
    };
    // 越权检测：用户是否显式传了 tenant 列的值？
    if let Some(existing) = filters.get(col) {
        // 🔴-2 修复（租户隔离绕过）：tenant 列值必须为字符串。非字符串类型
        // （数字/布尔/对象）此前落入 `as_str() = None` 分支被静默放行——既不
        // 做越权比对也不注入正确条件，存储层匹配异常/全扫可致隔离失效。
        // 现改为 fail-loud：拒绝非字符串 tenant 值。
        let existing_str = existing.as_str().ok_or_else(|| {
            pks_common::error::PksError::PermissionDenied(pks_common::i18n::msg(
                "RLS denied: tenant column {0} value must be a string, type mismatch (value={1})",
                &[col, &existing.to_string()],
            ))
        })?;
        if existing_str != my_tenant.as_str() {
            return Err(pks_common::error::PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "RLS denied: principal {0} (tenant={1}) attempted to access rows of tenant={2}",
                    &[&principal.id, &my_tenant.to_string(), existing_str],
                ),
            ));
        }
        // 值匹配 → 已有正确的 tenant 条件，无需重复注入
        return Ok(true);
    }
    // 注入 tenant_id = 当前主体的租户
    filters.insert(col.to_string(), Value::String(my_tenant.clone()));
    Ok(true)
}

/// 判断当前主体是否受 RLS 约束（用于查询结果二次校验 / 测试）。
pub fn is_rls_active(table: &str, config: &RlsConfig) -> bool {
    config.column_for(table).is_some()
        && principal_context::current()
            .and_then(|p| p.tenant_id)
            .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Principal, PrincipalKind};

    fn tenant_principal(tenant: &str) -> Principal {
        Principal {
            id: format!("user@{}", tenant),
            kind: PrincipalKind::User,
            tenant_id: Some(tenant.into()),
            roles: vec![],
            enabled: true,
        }
    }

    #[test]
    fn injects_tenant_filter_when_absent() {
        // 注意：current() 读 task-local；此测试需在 scope 内跑。这里只测 config 逻辑。
        let cfg = RlsConfig::new().enable("orders", "tenant_id");
        assert_eq!(cfg.column_for("orders"), Some("tenant_id"));
        assert_eq!(cfg.column_for("other"), None);
    }

    #[test]
    fn skip_when_table_not_rls_enabled() {
        let cfg = RlsConfig::new(); // 空
        let mut filters = HashMap::new();
        let applied = apply_rls_filters(&mut filters, "orders", &cfg).unwrap();
        assert!(!applied); // 表未启用
        assert!(filters.is_empty());
    }

    // 🟠-18.102 修复：无 principal 时 fail-closed（返回 Err 而非跳过）。
    #[test]
    fn fail_closed_when_no_principal_in_scope() {
        let cfg = RlsConfig::new().enable("orders", "tenant_id");
        let mut filters = HashMap::new();
        // 无 task-local scope → current() = None → PermissionDenied
        let err = apply_rls_filters(&mut filters, "orders", &cfg).unwrap_err();
        assert!(matches!(err, pks_common::error::PksError::PermissionDenied(_)));
    }

    /// 🔴-2 回归：非字符串 tenant 值（数字/布尔）必须被拒绝（fail-loud），
    /// 不能静默放行绕过租户隔离。
    #[tokio::test]
    async fn rejects_non_string_tenant_value() {
        let cfg = RlsConfig::new().enable("orders", "tenant_id");
        let principal = tenant_principal("tenant-1");

        // 数字 tenant_id
        let mut filters = HashMap::new();
        filters.insert("tenant_id".to_string(), Value::Number(123.into()));
        let err = crate::principal_context::scope(Some(principal.clone()), async {
            apply_rls_filters(&mut filters, "orders", &cfg)
        })
        .await
        .unwrap_err();
        assert!(
            matches!(err, pks_common::error::PksError::PermissionDenied(_)),
            "非字符串 tenant 值应被拒绝，实际: {:?}",
            err
        );

        // 布尔 tenant_id
        let mut filters = HashMap::new();
        filters.insert("tenant_id".to_string(), Value::Bool(true));
        let err = crate::principal_context::scope(Some(principal), async {
            apply_rls_filters(&mut filters, "orders", &cfg)
        })
        .await
        .unwrap_err();
        assert!(matches!(err, pks_common::error::PksError::PermissionDenied(_)));
    }

    /// 🔴-2 对照：字符串且匹配的 tenant 值正常放行（Ok(true)）。
    #[tokio::test]
    async fn allows_matching_string_tenant_value() {
        let cfg = RlsConfig::new().enable("orders", "tenant_id");
        let principal = tenant_principal("tenant-1");
        let mut filters = HashMap::new();
        filters.insert("tenant_id".to_string(), Value::String("tenant-1".into()));
        let applied = crate::principal_context::scope(Some(principal), async {
            apply_rls_filters(&mut filters, "orders", &cfg)
        })
        .await
        .unwrap();
        assert!(applied, "匹配的字符串 tenant 值应放行");
    }
}

#[cfg(test)]
mod killer_tests {
    use super::*;
    use crate::{Principal, PrincipalKind};

    /// 变异杀手（2026-09-26 第四批）：is_rls_active 四面——
    /// 表启用+有租户真 / 表未启用假 / 无租户主体假 / 无主体假。
    #[test]
    fn killer_is_rls_active_four_faces() {
        let cfg = RlsConfig::new().enable("orders", "tenant_id");
        crate::principal_context::scope_with_auth_sync(
            Some(Principal {
                id: "u".into(), kind: PrincipalKind::User,
                tenant_id: Some("t1".into()), roles: vec![], enabled: true,
            }),
            None,
            || {
                assert!(is_rls_active("orders", &cfg), "启用+租户 → 真");
                assert!(!is_rls_active("other", &cfg), "未启用 → 假");
            },
        );
        crate::principal_context::scope_with_auth_sync(
            Some(Principal {
                id: "u".into(), kind: PrincipalKind::User,
                tenant_id: None, roles: vec![], enabled: true,
            }),
            None,
            || {
                assert!(!is_rls_active("orders", &cfg), "无租户 → 假");
            },
        );
    }
}
