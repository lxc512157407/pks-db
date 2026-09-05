//! RBAC 决策与授权器——AuthzDecision/AuthorizationContext/Authorizer trait 及实现。

use std::sync::Arc;

use pks_common::error::{PksError, PksResult};

use super::model::Privilege;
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
            "RBAC 未启用：仅超管放行（fail-closed 占位）".into(),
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
                            "S23.1: RBAC 显式拒绝（deny_ops）"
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
                    "S23.1: RBAC 无法映射操作，拒绝"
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
            "S23.1: RBAC 授权拒绝（权限不足或表不匹配）"
        );
        Ok(AuthzDecision::Deny)
    }
}
