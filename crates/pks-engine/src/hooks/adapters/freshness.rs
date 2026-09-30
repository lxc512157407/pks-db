use super::util::freshness_now_secs;
use crate::auth::{map_wal_op_to_sensitivity, session};
use crate::error::PksError;
use crate::hooks::{GateAction, HookCtx, PksHook};
use std::sync::Arc;

// ── 会话新鲜度前置钩子（before_gate，须挂在 AuthzHook 后）──────────────

/// 会话新鲜度前置钩子：SM9 会话的"距上次完整验签多久"是否在敏感度窗口内。
///
/// # 行为（非破坏）
///
/// - **无 task-local `AuthSnapshot`**（API Key / 嵌入式无 auth）→ `Continue`。
///   新鲜度是 SM9 会话的专属约束，非 SM9 路径不强制。
/// - **操作不在分级表**（`map_wal_op_to_sensitivity` 返回 `None`）→ `Continue`。
/// - **`Fresh`**（在窗口内）→ `Continue`。
/// - **`Stale`**（超窗口）→ `ShortCircuit(PermissionDenied)`，提示客户端重签。
///
/// # 挂载顺序
///
/// 必须挂在 [`AuthzHook`] **之后**（先验权限，再验新鲜度）——权限拒绝
/// 比新鲜度陈旧更优先短路，避免向未授权主体泄露新鲜度状态。
pub struct FreshnessHook;

impl FreshnessHook {
    pub fn new() -> Self {
        Self
    }
}

impl Default for FreshnessHook {
    fn default() -> Self {
        Self::new()
    }
}

impl PksHook for FreshnessHook {
    fn name(&self) -> &'static str {
        "freshness"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        // 1. SM9 路径才有新鲜度快照；API Key/嵌入式无 task-local → 放行
        let Some(snapshot) = crate::auth::principal_context::current_auth() else {
            return GateAction::Continue;
        };
        // 2. 操作敏感度分级；非用户写（Checkpoint/事务控制）不约束
        let Some(sensitivity) = map_wal_op_to_sensitivity(&ctx.op_type) else {
            return GateAction::Continue;
        };
        // 3. 纯本地窗口计算（不查 SessionStore，读 task-local 快照）
        let now = freshness_now_secs();
        match snapshot.check(sensitivity, now) {
            session::FreshnessResult::Fresh => GateAction::Continue,
            session::FreshnessResult::Expired => {
                // 理论不可达：会话 TTL 在 issue/get 时已校验；防御性短路
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    pks_common::i18n::msg(
                        "session expired, please re-authenticate with SM9 (session={0})",
                        &[&snapshot.session_id],
                    ),
                )))
            }
            session::FreshnessResult::Stale { since_auth, window } => {
                tracing::info!(
                    principal = ?ctx.principal.as_ref().map(|p| p.id.as_str()),
                    op = ?ctx.op_type,
                    sensitivity = ?sensitivity,
                    since_auth,
                    window,
                    session = %snapshot.session_id,
                    "{}",
                    pks_common::i18n::msg(
                        "freshness gate: sensitive operation exceeds the window since last full signature verification; re-signature required",
                        &[],
                    )
                );
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    pks_common::i18n::msg(
                        "operation {0} requires a more recent SM9 signature (last {1}s ago > window {2}s); re-sign to refresh the session",
                        &[
                            &format!("{:?}", ctx.op_type),
                            &since_auth.to_string(),
                            &window.to_string(),
                        ],
                    ),
                )))
            }
        }
    }
}

// ── 意图防线钩子（before_gate，v1.6 plan37 S5）────────────────────────

/// 意图防线钩子：enforce 档表的写操作必须携带「意图放行戳」（task-local，
/// 由 dispatch 侧意图闸门通过后盖章），缺戳即拦——防 SQL 直写路径绕过
/// DSQP 意图闸门对 enforce 表的治理。
///
/// # 行为
///
/// - **非写操作**（`is_write_wal_op` = false）→ `Continue`（只读零约束）。
/// - **表无策略 / observe 档** → `Continue`（防线只针对 enforce 档）。
/// - **enforce 档 + 持戳**（`intent_gate_passed`）→ `Continue`（主闸门已放行）。
/// - **enforce 档 + 缺戳** → `ShortCircuit(PermissionDenied)`（fail-closed）。
///
/// # 挂载顺序
///
/// 挂在 [`AuthzHook`]/[`FreshnessHook`] 之后：先过权限/新鲜度，再验意图戳。
/// 顺序不敏感（各查各的），但放后面能让权限拒绝优先于意图拒绝暴露。
pub struct IntentDefenseHook {
    /// 策略仓（与 executor 侧 IntentPolicyStore 同源——读 `__pks_intent_policy`）。
    policy_store: pks_executor::intent_gate::IntentPolicyStore,
}

impl IntentDefenseHook {
    pub fn new(storage: Arc<dyn crate::storage::pks_backend::StorageBackend>) -> Self {
        Self {
            policy_store: pks_executor::intent_gate::IntentPolicyStore::new(storage),
        }
    }
}

