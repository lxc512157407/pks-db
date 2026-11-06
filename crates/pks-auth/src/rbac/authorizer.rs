//! RBAC 决策与授权器——AuthzDecision/AuthorizationContext/Authorizer trait 及实现。

use std::sync::Arc;

use pks_common::error::{PksError, PksResult};

use super::model::{Privilege, Resource};
use crate::Principal;
use pks_common::protocol_types::DsqpOperation;

use super::registry::RoleRegistry;

// ── 授权决策 ─────────────────────────────────────────────────────────

/// 授权决策结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthzDecision {
    Allow,
    Deny,
    /// 未决（内置层未命中）→ 交 L3 策略插件链（P4）
    Abstain,
}

impl AuthzDecision {
    pub fn is_allow(self) -> bool {
        matches!(self, AuthzDecision::Allow)
    }
}

/// 授权上下文：一次 DSQP 请求解析出的 (操作, 目标资源)
///
/// # 行级扩展（P1 · 零成本回退）
///
/// - `row_keys` / `row_owner_values`：批量场景传入本批涉及的所有行主键 + (可选) 业务 owner 列值。
/// - 未启用 RLS 的实现可忽略这两个字段；启用 RLS 的实现按行做 ABAC 求值。
/// - 单条 DML 入口填一个元素的切片，与原表级语义 100% 兼容。
#[derive(Debug, Clone)]
pub struct AuthorizationContext {
    /// 请求 DSQP 操作
    pub operation: DsqpOperation,
    /// 目标表（namespace 级授权待 P1 扩展）
    pub table: String,
    /// 本批涉及的行主键（单条 = 1 元素；批量 = N 元素；不查 = 空）
    pub row_keys: Vec<i64>,
    /// 行 owner 列的值（与 row_keys 一一对应；表无 owner 列 = 空 Vec）
    /// 典型用法：tenant_id / user_id 列；RLS 策略 `principal.id == row_owner`。
    pub row_owner_values: Vec<serde_json::Value>,
    /// P1-F 列级授权：SELECT 请求的投影列（空 = 未指定/表级语义）。
    /// 非空且主体只持 Column(t,c) 授权时，投影列 ⊆ 授权列才 Allow；
    /// 空 Vec 走既有表级判定（`covers_table`），Column 资源不覆盖表 ⇒ 照旧拒绝。
    pub requested_columns: Vec<String>,
}

impl Default for AuthorizationContext {
    fn default() -> Self {
        // Default operation 选 `Insert`（最常见写操作）；调用方必须显式覆盖 `operation`。
        // 不可用 `DsqpOperation::default()` —— 该 enum 未 derive Default（避免无意义默认值污染）。
        Self {
            operation: DsqpOperation::Insert,
            table: String::new(),
            row_keys: Vec::new(),
            row_owner_values: Vec::new(),
            requested_columns: Vec::new(),
        }
    }
}

/// 授权器 trait —— L1 RBAC 求值入口
///
/// 实现者：
/// - `DenyAllAuthorizer`（本文件）：fail-closed 占位，P1 前的默认
/// - `RbacAuthorizer`（P1）：真正的角色权限矩阵求值
/// - 插件链（P4）：聚合多 `Authorizer` 决策
pub trait Authorizer: Send + Sync {
    /// 检查 principal 是否可对 ctx 执行操作
    fn authorize(
        &self,
        principal: &Principal,
        ctx: &AuthorizationContext,
    ) -> PksResult<AuthzDecision>;
}

/// fail-closed 占位授权器
///
/// **非超管一律拒绝**。在 P1 真正的 `RbacAuthorizer` 接入前作为安全默认，
/// 确保任何接入授权器的路径不会因"未实现"而放行。
pub struct DenyAllAuthorizer;

impl Authorizer for DenyAllAuthorizer {
    fn authorize(
        &self,
        principal: &Principal,
        _ctx: &AuthorizationContext,
    ) -> PksResult<AuthzDecision> {
        // 🟠-auth-3: 禁用主体即时拒绝
        if !principal.enabled {
            return Ok(AuthzDecision::Deny);
        }
        if principal.is_super_admin() {
            return Ok(AuthzDecision::Allow);
        }
        Err(PksError::PermissionDenied(
            pks_common::i18n::msg("RBAC not enabled: only super-admin is allowed through (fail-closed placeholder)", &[]),
        ))
    }
}

