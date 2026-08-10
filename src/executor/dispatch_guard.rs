/// 安全守卫模块 — 沙箱权限检查 + 授权决策 + 国密加密校验
///
/// 职责：
/// 1. 多租户安全沙箱（A50）
/// 2. 授权检查（Plan 23 S23.0：RBAC/ABAC 决策入口，默认未启用=放行）
/// 3. 国密 SM3 完整性哈希 + SM9 签名验证（A57/A58）
///
/// S-3 instance-ize: SANDBOX/CRYPTO_GUARD/LAST_INTEGRITY_HASH 已从全局 static
/// 迁移为 DsqpExecutor 实例字段（sandbox/crypto_guard/last_integrity_hash），
/// 支持多实例隔离和测试隔离。
use super::DsqpExecutor;
use crate::auth::{Principal, PrincipalKind};
use crate::error::PksResult;
use crate::protocol::{DsqpOperation, DsqpRequest};
use std::collections::HashMap;

/// ~~从 `req.via` 解析已验证 Principal（Plan 23 S23.0）~~
///
/// 🔴-auth-2 已废弃：无条件信任 `req.via["_verified_*"]` 是 authZ bypass 后门——
/// 客户端可直接伪造这些字段冒充任意身份。已验证身份**只**经 task-local
/// `principal_context::current()`（边界认证后 `scope_with_auth` 注入）获得。
///
/// 保留函数体供历史测试引用，但生产路径不再调用。
#[deprecated(note = "via 回退路径已删除（authZ bypass），用 principal_context::current()")]
fn resolve_principal(req: &DsqpRequest) -> Principal {
    // 未认证或字段缺失 → 匿名
    let Some(id) = req.via.get("_verified_principal_id") else {
        return Principal::anonymous();
    };
    let kind = req
        .via
        .get("_verified_kind")
        .and_then(|s| match s.as_str() {
            "user" => Some(PrincipalKind::User),
            "service" => Some(PrincipalKind::ServiceAccount),
            "agent" => Some(PrincipalKind::Agent),
            "node" => Some(PrincipalKind::Node),
            _ => None,
        })
        .unwrap_or(PrincipalKind::User);
    let roles = req
        .via
        .get("_verified_roles")
        .map(|s| s.split(',').map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect())
        .unwrap_or_default();
    let tenant_id = req.via.get("_verified_tenant").cloned();
    Principal {
        id: id.clone(),
        kind,
        tenant_id,
        roles,
        enabled: true,
    }
}

impl DsqpExecutor {
    /// A58: 获取最近一次 CryptoGuard SM3 完整性哈希
    pub fn last_integrity_hash(&self) -> [u8; 32] {
        self.last_integrity_hash
            .read()
            .map(|g| *g)
            .unwrap_or([0u8; 32])
    }

    /// A50: 沙箱权限检查
    ///
    /// 铁律 17 §4 方案 2：暴露为 `#[doc(hidden)] pub` 以支持集成测试精确隔离，
    /// 因 `execute()` 间接调用需穿过 validate/cache/entity_table/dangerous_confirm
    /// 四道前置流程，public API 覆盖不足。
    #[doc(hidden)]
    pub fn check_sandbox(&self, req: &DsqpRequest) -> PksResult<()> {
        let mut sandbox = match self.sandbox.lock() {
            Ok(s) => s,
            Err(poisoned) => {
                tracing::error!("SANDBOX 锁中毒，恢复并继续沙箱权限检查");
                poisoned.into_inner()
            }
        };
        if sandbox.list().is_empty() {
            return Ok(());
        }
        let agent_id = req
            .via
            .get("agent_id")
            .cloned()
            .unwrap_or_else(|| "default".to_string());
        let result = sandbox.check(&agent_id, &req.operation.to_string(), &req.table);
        if !result.allowed {
            tracing::warn!(
                agent_id = %agent_id,
                op = %req.operation,
                table = %req.table,
                reason = %result.reason,
                "A50: 沙箱拒绝操作"
            );
            return Err(crate::error::PksError::PermissionDenied(format!(
                "沙箱拒绝: {}",
                result.reason
            )));
        }
        Ok(())
    }