/// 写操作判定（HookCtx.op_type 维度；与 AuthzHook 的写集对齐）。
fn is_write_wal_op(op: &crate::storage::wal::WalOpType) -> bool {
    use crate::storage::wal::WalOpType;
    matches!(
        op,
        WalOpType::Insert
            | WalOpType::Update
            | WalOpType::Delete
            | WalOpType::CreateTable
            | WalOpType::DropTable
    )
}

impl PksHook for IntentDefenseHook {
    fn name(&self) -> &'static str {
        "intent_defense"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        // 1. 只看写操作
        if !is_write_wal_op(&ctx.op_type) {
            return GateAction::Continue;
        }
        // 2. 查表策略（无策略/observe = 不归本防线管）
        let policy = match self.policy_store.get(&ctx.table) {
            Ok(Some(p)) => p,
            _ => return GateAction::Continue,
        };
        if policy.governance_mode != pks_executor::intent_gate::GovernanceMode::Enforce {
            return GateAction::Continue;
        }
        // 3. enforce 档：验放行戳（主闸门通过后同栈盖章）
        if pks_executor::intent_gate::intent_gate_passed() {
            return GateAction::Continue;
        }
        // 4. 缺戳拦截（fail-closed）——SQL 直写/内部写入绕过 dispatch 闸的场景
        tracing::warn!(
            table = %ctx.table,
            op = ?ctx.op_type,
            principal = ?ctx.principal.as_ref().map(|p| p.id.as_str()),
            "{}",
            pks_common::i18n::msg(
                "intent defense: enforce-mode table write lacks the intent pass stamp (bypassing the DSQP intent gate); blocked",
                &[],
            )
        );
        GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
            "intent defense: table '{}' is under enforce-mode intent governance; \
             writes must go through the DSQP intent gate (declare meta.why and \
             confirm), direct writes are denied",
            ctx.table
        ))))
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::hooks::adapters::tests::StorageGetMock;
    use crate::storage::pks_backend::types::SmallStr;
    use crate::storage::pks_backend::{CompactValue, Row};
    use crate::storage::wal::WalOpType;
    use pks_executor::intent_gate::{stamp_intent_pass, GovernanceMode};

    /// 造 `__pks_intent_policy` 策略行（policy 列走 String 形态 JSON——
    /// V3 往返兼容解析分支同被驱动）。
    fn policy_row(table: &str, mode: GovernanceMode) -> Row {
        let mode_str = match mode {
            GovernanceMode::Enforce => "enforce",
            GovernanceMode::Observe => "observe",
        };
        let policy = serde_json::json!({
            "intent_labels": ["cleanup"],
            "governance_mode": mode_str,
        });
        let fields: Arc<Vec<String>> =
            Arc::new(vec!["table_name".into(), "policy".into()]);
        Row::with_shared_fields(
            1,
            fields,
            vec![
                CompactValue::SmallStr(SmallStr::new(table).unwrap()),
                CompactValue::String(policy.to_string()),
            ]
            .into(),
        )
    }

    fn hook_with(scan_rows: Vec<Row>) -> IntentDefenseHook {
        IntentDefenseHook::new(Arc::new(StorageGetMock {
            rows: std::collections::HashMap::new(),
            fail_get: false,
            scan_rows,
        }))
    }

    /// 五臂矩阵：非写零约束 / 无策略放行 / observe 放行 / enforce 缺戳拒 /
    /// enforce 持戳放行（task-local RAII 盖章）。
    #[test]
    fn intent_defense_five_arms() {
        assert_eq!(IntentDefenseHook::new(StorageGetMock::empty()).name(), "intent_defense");

        // 1. 非写操作（Checkpoint）→ Continue，不查策略
        let hook = hook_with(vec![policy_row(
            "orders",
            GovernanceMode::Enforce,
        )]);
        assert!(matches!(
            hook.before_gate(&HookCtx::request(WalOpType::Checkpoint, "orders", 1)),
            GateAction::Continue
        ));

        // 2. 表无策略 → Continue（D8：无策略 = observe 语义，防线不管）
        let hook = hook_with(vec![]);
        assert!(matches!(
            hook.before_gate(&HookCtx::request(WalOpType::Delete, "plain", 1)),
            GateAction::Continue
        ));

        // 3. observe 档 → Continue（防线只针对 enforce）
        let hook = hook_with(vec![policy_row("orders", GovernanceMode::Observe)]);
        assert!(matches!(
            hook.before_gate(&HookCtx::request(WalOpType::Delete, "orders", 1)),
            GateAction::Continue
        ));

        // 4. enforce 档 + 缺戳 → 拒（fail-closed，文案含表名）
        let hook = hook_with(vec![policy_row("orders", GovernanceMode::Enforce)]);
        match hook.before_gate(&HookCtx::request(WalOpType::Delete, "orders", 1)) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("intent defense"), "{msg}");
                assert!(msg.contains("orders"), "{msg}");
            }
            other => panic!("enforce 缺戳应拒，got {other:?}"),
        }

        // 5. enforce 档 + 持戳（主闸门盖章 RAII）→ Continue
        let hook = hook_with(vec![policy_row("orders", GovernanceMode::Enforce)]);
        let _guard = stamp_intent_pass();
        assert!(matches!(
            hook.before_gate(&HookCtx::request(WalOpType::Delete, "orders", 1)),
            GateAction::Continue
        ));
    }
}