/// RBAC 授权器（P1）：基于角色/权限矩阵的求值器。
///
/// 决策顺序：
/// 1. deny_ops 显式拒绝（优先级最高）
/// 2. allow_ops 显式允许
/// 3. 命中 resource_patterns 允许
/// 4. 否则 Abstain（交 L3 插件链，P4）
///
/// 注：P1 暂不实现 namespace/行级过滤，那属于 P2。
pub struct RbacAuthorizer {
    registry: Arc<RoleRegistry>,
}

impl RbacAuthorizer {
    pub fn new(registry: Arc<RoleRegistry>) -> Self {
        Self { registry }
    }

    /// 逐角色逐权限检查权限矩阵，返回授权决策（deny 优先于 allow）。
    /// 未命中任何规则返回 None，由调用方执行 fail-closed Deny。
    fn evaluate_permissions(
        &self,
        principal: &Principal,
        ctx: &AuthorizationContext,
        needed: Privilege,
    ) -> Option<AuthzDecision> {
        // 1. deny 优先（显式拒绝最高优先级）——检查所有角色的所有权限，
        //    命中 (privilege匹配 + resource覆盖目标表 + 非 grantable) 即 Deny
        for role_name in &principal.roles {
            if let Some(role) = self.registry.get(role_name) {
                for p in &role.permissions {
                    if p.privilege == needed && p.resource.covers_table(&ctx.table) && !p.grantable
                    {
                        // deny: grantable=false 的权限表示"被拒绝此操作"
                        // （约定：permission.grantable=false = deny 规则；true = allow 且可转授）
                        tracing::warn!(
                            principal_id = %principal.id,
                            op = %ctx.operation,
                            table = %ctx.table,
                            role = %role.name,
                            "S23.1: RBAC explicit deny (deny_ops)"
                        );
                        return Some(AuthzDecision::Deny);
                    }
                }
            }
        }

        // 2. allow ——命中 (privilege匹配 + resource覆盖目标表 + grantable) 即 Allow
        for role_name in &principal.roles {
            if let Some(role) = self.registry.get(role_name) {
                for p in &role.permissions {
                    if p.privilege == needed && p.resource.covers_table(&ctx.table) && p.grantable {
                        return Some(AuthzDecision::Allow);
                    }
                }
            }
        }

        // 3. P1-F 列级授权：表级未命中 + SELECT 且 ctx 声明了投影列 ⇒
        //    Column(t,c) 授权的列并集必须覆盖全部投影列（空投影视为不可证明 ⇒ None）。
        //    deny 优先已在上方第 1 步执行（表级 deny 先于列级 allow——保守正确）。
        if !ctx.requested_columns.is_empty() {
            let mut granted_columns: std::collections::HashSet<String> = Default::default();
            for role_name in &principal.roles {
                if let Some(role) = self.registry.get(role_name) {
                    for p in &role.permissions {
                        if p.privilege == needed
                            && p.grantable
                            && let Resource::Column(t, c) = &p.resource
                            && t == &ctx.table
                        {
                            granted_columns.insert(c.clone());
                        }
                    }
                }
            }
            if !granted_columns.is_empty()
                && ctx
                    .requested_columns
                    .iter()
                    .all(|c| granted_columns.contains(&c.to_ascii_lowercase()))
            {
                return Some(AuthzDecision::Allow);
            }
        }

        None
    }
}

impl Authorizer for RbacAuthorizer {
    fn authorize(
        &self,
        principal: &Principal,
        ctx: &AuthorizationContext,
    ) -> PksResult<AuthzDecision> {
        // 🟠-auth-3: 禁用主体即时拒绝（不论角色权限，enabled=false 一律 Deny）
        if !principal.enabled {
            return Ok(AuthzDecision::Deny);
        }

        // Super admin 直接放行
        if principal.is_super_admin() {
            return Ok(AuthzDecision::Allow);
        }

        let needed = match Privilege::from_operation(&ctx.operation) {
            Some(p) => p,
            None => {
                // 操作不在 RBAC 映射内（如事务控制/监控），默认拒绝（fail-closed）
                tracing::warn!(
                    principal_id = %principal.id,
                    op = %ctx.operation,
                    table = %ctx.table,
                    "S23.1: RBAC cannot map operation, denying"
                );
                return Ok(AuthzDecision::Deny);
            }
        };

        // 🔴-auth-1 修复：逐角色逐权限检查，带 resource table 过滤。
        // 1. deny 优先（显式拒绝最高优先级）——命中 (privilege匹配 + 覆盖表 + 非 grantable) 即 Deny
        // 2. allow ——命中 (privilege匹配 + 覆盖表 + grantable) 即 Allow
        // 3. 未命中 → Deny（fail-closed）
        if let Some(decision) = self.evaluate_permissions(principal, ctx, needed) {
            return Ok(decision);
        }

        // 3. 未命中任何允许 → Deny
        tracing::warn!(
            principal_id = %principal.id,
            op = %ctx.operation,
            table = %ctx.table,
            "S23.1: RBAC authorization denied (insufficient privilege or table mismatch)"
        );
        Ok(AuthzDecision::Deny)
    }
}

