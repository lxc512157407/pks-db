use super::util::map_wal_op_to_dsqp;
use crate::auth::rbac::{AuthorizationContext, Authorizer};
use crate::error::PksError;
use crate::hooks::{GateAction, HookCtx, PksHook};
use crate::storage::wal::WalEntry;
use std::sync::Arc;

// ── 权限前置钩子（before_gate，可短路）──────────────────────────────

/// 权限前置钩子：检查 Principal 对 (op, table) 是否有写权限。
///
/// - Principal = None（未认证）→ ShortCircuit(PermissionDenied)（网络部署 fail-closed）
/// - 权限不足 → ShortCircuit(PermissionDenied)
/// - 通过 → Continue
///
/// **谁会因 Principal=None 被拒**（注释与行为对齐，扫描 #5 修正）：
/// - 嵌入式（无 auth）：不注入本钩子，自然放行。
/// - SM9 用户会话：sm9_auth_middleware scope 注入 Principal，正常过闸门。
/// - **API Key 直连（非 SM9）**：check_auth 只验 Key 不构造 Principal，task-local
///   为 None → 本钩子 fail-closed 拒绝一切写。**这是当前真实行为**——API Key
///   单 Key 模型无法区分用户身份，写操作须走 SM9 或集群内部转发
///   （via_principal 还原，见 http_dsqp::extract_via_principal）。
///   嵌入式宿主如需 API Key 写权限，须自行 principal_context::scope 注入身份。
pub struct AuthzHook {
    authorizer: Arc<dyn Authorizer>,
}

impl AuthzHook {
    pub fn new(authorizer: Arc<dyn Authorizer>) -> Self {
        Self { authorizer }
    }
}

/// P1-X6（codeview 2026-09-27）：内部表豁免从「`__` 前缀名字级」收窄为
/// 「封闭系统表名单」。前缀匹配下，任何旁路（未来代码路径/内部 API 误用）
/// 建出的 `__exfil` 表都会让**未认证写**过闸门；封闭名单只放行协议层
/// `SYSTEM_TABLES` 精确表名 + schema 自存储命名空间——名单外 `__` 表与
/// 普通表同走 fail-closed。DDL 侧本就双重设防（协议层 validate_table_name
/// 拒 `__`/`_pks_` 前缀；storage 层 validate_table_name_system 精确白名单），
/// 本判定是闸门侧的第三层。
fn is_internal_write_exempt(table: &str) -> bool {
    pks_protocol::system_tables::is_system_table(table)
        || table == pks_common::entity::SCHEMA_NAMESPACE
}

