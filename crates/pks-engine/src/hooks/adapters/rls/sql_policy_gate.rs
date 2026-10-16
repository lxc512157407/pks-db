use super::*;
use pks_auth::{PolicyExpr, SqlPolicyDef, SqlPolicyRegistry};

/// SQL 策略注册表的 `RowPredicate` 适配器：多策略 PERMISSIVE OR 聚合。
///
/// 求值语义（对齐 PG permissive 策略）：
/// - 受众命中的策略任一 USING 求值 true → Allow；
/// - 全部 false → Deny；
/// - **表有策略但本主体无任何受众命中 → Deny（deny-by-default）**——
///   PG 语义：RLS 启用后无适用 permissive 策略即拒，不放行。
///
/// 注册表按表取策略在构造期完成（`policies` 快照）；策略 DDL 后由
/// RlsHook 侧重建谓词（见 [`SqlRlsGate`]）。
pub struct SqlPoliciesPredicate {
    policies: Vec<std::sync::Arc<SqlPolicyDef>>,
    table: String,
}

impl SqlPoliciesPredicate {
    pub fn new(table: &str, policies: Vec<std::sync::Arc<SqlPolicyDef>>) -> Self {
        Self { policies, table: table.to_string() }
    }
}

impl RowPredicate for SqlPoliciesPredicate {
    fn eval(
        &self,
        principal: &crate::auth::Principal,
        owner: Option<&serde_json::Value>,
    ) -> RlsDecision {
        let applicable: Vec<&std::sync::Arc<SqlPolicyDef>> = self
            .policies
            .iter()
            .filter(|p| p.applies_to(principal))
            .collect();
        if applicable.is_empty() {
            return RlsDecision::Deny(format!(
                "no applicable policy on table {} for principal {} (deny by default)",
                self.table, principal.id
            ));
        }
        for p in applicable {
            if p.expr.eval(principal, owner) {
                return RlsDecision::Allow;
            }
        }
        RlsDecision::Deny(format!(
            "all applicable policies deny on table {} for principal {}",
            self.table, principal.id
        ))
    }
}

/// SQL 策略门：持注册表引用，按 (table) 现取策略生成 `RlsPolicy`。
///
/// RlsHook 每次判定前经 [`SqlRlsGate::policy_for`] 取当表策略：
/// - 无策略 → `None`（hook 回退既有行为：静态策略 / AllowAll）；
/// - 有策略 → `RlsPolicy::RowPredicate`（快照聚合，O(1) 求值契约不破）。
///
/// DDL 低频 + 每判定一次 read-lock + Vec clone 的成本权衡：策略列表
/// 通常 1~3 条（Arc clone），远低于行级 owner 点查；不引 CompiledPolicyCache
/// 二级缓存（CREATE/DROP POLICY 即时生效优先，避免缓存失效遗漏）。
pub struct SqlRlsGate {
    registry: std::sync::Arc<SqlPolicyRegistry>,
}

impl SqlRlsGate {
    pub fn new(registry: std::sync::Arc<SqlPolicyRegistry>) -> Self {
        Self { registry }
    }

    /// 当表 SQL 策略 → RlsPolicy；无策略 = None（非 RLS 表，零成本路径）。
    pub fn policy_for(&self, table: &str) -> Option<RlsPolicy> {
        let policies = self.registry.policies_for(table);
        if policies.is_empty() {
            return None;
        }
        Some(RlsPolicy::RowPredicate(std::sync::Arc::new(
            SqlPoliciesPredicate::new(table, policies),
        )))
    }
}