#[cfg(test)]
mod authorizer_tests {
    use super::*;
    use crate::rbac::model::{Permission, Resource, Role};
    use std::collections::HashMap;

    fn principal(roles: Vec<&str>, enabled: bool) -> Principal {
        let mut p = Principal::anonymous();
        p.id = "u1".into();
        p.roles = roles.iter().map(|s| s.to_string()).collect();
        p.enabled = enabled;
        p
    }

    fn ctx(op: DsqpOperation, table: &str) -> AuthorizationContext {
        AuthorizationContext {
            operation: op,
            table: table.into(),
            row_keys: vec![],
            row_owner_values: vec![],
            requested_columns: vec![],
        }
    }

    fn perm(privilege: Privilege, resource: Resource, grantable: bool) -> Permission {
        Permission { privilege, resource, grantable }
    }

    // === DenyAllAuthorizer（fail-closed 占位）===

    #[test]
    fn deny_all_super_admin_allow_others_err() {
        let a = DenyAllAuthorizer;
        let c = ctx(DsqpOperation::Select, "t");
        assert!(a.authorize(&Principal::super_admin("root"), &c).unwrap().is_allow());
        // 禁用超管也拒（enabled 检查在最前）
        let mut off = Principal::super_admin("root-off");
        off.enabled = false;
        assert!(matches!(a.authorize(&off, &c), Ok(AuthzDecision::Deny)));
        // 普通主体 → Err（fail-closed 占位语义：未启用 RBAC）
        assert!(a.authorize(&Principal::anonymous(), &c).is_err());
    }

    // === RbacAuthorizer 决策矩阵 ===

    fn authz_with(roles: Vec<Role>) -> RbacAuthorizer {
        let reg = Arc::new(RoleRegistry::default());
        for r in roles {
            reg.register(r);
        }
        RbacAuthorizer::new(reg)
    }

    #[test]
    fn disabled_principal_denied_before_any_lookup() {
        // enabled=false 即 Deny——即使挂着 super_admin 角色名
        let authz = authz_with(vec![]);
        let mut p = Principal::anonymous();
        p.roles = vec!["super_admin".into()];
        p.enabled = false;
        assert!(matches!(
            authz.authorize(&p, &ctx(DsqpOperation::Select, "t")),
            Ok(AuthzDecision::Deny)
        ));
    }

    #[test]
    fn super_admin_allowed_without_roles_lookup() {
        let authz = authz_with(vec![]);
        assert!(
            authz.authorize(&Principal::super_admin("root"), &ctx(DsqpOperation::DropTable, "x"))
                .unwrap()
                .is_allow()
        );
    }

    #[test]
    fn unmapped_operation_fails_closed() {
        // 事务控制类操作不在 Privilege::from_operation 映射内 → Deny
        let authz = authz_with(vec![]);
        let mut p = Principal::anonymous();
        p.roles = vec!["writer".into()];
        let decision = authz.authorize(&p, &ctx(DsqpOperation::Begin, "t")).unwrap();
        assert_eq!(decision, AuthzDecision::Deny);
    }

    #[test]
    fn allow_rule_grants_matching_table_only() {
        let role = Role {
            name: "reader".into(),
            permissions: vec![perm(
                Privilege::Select,
                Resource::Table("orders".into()),
                true,
            )],
            is_builtin: false,
        };
        let authz = authz_with(vec![role]);
        let mut p = Principal::anonymous();
        p.roles = vec!["reader".into()];

        assert!(authz.authorize(&p, &ctx(DsqpOperation::Select, "orders")).unwrap().is_allow());
        assert_eq!(
            authz.authorize(&p, &ctx(DsqpOperation::Select, "other")).unwrap(),
            AuthzDecision::Deny,
            "表不匹配 → fail-closed Deny"
        );
        assert_eq!(
            authz.authorize(&p, &ctx(DsqpOperation::Insert, "orders")).unwrap(),
            AuthzDecision::Deny,
            "权限类型不匹配 → Deny"
        );
    }

