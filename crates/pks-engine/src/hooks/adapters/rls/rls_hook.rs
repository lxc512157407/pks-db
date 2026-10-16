use super::*;
/// 行级安全（RLS）钩子：在表级权限通过后，按行做 ABAC 校验。
///
/// # 零成本契约
///
/// - **未注册** → 完全不参与，行为与原架构一致（`AuthzHook` 表级即终态）。
/// - **注册但 principal 拥有表级 AllowAll 策略** → `RlsPolicy::AllowAll` 命中后整批 O(1) 放行。
/// - **DenyAll** → 整批 O(1) 拒绝。
/// - **行级策略**（`RowPredicate`）→ 一次性编译，N 行 O(1) 复用。
///
/// # 关键不变量
///
/// - **必须挂在 `AuthzHook` 之后**：表级已通过才到行级（避免向无表权主体泄露行存在性）。
/// - 单条 DML 走 `before_gate`；批量 DML 走 `before_gate_many`（避免 N 次 hook 调用）。
/// - 批量短路：整批任一行被拒 → 整批拒绝（事务原子性）；`first_fail_key` 写入错误信息便于定位。
pub struct RlsHook {
    resolver: Arc<dyn RowOwnerResolver>,
    policy: Arc<RlsPolicy>,
    /// SQL 声明策略门（CREATE/DROP POLICY 注册表；None = 未接 SQL 面）。
    /// 有值且当表有策略 → SQL 策略优先（DDL 声明盖过构造期静态注入）；
    /// 当表无策略 → 回退构造期静态策略（零成本路径不变）。
    sql_gate: Option<SqlRlsGate>,
}

impl RlsHook {
    pub fn new(resolver: Arc<dyn RowOwnerResolver>, policy: Arc<RlsPolicy>) -> Self {
        Self { resolver, policy, sql_gate: None }
    }

    /// 带 SQL 策略注册表的构造（CREATE/DROP POLICY 即时生效路径）。
    pub fn with_sql_policies(
        resolver: Arc<dyn RowOwnerResolver>,
        policy: Arc<RlsPolicy>,
        registry: std::sync::Arc<pks_auth::SqlPolicyRegistry>,
    ) -> Self {
        Self {
            resolver,
            policy,
            sql_gate: Some(SqlRlsGate::new(registry)),
        }
    }

    /// 当表生效策略：SQL 注册表命中 → RowPredicate；否则构造期静态策略。
    fn effective_policy(&self, table: &str) -> Arc<RlsPolicy> {
        if let Some(gate) = &self.sql_gate
            && let Some(p) = gate.policy_for(table)
        {
            return Arc::new(p);
        }
        Arc::clone(&self.policy)
    }
}

impl PksHook for RlsHook {
    fn name(&self) -> &'static str {
        "rls"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        // 0. 未认证：AuthzHook 已 fail-closed，理论上不会到这里；防御性短路
        let principal = match &ctx.principal {
            Some(p) => p,
            None => {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    pks_common::i18n::msg(
                        "rls hook: unauthenticated request denied",
                        &[],
                    ),
                )));
            }
        };
        // 1. 策略短路（O(1)）——SQL 注册表命中表优先，否则构造期静态策略
        let policy = self.effective_policy(&ctx.table);
        if let RlsPolicy::AllowAll = policy.as_ref() {
            return GateAction::Continue;
        }
        if let RlsPolicy::DenyAll = policy.as_ref() {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "RLS denied: {0} denied on entire table {1}",
                    &[&principal.id, &ctx.table],
                ),
            )));
        }
        // 2. 行级策略：单行求值
        let owner = self.resolver.lookup(&ctx.table, ctx.key);
        match policy.eval_row(principal, owner.as_ref()) {
            RlsDecision::Allow => GateAction::Continue,
            RlsDecision::Deny(reason) => {
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "RLS denied: {} (table={}, key={}): {}",
                    principal.id, ctx.table, ctx.key, reason
                ))))
            }
        }
    }

    /// 批量行级：按行 owner 解析 + 策略求值，**O(批) 完成**。
    ///
    /// 关键路径：
    /// 1. 空批 → 放行
    /// 2. 异构批量防御（不同 table/op）→ 拒绝
    /// 3. **策略短路**（AllowAll/DenyAll）→ O(1) 放行/拒绝，**不依赖 principal**
    ///    （短路语义与"未认证"无关；超管/系统路径也应受策略支配）
    /// 4. 行级策略 → 一次性 `resolver.lookup_many(table, keys)` 走 batch IO，
    ///    然后 N 次 O(1) 谓词比较
    fn before_gate_many(&self, entries: &[WalEntry]) -> GateAction {
        if entries.is_empty() {
            return GateAction::Continue;
        }
        let first = &entries[0];
        // 异构批量防御：与 AuthzHook::before_gate_many 同样的拆批语义
        for e in entries.iter().skip(1) {
            if e.table != first.table || e.op_type != first.op_type {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    pks_common::i18n::msg(
                        "RLS batch rejected: heterogeneous batch ({0}/{1}) vs ({2}/{3})",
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
        // ★ 关键顺序：策略短路**在**取 principal 之前
        // - AllowAll：无 principal 也放行（超管/系统批量 import 场景）
        // - DenyAll：无论谁一律拒绝
        // - RowPredicate：才需要 principal（fail-closed 校验）
        // SQL 注册表策略同样在此短路（effective_policy 每批一次取表策略）。
        let eff_policy = self.effective_policy(&first.table);
        match eff_policy.as_ref() {
            RlsPolicy::AllowAll => return GateAction::Continue,
            RlsPolicy::DenyAll => {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    pks_common::i18n::msg(
                        "RLS denied: batch denied on entire table ({0} rows, table={1})",
                        &[&entries.len().to_string(), &first.table],
                    ),
                )));
            }
            RlsPolicy::RowPredicate(_) => {} // fallthrough：需 principal
        }
        // principal 走 task-local（与 AuthzHook 同源）
        let Some(principal) = crate::auth::principal_context::current() else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "rls hook: batch unauthenticated request denied",
                    &[],
                ),
            )));
        };
        // 2. 批量 owner 解析（一次 IO 调用，而非 N 次）
        let keys: Vec<i64> = entries.iter().map(|e| e.key).collect();
        let owners = self.resolver.lookup_many(&first.table, &keys);
        // 3. 逐行策略求值（预编译，O(1)/行）
        let policy = eff_policy.as_ref();
        let owner_slice: Vec<Option<serde_json::Value>> = match owners {
            Some(v) => v,
            None => return GateAction::Continue, // resolver 不可用 → 跳过行级（fail-open 仅限 owner 缺失）
        };
        for (i, entry) in entries.iter().enumerate() {
            let owner_ref = owner_slice.get(i).and_then(|o| o.as_ref());
            match policy.eval_row(&principal, owner_ref) {
                RlsDecision::Allow => continue,
                RlsDecision::Deny(reason) => {
                    return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                        pks_common::i18n::msg(
                            "RLS batch rejected: {0} (table={1}, key={2}, row {3}/{4}): {5}",
                            &[
                                &principal.id,
                                &first.table,
                                &entry.key.to_string(),
                                &(i + 1).to_string(),
                                &entries.len().to_string(),
                                &reason,
                            ],
                        ),
                    )));
                }
            }
        }
        GateAction::Continue
    }
}

// ── 默认行级安全（归属章闸门）─────────────────────────────────────────