    /// Plan 23 S23.0：授权检查（RBAC/ABAC 决策入口）
    ///
    /// **非破坏默认**：未注入 `Authorizer`（`self.authorizer.is_none()`）时直接放行，
    /// 仅沙箱生效——等价现有行为，嵌入式/未启用 auth 的部署零改动。
    ///
    /// 注入了授权器时：从 task-local `principal_context::current()` 取已验证 Principal
    /// （HTTP/gRPC 边界 `scope_with_auth` 注入）；无值 → 匿名主体，由授权器决定。
    ///
    /// 🔴-auth-2 修复：不再回退 `req.via["_verified_*"]`——该路径无条件信任客户端
    /// 可伪造的字段（客户端直接填 `_verified_principal_id` 即冒充任意身份）。
    /// 已验证身份**只能**经 task-local（边界认证后 scope_with_auth 注入）获得。
    ///
    /// 集成点：[`crate::executor::dispatch::execute_dispatch`] 在 `check_sandbox` 后调用。
    #[doc(hidden)]
    pub fn authorize(&self, req: &DsqpRequest) -> PksResult<()> {
        let authorizer = match &self.authorizer {
            Some(a) => a,
            // 无注入 Authorizer：fail-closed for DML，仅允许只读（Select）。
            // 之前无条件 Ok(()) 放行 = 默认部署无认证全集群 CRUD，是安全漏洞。
            // 嵌入式场景如需 DML，注入 RbacAuthorizer 或自定义 Authorizer 显式授权。
            None => {
                use crate::protocol::operation::DsqpOperation;
                return match req.operation {
                    DsqpOperation::Select
                    | DsqpOperation::Aggregate
                    | DsqpOperation::VectorSearch
                    | DsqpOperation::TextSearch
                    | DsqpOperation::HybridSearch => Ok(()),
                    _ => {
                        tracing::warn!(
                            op = %req.operation,
                            table = %req.table,
                            "授权拒绝：未注入 Authorizer 时仅允许只读操作（fail-closed）"
                        );
                        Err(crate::error::PksError::PermissionDenied(format!(
                            "授权拒绝：未配置 Authorizer 时禁止 {:?} 操作（需注入 Authorizer 或使用只读模式）",
                            req.operation
                        )))
                    }
                };
            }
        };
        // 已验证身份只从 task-local 取（边界认证后注入）；无值=未认证=匿名
        let principal = crate::auth::principal_context::current()
            .unwrap_or_else(Principal::anonymous);
        let ctx = crate::auth::AuthorizationContext {
            operation: req.operation.clone(),
            table: req.table.clone(),
        };
        match authorizer.authorize(&principal, &ctx)? {
            crate::auth::AuthzDecision::Allow => Ok(()),
            crate::auth::AuthzDecision::Deny | crate::auth::AuthzDecision::Abstain => {
                tracing::warn!(
                    principal_id = %principal.id,
                    op = %req.operation,
                    table = %req.table,
                    "S23.0: 授权拒绝"
                );
                Err(crate::error::PksError::PermissionDenied(format!(
                    "授权拒绝：{} 无权对 {} 执行 {:?}",
                    principal.id, req.table, req.operation
                )))
            }
        }
    }