impl PksHook for AuthzHook {
    fn name(&self) -> &'static str {
        "authz"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        let principal = match &ctx.principal {
            Some(p) => p,
            None => {
                // CR-2026-09-08-P14：内部表（用户目录/审计/CDC 等系统表）
                // 的 ensure/写是**节点内部写**（build 期 ensure_user_tables、审计
                // writer、registry 回灌），无外部请求上下文属正常——按"表级系统
                // 写"放行，不适用外部请求的 fail-closed。用户表维持 fail-closed
                //（无认证的 DML 一律拒，语义不变）。此前系统表 ensure 也被拦，
                // 分布式 build 直接失败（真 E2E 首跑暴露；单节点路径不经
                // leader_dml 闸门故未察觉）。
                // P1-X6：豁免判定从 `__` 前缀收窄为封闭名单（见函数注释）。
                if is_internal_write_exempt(&ctx.table) {
                    return GateAction::Continue;
                }
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    pks_common::i18n::msg(
                        "leader_dml authz hook: unauthenticated request denied (fail-closed)",
                        &[],
                    ),
                )));
            }
        };
        let Some(op) = map_wal_op_to_dsqp(&ctx.op_type) else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "leader_dml authz hook: unknown operation type {0}",
                    &[&format!("{:?}", ctx.op_type)],
                ),
            )));
        };
        let authz_ctx = AuthorizationContext {
            operation: op,
            table: ctx.table.clone(),
            ..Default::default()
        };
        match self.authorizer.authorize(principal, &authz_ctx) {
            Ok(decision) if decision.is_allow() => GateAction::Continue,
            Ok(_) => GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "permission denied: {0} is not authorized to perform {2} on {1}",
                    &[&principal.id, &ctx.table, &format!("{:?}", ctx.op_type)],
                ),
            ))),
            Err(e) => GateAction::ShortCircuit(Err(e)),
        }
    }

    /// 批量表级：所有 entry 共享 (principal, table) 维度，**只调一次 authorize**。
    /// 真正的零成本：8192 行批量只跑 1 次 RBAC 查表，不是 8192 次。
    ///
    /// principal 来源：与 `HookCtx::request` 一致，从 task-local `current_auth()` 取
    /// （批量路径无 `HookCtx` 透传 principal；统一从同一源取保证不变量一致）。
    fn before_gate_many(&self, entries: &[WalEntry]) -> GateAction {
        if entries.is_empty() {
            return GateAction::Continue;
        }
        // 表级同构校验：批量路径上所有 entry 必属同一 table（insert_many_with_txn 一次性进同一张表）
        let first = &entries[0];
        for e in entries.iter().skip(1) {
            if e.table != first.table || e.op_type != first.op_type {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    pks_common::i18n::msg(
                        "batch gate rejected: heterogeneous batch ({0}/{1}) vs ({2}/{3}); split the batch upstream",
                        &[
                            &format!("{:?}", first.op_type),
                            &first.table,
                            &format!("{:?}", e.op_type),
                            &e.table,
                        ],
                    ),
                )));
            }
        }
        // principal 走 task-local（与 HookCtx::request 同源）
        // 内部表豁免同单条版（CR-2026-09-08-P14 + P1-X6 封闭名单，见 before_gate 注释）
        if is_internal_write_exempt(&first.table) {
            return GateAction::Continue;
        }
        let Some(principal) = crate::auth::principal_context::current() else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "leader_dml authz hook: batch unauthenticated request denied (fail-closed)",
                    &[],
                ),
            )));
        };
        let Some(op) = map_wal_op_to_dsqp(&first.op_type) else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "leader_dml authz hook: batch unknown operation type {0}",
                    &[&format!("{:?}", first.op_type)],
                ),
            )));
        };
        let authz_ctx = AuthorizationContext {
            operation: op,
            table: first.table.clone(),
            ..Default::default()
        };
        match self.authorizer.authorize(&principal, &authz_ctx) {
            Ok(decision) if decision.is_allow() => GateAction::Continue,
            Ok(_) => GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "permission denied: {0} is not authorized to perform batch {2} on {1} ({3} rows)",
                    &[
                        &principal.id,
                        &first.table,
                        &format!("{:?}", first.op_type),
                        &entries.len().to_string(),
                    ],
                ),
            ))),
            Err(e) => GateAction::ShortCircuit(Err(e)),
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::auth::rbac::AuthzDecision;
    use crate::error::PksResult;
    use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 可控行为授权器：预设决策/错误 + 调用计数（批量零成本契约断言用）
    struct MockAuthorizer {
        outcome: Result<AuthzDecision, PksError>,
        calls: AtomicUsize,
    }
    impl MockAuthorizer {
        fn allow() -> Self {
            Self {
                outcome: Ok(AuthzDecision::Allow),
                calls: AtomicUsize::new(0),
            }
        }
        fn deny() -> Self {
            Self {
                outcome: Ok(AuthzDecision::Deny),
                calls: AtomicUsize::new(0),
            }
        }
        fn err() -> Self {
            Self {
                outcome: Err(PksError::InvalidOperation("rbac backend down".into())),
                calls: AtomicUsize::new(0),
            }
        }
    }
    impl Authorizer for MockAuthorizer {
        fn authorize(
            &self,
            _p: &crate::auth::Principal,
            _ctx: &AuthorizationContext,
        ) -> PksResult<AuthzDecision> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            // PksError 无 Clone：决策 Copy 直返，错误按 Display 重建等价实例
            match &self.outcome {
                Ok(d) => Ok(*d),
                Err(e) => Err(PksError::InvalidOperation(format!("{e}"))),
            }
        }
    }

    fn authed_ctx(op: WalOpType, table: &str) -> HookCtx {
        let mut c = HookCtx::request(op, table, 1);
        c.principal = Some(Arc::new(crate::auth::Principal::super_admin("alice")));
        c
    }

    fn entry(op: WalOpType, table: &str, key: i64) -> WalEntry {
        WalEntry::new(WalLsn(1), TxnId(0), WalLsn(0), op, table.into(), key, vec![])
    }

    /// 内部表（`__` 前缀）节点内部写：无 principal 也放行
    /// （CR-2026-09-08-P14，分布式 build ensure 面的关键豁免）。
    #[test]
    fn authz_internal_table_write_without_principal_continues() {
        let hook = AuthzHook::new(Arc::new(MockAuthorizer::allow()));
        let c = HookCtx::request(WalOpType::Insert, "__audit_log", 1); // principal=None
        assert!(matches!(hook.before_gate(&c), GateAction::Continue));
    }

    /// P1-X6 攻击面回归：`__` 前缀但不在封闭名单的表（`__exfil`/`__cdc` 等
    /// 仿冒名），无 principal 一律 fail-closed——前缀豁免时代这些表未认证写
    /// 会被放行。名单内系统表（含 `__schema` 自存储命名空间）仍豁免。
    #[test]
    fn authz_non_whitelist_double_underscore_table_rejected() {
        let hook = AuthzHook::new(Arc::new(MockAuthorizer::allow()));
        for t in ["__exfil", "__cdc", "__audit_log_x", "__fake"] {
            match hook.before_gate(&HookCtx::request(WalOpType::Insert, t, 1)) {
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                    assert!(msg.contains("未认证"), "table={t} msg={msg}");
                }
                other => panic!("仿冒内部表 {t} 未认证写应拒，got {other:?}"),
            }
        }
        // 封闭名单成员仍豁免（SYSTEM_TABLES 精确名 + __schema 命名空间）
        for t in ["__audit_log", "__pks_users", "__pks_intent_policy", "__schema"] {
            assert!(
                matches!(
                    hook.before_gate(&HookCtx::request(WalOpType::Insert, t, 1)),
                    GateAction::Continue
                ),
                "名单内系统表 {t} 应保持豁免"
            );
        }
    }

    /// 未知操作类型（map_wal_op_to_dsqp → None）→ 拒（fail-closed）
    #[test]
    fn authz_unknown_op_rejected() {
        let hook = AuthzHook::new(Arc::new(MockAuthorizer::allow()));
        match hook.before_gate(&authed_ctx(WalOpType::Checkpoint, "t")) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("未知操作类型"), "{msg}");
            }
            other => panic!("未知 op 应拒，got {other:?}"),
        }
    }

    /// Ok(Deny) 拒文案含主体与表；Err 原样透传（不吞错不降级放行）
    #[test]
    fn authz_deny_message_and_error_passthrough() {
        let hook = AuthzHook::new(Arc::new(MockAuthorizer::deny()));
        match hook.before_gate(&authed_ctx(WalOpType::Update, "orders")) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("alice"), "{msg}");
                assert!(msg.contains("orders"), "{msg}");
            }
            other => panic!("deny 应短路，got {other:?}"),
        }
        let hook = AuthzHook::new(Arc::new(MockAuthorizer::err()));
        match hook.before_gate(&authed_ctx(WalOpType::Update, "orders")) {
            GateAction::ShortCircuit(Err(PksError::InvalidOperation(m))) => {
                assert!(m.contains("rbac backend down"), "{m}");
            }
            other => panic!("Err 应透传，got {other:?}"),
        }
    }

    /// 批量矩阵：空批 / 内部表豁免零 RBAC 查询 / 未认证拒 / deny 行数文案 /
    /// allow 恰一次 RBAC（表级批量零成本契约）/ Err 透传。
    #[test]
    fn authz_batch_matrix() {
        let a = Arc::new(MockAuthorizer::allow());
        let hook = AuthzHook::new(a.clone());
        assert!(matches!(hook.before_gate_many(&[]), GateAction::Continue));
        // 内部表豁免：放行且不触 authorizer
        assert!(matches!(
            hook.before_gate_many(&[entry(WalOpType::Insert, "__pks_cdc", 1)]),
            GateAction::Continue
        ));
        assert_eq!(a.calls.load(Ordering::Relaxed), 0, "内部表豁免不应查 RBAC");

        // 批量未认证拒（无 task-local principal）
        let hook = AuthzHook::new(Arc::new(MockAuthorizer::allow()));
        match hook.before_gate_many(&[entry(WalOpType::Insert, "t", 1)]) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("批量未认证"), "{msg}");
            }
            other => panic!("批量未认证应拒，got {other:?}"),
        }

        // 批量 deny：文案含行数
        let hook = AuthzHook::new(Arc::new(MockAuthorizer::deny()));
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("alice")),
            None,
            || {
                match hook.before_gate_many(&[
                    entry(WalOpType::Insert, "t", 1),
                    entry(WalOpType::Insert, "t", 2),
                ]) {
                    GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                        assert!(msg.contains("2 行"), "{msg}");
                    }
                    other => panic!("批量 deny 应拒，got {other:?}"),
                }
            },
        );

        // 批量 allow：2 行只跑 1 次 RBAC（78-79 行零成本契约）
        let a = Arc::new(MockAuthorizer::allow());
        let hook = AuthzHook::new(a.clone());
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("alice")),
            None,
            || {
                assert!(matches!(
                    hook.before_gate_many(&[
                        entry(WalOpType::Insert, "t", 1),
                        entry(WalOpType::Insert, "t", 2),
                    ]),
                    GateAction::Continue
                ));
            },
        );
        assert_eq!(a.calls.load(Ordering::Relaxed), 1, "批量只查 1 次 RBAC");

        // 批量 Err 透传
        let hook = AuthzHook::new(Arc::new(MockAuthorizer::err()));
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("alice")),
            None,
            || {
                assert!(matches!(
                    hook.before_gate_many(&[entry(WalOpType::Insert, "t", 1)]),
                    GateAction::ShortCircuit(Err(PksError::InvalidOperation(_)))
                ));
            },
        );
    }
}