    #[test]
    fn deny_rule_beats_allow_across_roles() {
        // 角色A：Select orders Allow；角色B：Select orders Deny（grantable=false）
        // → 显式拒绝优先（deny 扫描在 allow 之前，跨角色生效）
        let a = Role {
            name: "a".into(),
            permissions: vec![perm(Privilege::Select, Resource::Table("orders".into()), true)],
            is_builtin: false,
        };
        let b = Role {
            name: "b".into(),
            permissions: vec![perm(Privilege::Select, Resource::Table("orders".into()), false)],
            is_builtin: false,
        };
        let authz = authz_with(vec![a, b]);
        let mut p = Principal::anonymous();
        p.roles = vec!["a".into(), "b".into()];
        assert_eq!(
            authz.authorize(&p, &ctx(DsqpOperation::Select, "orders")).unwrap(),
            AuthzDecision::Deny,
            "deny 优先于 allow"
        );
    }

    #[test]
    fn unknown_role_is_silent_miss_then_fail_closed() {
        let authz = authz_with(vec![]);
        let mut p = Principal::anonymous();
        p.roles = vec!["ghost-role".into()];
        assert_eq!(
            authz.authorize(&p, &ctx(DsqpOperation::Select, "t")).unwrap(),
            AuthzDecision::Deny
        );
    }

    #[test]
    fn wildcard_resource_covers_any_table() {
        let role = Role {
            name: "all-reader".into(),
            permissions: vec![perm(Privilege::Select, Resource::Cluster, true)],
            is_builtin: false,
        };
        let authz = authz_with(vec![role]);
        let mut p = Principal::anonymous();
        p.roles = vec!["all-reader".into()];
        assert!(authz.authorize(&p, &ctx(DsqpOperation::Select, "anything")).unwrap().is_allow());
    }

    // === AuthorizationContext Default ===

    #[test]
    fn context_default_shape() {
        let c = AuthorizationContext::default();
        assert_eq!(c.operation, DsqpOperation::Insert, "默认 Insert（最常见写）");
        assert!(c.table.is_empty() && c.row_keys.is_empty() && c.row_owner_values.is_empty());
        let _unused: HashMap<String, i64> = HashMap::new();
    }

    // === P1-F：列级授权（Column 资源 + requested_columns）===

    #[test]
    fn column_grant_authorization_semantics() {
        let hr_role = |perms: Vec<Permission>| Role {
            name: "hr".into(),
            permissions: perms,
            is_builtin: false,
        };
        // 仅列授权（salary）
        let authz = authz_with(vec![hr_role(vec![perm(
            Privilege::Select,
            Resource::Column("employees".into(), "salary".into()),
            true,
        )])]);
        let p = principal(vec!["hr"], true);
        let mut ctx = ctx(DsqpOperation::Select, "employees");

        // 授权列投影 ⇒ Allow
        ctx.requested_columns = vec!["salary".into()];
        assert!(matches!(authz.authorize(&p, &ctx), Ok(AuthzDecision::Allow)));

        // 未授权列 ⇒ Deny（fail-closed）
        ctx.requested_columns = vec!["dept".into()];
        assert!(matches!(authz.authorize(&p, &ctx), Ok(AuthzDecision::Deny)));

        // 混合投影 ⇒ Deny
        ctx.requested_columns = vec!["salary".into(), "dept".into()];
        assert!(matches!(authz.authorize(&p, &ctx), Ok(AuthzDecision::Deny)));

        // `SELECT *`（投影空）+ 仅列授权 ⇒ Deny（列授权不覆盖表级）
        ctx.requested_columns = vec![];
        assert!(matches!(authz.authorize(&p, &ctx), Ok(AuthzDecision::Deny)));

        // 表级授权并存 ⇒ 任意投影 Allow（表级优先）
        let authz_tbl = authz_with(vec![hr_role(vec![
            perm(Privilege::Select, Resource::Column("employees".into(), "salary".into()), true),
            perm(Privilege::Select, Resource::Table("employees".into()), true),
        ])]);
        ctx.requested_columns = vec!["dept".into()];
        assert!(matches!(authz_tbl.authorize(&p, &ctx), Ok(AuthzDecision::Allow)));
    }
}

#[cfg(test)]
mod killer_tests {
    use super::*;

    /// 变异杀手（2026-09-26 第四批）：is_allow 只认 Allow。
    #[test]
    fn killer_is_allow() {
        assert!(AuthzDecision::Allow.is_allow());
        assert!(!AuthzDecision::Deny.is_allow());
        assert!(!AuthzDecision::Abstain.is_allow(), "Abstain 也非 allow");
    }
}