/// 编译期断言辅助：PolicyExpr 可从 engine 侧构造（编译桥在 router 层产出后
/// 经此类型传入注册表；engine 不解析 SQL）。
pub fn sql_policy_expr_from_parts(expr: PolicyExpr) -> PolicyExpr {
    expr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::principal_context;
    use pks_auth::{PolicyCmpOp, PolicyExpr, PolicyValue, SqlPolicyDef};
    use pks_common::principal::Principal;
    use pks_common::wal::WalOpType;
    use pks_hooks::HookCtx;

    /// 带注册表的 RlsHook + FixedResolver（照 coverage_tests 模式）。
    struct FixedResolver {
        owners: std::collections::HashMap<i64, serde_json::Value>,
    }

    impl RowOwnerResolver for FixedResolver {
        fn lookup(&self, _table: &str, key: i64) -> Option<serde_json::Value> {
            self.owners.get(&key).cloned()
        }
        fn lookup_many(
            &self,
            table: &str,
            keys: &[i64],
        ) -> Option<Vec<Option<serde_json::Value>>> {
            let _ = table;
            Some(keys.iter().map(|k| self.owners.get(k).cloned()).collect())
        }
    }

    fn policy_hook(
        registry: std::sync::Arc<pks_auth::SqlPolicyRegistry>,
    ) -> RlsHook {
        RlsHook::with_sql_policies(
            Arc::new(FixedResolver {
                owners: std::collections::HashMap::from([
                    (1, serde_json::json!("alice")),
                    (2, serde_json::json!("bob")),
                ]),
            }),
            // 构造期静态策略 AllowAll：验证 SQL 策略盖过静态面
            Arc::new(RlsPolicy::AllowAll),
            registry,
        )
    }

    fn owner_eq_user_policy(table: &str) -> SqlPolicyDef {
        SqlPolicyDef {
            name: "own_row".into(),
            table: table.into(),
            to: vec![],
            expr: PolicyExpr::Cmp(
                PolicyValue::RowOwner,
                PolicyCmpOp::Eq,
                PolicyValue::PrincipalId,
            ),
        }
    }

    fn alice() -> Principal {
        let mut p = Principal::super_admin("alice");
        p.roles = vec!["staff".into()];
        p
    }

    #[test]
    fn sql_policy_overrides_static_allowall_on_insert() {
        let reg = Arc::new(pks_auth::SqlPolicyRegistry::new());
        reg.create(owner_eq_user_policy("orders")).expect("create");
        let hook = policy_hook(Arc::clone(&reg));

        // alice 删自己的行（key=1 owner=alice）→ 放行
        principal_context::scope_with_auth_sync(Some(alice()), None, || {
            let ctx = HookCtx::request(WalOpType::Delete, "orders", 1);
            assert!(matches!(
                hook.before_gate(&ctx),
                crate::hooks::GateAction::Continue
            ));
            // alice 删 bob 的行（key=2 owner=bob）→ 拒
            let ctx = HookCtx::request(WalOpType::Delete, "orders", 2);
            assert!(
                matches!(
                    hook.before_gate(&ctx),
                    crate::hooks::GateAction::ShortCircuit(_)
                ),
                "SQL 策略应盖过构造期 AllowAll，他人行必须拒"
            );
        });
    }

    #[test]
    fn table_without_policy_falls_back_to_static() {
        let reg = Arc::new(pks_auth::SqlPolicyRegistry::new());
        reg.create(owner_eq_user_policy("orders")).expect("create");
        let hook = policy_hook(Arc::clone(&reg));

        // 其它表无策略 → 回退构造期 AllowAll，bob 的行也放行（既有零成本路径）
        principal_context::scope_with_auth_sync(Some(alice()), None, || {
            let ctx = HookCtx::request(WalOpType::Delete, "other_table", 2);
            assert!(matches!(
                hook.before_gate(&ctx),
                crate::hooks::GateAction::Continue
            ));
        });
    }

    #[test]
    fn drop_policy_restores_static_behavior() {
        let reg = Arc::new(pks_auth::SqlPolicyRegistry::new());
        reg.create(owner_eq_user_policy("orders")).expect("create");
        let hook = policy_hook(Arc::clone(&reg));

        // DROP 后：orders 表回退静态 AllowAll，他人行也放行
        assert!(reg.drop_policy("orders", "own_row"), "DROP 应成功");
        principal_context::scope_with_auth_sync(Some(alice()), None, || {
            let ctx = HookCtx::request(WalOpType::Delete, "orders", 2);
            assert!(matches!(
                hook.before_gate(&ctx),
                crate::hooks::GateAction::Continue
            ));
        });
    }

    #[test]
    fn batch_gate_rejects_other_owner_row() {
        let reg = Arc::new(pks_auth::SqlPolicyRegistry::new());
        reg.create(owner_eq_user_policy("orders")).expect("create");
        let hook = policy_hook(Arc::clone(&reg));

        principal_context::scope_with_auth_sync(Some(alice()), None, || {
            // 批量：alice 自己的行 + bob 的行 → 整批拒（事务原子性）
            let mk = |key: i64| {
                pks_common::wal::WalEntry::new(
                    pks_common::wal::WalLsn(1),
                    pks_common::wal::TxnId(0),
                    pks_common::wal::WalLsn(0),
                    WalOpType::Delete,
                    "orders".into(),
                    key,
                    vec![],
                )
            };
            let entries = vec![mk(1), mk(2)];
            assert!(
                matches!(
                    hook.before_gate_many(&entries),
                    crate::hooks::GateAction::ShortCircuit(_)
                ),
                "批量含他人行必须整批拒"
            );
            // 纯 alice 自己的行 → 放行
            let entries_ok = &entries[..1];
            assert!(matches!(
                hook.before_gate_many(entries_ok),
                crate::hooks::GateAction::Continue
            ));
        });
    }

    #[test]
    fn deny_by_default_when_no_policy_applies_to_principal() {
        let reg = Arc::new(pks_auth::SqlPolicyRegistry::new());
        // 受众限定 staff 的恒真策略
        reg.create(SqlPolicyDef {
            name: "staff_only".into(),
            table: "audit_t".into(),
            to: vec!["staff".into()],
            expr: PolicyExpr::Const(true),
        })
        .expect("create");
        let hook = policy_hook(Arc::clone(&reg));

        // outsider 无 staff 角色 → 表有策略但无受众命中 → 拒（deny-by-default）
        let mut outsider = Principal::super_admin("outsider");
        outsider.roles = vec!["guest".into()];
        principal_context::scope_with_auth_sync(Some(outsider), None, || {
            let ctx = HookCtx::request(WalOpType::Delete, "audit_t", 1);
            assert!(
                matches!(
                    hook.before_gate(&ctx),
                    crate::hooks::GateAction::ShortCircuit(_)
                ),
                "无适用策略的主体必须拒（PG 语义）"
            );
        });
    }
}
