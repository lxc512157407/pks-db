/// 安全守卫模块 — 沙箱权限检查 + 授权决策 + 国密加密校验
///
/// 职责：
/// 1. 多租户安全沙箱（A50）
/// 2. 授权检查（Plan 23 S23.0：RBAC/ABAC 决策入口，未注入 Authorizer 时 DML fail-closed）
/// 3. 国密 SM3 完整性哈希 + SM9 签名验证（A57/A58）
///
/// S-3 instance-ize: SANDBOX/CRYPTO_GUARD/LAST_INTEGRITY_HASH 已从全局 static
/// 迁移为 DsqpExecutor 实例字段（sandbox/crypto_guard/last_integrity_hash），
/// 支持多实例隔离和测试隔离。
use super::DsqpExecutor;
use crate::auth::Principal;
use crate::error::PksResult;
use crate::protocol::{DsqpOperation, DsqpRequest};

// 🟡-17.27：已删除 resolve_principal 函数。
// 该函数（🔴-auth-2 遗留）无条件信任 `req.via["_verified_*"]`——authZ bypass 后门。
// 生产路径 authorize() 已改用 `principal_context::current().unwrap_or_else(Principal::anonymous)`，
// 全项目零调用者（已 grep 核实）。保留只会让客户端伪造身份的后门留在编译单元中。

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
                tracing::error!("SANDBOX lock poisoned; recovering and continuing sandbox permission check");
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
                "A50: sandbox refused the operation"
            );
            return Err(crate::error::PksError::PermissionDenied(format!(
                "sandbox refused: {}",
                result.reason
            )));
        }
        Ok(())
    }

    /// Plan 23 S23.0：授权检查（RBAC/ABAC 决策入口）
    ///
    /// **fail-closed**：未注入 `Authorizer`（`self.authorizer.is_none()`）时仅允许只读
    /// 操作（Select/Aggregate/VectorSearch/TextSearch/HybridSearch），DML 返回
    /// PermissionDenied。这是 🔴-18.99 修复——原实现无条件放行 = 默认部署无认证全集群
    /// CRUD。嵌入式场景如需 DML，注入 RbacAuthorizer 或自定义 Authorizer 显式授权。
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
                            "authorization denied: only read-only operations are allowed when no Authorizer is injected (fail-closed)"
                        );
                        Err(crate::error::PksError::PermissionDenied(format!(
                            "authorization denied: {:?} operations are forbidden without a configured Authorizer (inject an Authorizer or use read-only mode)",
                            req.operation
                        )))
                    }
                };
            }
        };
        // 已验证身份只从 task-local 取（边界认证后注入）；无值=未认证=匿名
        let principal =
            crate::auth::principal_context::current().unwrap_or_else(Principal::anonymous);
        // 调试探针（pks-ban-code E2E 引入）：默认静默，PKS_PROBE=1 才输出——
        // 无条件 eprintln 会刷穿上游 CLI 的用户输出（banCode agent 每任务 4-6 行）。
        if std::env::var("PKS_PROBE").as_deref() == Ok("1") {
            eprintln!(
                "PROBE authorize: id={} roles={:?} op={:?}",
                principal.id, principal.roles, req.operation
            );
        }
        let ctx = crate::auth::AuthorizationContext {
            operation: req.operation.clone(),
            table: req.table.clone(),
            ..Default::default()
        };
        match authorizer.authorize(&principal, &ctx)? {
            crate::auth::AuthzDecision::Allow => Ok(()),
            crate::auth::AuthzDecision::Deny | crate::auth::AuthzDecision::Abstain => {
                tracing::warn!(
                    principal_id = %principal.id,
                    op = %req.operation,
                    table = %req.table,
                    "S23.0: authorization denied"
                );
                Err(crate::error::PksError::PermissionDenied(format!(
                    "authorization denied: {} lacks permission on {} for {:?}",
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
    ///（req/guard 仅 crypto-gm 分支使用；crypto-gm 关闭时为 no-op）
    #[cfg_attr(not(feature = "crypto-gm"), allow(unused_variables))]
    fn sm3_integrity_hash(&self, req: &DsqpRequest) {
        #[cfg_attr(not(feature = "crypto-gm"), allow(unused_variables))]
        let guard = match self.crypto_guard.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                tracing::error!("CRYPTO_GUARD lock poisoned; recovering and continuing SM3 integrity check");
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
                "CryptoGuard SM3 integrity check executed"
            );
        }
        // crypto-gm 关闭时 crypto_guard 永远为 None，此函数为 no-op。
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{RoleRegistry, rbac::RbacAuthorizer};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// 集成测试：anonymous 请求 + 显式 DENY 规则的 RbacAuthorizer → 应被拒绝。
    ///
    /// 默认 `RoleRegistry::default()` 的 PUBLIC 角色带嵌入式 DML 权限（供
    /// `PksDb::open_memory()` 等无认证边界场景使用）。生产收紧权限的做法是
    /// 注入自定义 registry，给 PUBLIC 加显式 DENY 规则（grantable=false）。
    /// 本测试验证该收紧路径：DENY 规则优先于默认 DML 允许，拒绝 anonymous。
    #[test]
    fn authorize_denies_anonymous_with_rbac() {
        use crate::auth::rbac::{BUILTIN_PUBLIC, Permission, Privilege, Resource, Role};
        let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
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
    ///
    /// 🔴-auth-2 后 via["_verified_*"] 不再被信任（客户端可伪造），
    /// 已验证身份只经 task-local principal_context 注入（边界认证后 scope_with_auth）。
    #[test]
    fn authorize_allows_super_admin_with_rbac() {
        let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
        let executor = DsqpExecutor::new(storage).with_authorizer(Arc::new(RbacAuthorizer::new(
            Arc::new(RoleRegistry::default()),
        )));

        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".into(),
            ..Default::default()
        };

        let result = crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || executor.authorize(&req),
        );
        assert!(result.is_ok(), "super_admin 应被放行");
    }
}