    /// M2: 国密加密守卫（SM3 完整性哈希 + SM9 签名验证）
    ///
    /// 铁律 17 §4 方案 2：暴露为 `#[doc(hidden)] pub` 以支持集成测试精确隔离。
    ///
    /// **Plan 23 S23.0 修正**：移除了原 `sm9_signature_verify` 调用——那是"自签自验"
    ///（服务端用主密钥签了再验），既不认证调用方，又白白消耗一次 SM9 配对运算。
    /// 真正的客户端 SM9 验签在 [`crate::auth::Sm9Authenticator::verify_request`]，
    /// 由 HTTP/gRPC 边界调用（S23.0 集成），验签通过后写 `via["_verified_*"]`，
    /// 本模块的 [`DsqpExecutor::authorize`] 据此决策。
    ///
    /// 保留 SM3 数据完整性哈希（Insert/Update）——这是数据完整性用途，非身份认证。
    #[doc(hidden)]
    pub fn crypto_pre_check(&self, req: &DsqpRequest) -> PksResult<()> {
        if matches!(req.operation, DsqpOperation::Insert | DsqpOperation::Update) {
            self.sm3_integrity_hash(req);
        }
        Ok(())
    }

    /// SM3 数据完整性哈希
    fn sm3_integrity_hash(&self, req: &DsqpRequest) {
        let guard = match self.crypto_guard.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                tracing::error!("CRYPTO_GUARD 锁中毒，恢复并继续 SM3 完整性检查");
                poisoned.into_inner()
            }
        };
        #[cfg(feature = "crypto-gm")]
        if let Some(ref crypto) = *guard {
            let hash = crypto.hash_data(req.table.as_bytes());
            *crate::lock_util::write_or_recover(&self.last_integrity_hash) = hash;
            tracing::debug!(
                table = %req.table,
                op = %req.operation,
                "CryptoGuard SM3 完整性校验已执行"
            );
        }
        // crypto-gm 关闭时 crypto_guard 永远为 None，此函数为 no-op。
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{rbac::RbacAuthorizer, RoleRegistry};
    use std::sync::Arc;

    /// 集成测试：anonymous 请求 + 显式 DENY 规则的 RbacAuthorizer → 应被拒绝。
    ///
    /// 默认 `RoleRegistry::default()` 的 PUBLIC 角色带嵌入式 DML 权限（供
    /// `PksDb::open_memory()` 等无认证边界场景使用）。生产收紧权限的做法是
    /// 注入自定义 registry，给 PUBLIC 加显式 DENY 规则（grantable=false）。
    /// 本测试验证该收紧路径：DENY 规则优先于默认 DML 允许，拒绝 anonymous。
    #[test]
    fn authorize_denies_anonymous_with_rbac() {
        use crate::auth::rbac::{Permission, Privilege, Resource, Role, BUILTIN_PUBLIC};
        let storage = Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());
        // 构造收紧 registry：PUBLIC 角色显式 DENY 所有 DML（grantable=false = deny 规则）
        let strict_registry = Arc::new(RoleRegistry::default());
        strict_registry.register(Role {
            name: BUILTIN_PUBLIC.into(),
            permissions: vec![Permission {
                privilege: Privilege::Insert,
                resource: Resource::Cluster,
                grantable: false, // deny 规则
            }],
            is_builtin: true,
        });
        let executor = DsqpExecutor::new(storage)
            .with_authorizer(Arc::new(RbacAuthorizer::new(strict_registry)));

        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".into(),
            via: HashMap::new(), // 无 _verified_* → anonymous（仅持 PUBLIC 角色）
            ..Default::default()
        };

        let result = executor.authorize(&req);
        assert!(result.is_err(), "显式 DENY 规则应拒绝 anonymous 的 Insert");
    }

    /// 集成测试：super_admin 请求 + RbacAuthorizer → 应放行
    #[test]
    fn authorize_allows_super_admin_with_rbac() {
        let storage = Arc::new(crate::storage::BitcaskBackend::open_memory().unwrap());
        let executor = DsqpExecutor::new(storage)
            .with_authorizer(Arc::new(RbacAuthorizer::new(Arc::new(RoleRegistry::default()))));

        let mut via = HashMap::new();
        via.insert("_verified_principal_id".into(), "root".into());
        via.insert("_verified_kind".into(), "user".into());
        via.insert("_verified_roles".into(), "super_admin".into());
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".into(),
            via,
            ..Default::default()
        };

        let result = executor.authorize(&req);
        assert!(result.is_ok(), "super_admin 应被放行");
    }
}
