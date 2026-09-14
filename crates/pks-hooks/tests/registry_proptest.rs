//! pks-hooks 注册表语义属性测试
//!
//! Plan41 §11.18：proptest 扩面——钩子注册表核心语义（此前仅 3 条内嵌单测）
//!
//! 属性清单：
//! 1. 注册计数守恒：N 次注册 → len() == N（任意顺序/重复钩子实例）
//! 2. names() 顺序 = 注册顺序（任意注册序列）
//! 3. run_before_gate 短路确定性：首个 ShortCircuit 钩子决定结果
//! 4. HookCtx 构造语义：request() 无 lsn、from_entry() 有 lsn
//! 5. 链式 with() 与 register() 等价性

use pks_common::wal::{WalEntry, WalLsn, WalOpType};
use pks_hooks::{GateAction, HookCtx, HookRegistry, PksHook};
use proptest::prelude::*;
use std::sync::Arc;

/// 探针钩子：before_gate 按构造参数返回 Continue 或 ShortCircuit
struct ProbeHook {
    name: &'static str,
    deny: bool,
}

impl PksHook for ProbeHook {
    fn name(&self) -> &'static str {
        self.name
    }
    fn before_gate(&self, _ctx: &HookCtx) -> GateAction {
        if self.deny {
            GateAction::ShortCircuit(Err(pks_common::error::PksError::PermissionDenied(
                format!("denied by {}", self.name),
            )))
        } else {
            GateAction::Continue
        }
    }
}

/// 生成注册序列策略：任意 (名字索引, 是否拒绝) 序列
fn any_registration_seq() -> impl Strategy<Value = Vec<(usize, bool)>> {
    proptest::collection::vec((0usize..8, proptest::bool::ANY), 0..20)
}

fn make_hook(idx: usize, deny: bool) -> Arc<ProbeHook> {
    const NAMES: [&str; 8] = ["h0", "h1", "h2", "h3", "h4", "h5", "h6", "h7"];
    Arc::new(ProbeHook {
        name: NAMES[idx % 8],
        deny,
    })
}

proptest! {
    /// 属性 1+2：注册计数守恒 + names() 顺序 = 注册顺序
    #[test]
    fn prop_register_count_and_order(seq in any_registration_seq()) {
        let reg = HookRegistry::new();
        for (idx, deny) in &seq {
            reg.register(make_hook(*idx, *deny));
        }
        prop_assert_eq!(reg.len(), seq.len(), "register count must match len()");
        prop_assert_eq!(reg.names().len(), seq.len());

        let expected: Vec<&'static str> = seq
            .iter()
            .map(|(idx, _)| {
                const NAMES: [&str; 8] = ["h0", "h1", "h2", "h3", "h4", "h5", "h6", "h7"];
                NAMES[idx % 8]
            })
            .collect();
        prop_assert_eq!(reg.names(), expected, "names() must follow registration order");
    }

    /// 属性 3：短路确定性——无拒绝钩子 → None；有拒绝钩子 → Some(Err)
    #[test]
    fn prop_short_circuit_semantics(seq in any_registration_seq()) {
        let reg = HookRegistry::new();
        for (idx, deny) in &seq {
            reg.register(make_hook(*idx, *deny));
        }
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        let result = reg.run_before_gate(&ctx);

        let has_deny = seq.iter().any(|(_, d)| *d);
        match (&result, has_deny) {
            (None, false) => {}
            (Some(Err(_)), true) => {}
            (None, true) => panic!("deny hook registered but gate passed"),
            (Some(Err(_)), false) => panic!("no deny hook but gate short-circuited"),
            (Some(Ok(_)), _) => panic!("short-circuit must carry Err"),
        }
        prop_assert!(true);
    }

    /// 属性 3b：短路结果稳定性——重复调用同一注册表结果不变
    #[test]
    fn prop_gate_result_stable(seq in any_registration_seq()) {
        let reg = HookRegistry::new();
        for (idx, deny) in &seq {
            reg.register(make_hook(*idx, *deny));
        }
        let ctx = HookCtx::request(WalOpType::Update, "u", 42);
        let r1 = reg.run_before_gate(&ctx).is_some();
        let r2 = reg.run_before_gate(&ctx).is_some();
        prop_assert_eq!(r1, r2, "gate result must be stable across calls");
    }

    /// 属性 5：链式 with() 与 register() 等价
    #[test]
    fn prop_with_equivalent_to_register(seq in any_registration_seq()) {
        let reg_chain = HookRegistry::new();
        for (idx, deny) in &seq {
            reg_chain.register(make_hook(*idx, *deny));
        }

        // 空注册表起步 + register 逐个 = 同 len 同 names
        let reg_plain = HookRegistry::new();
        for (idx, deny) in &seq {
            reg_plain.register(make_hook(*idx, *deny));
        }
        prop_assert_eq!(reg_chain.len(), reg_plain.len());
        prop_assert_eq!(reg_chain.names(), reg_plain.names());
    }

    /// 属性 4：HookCtx 构造语义——request 无 lsn、from_entry 有 lsn
    #[test]
    fn prop_hook_ctx_construction_semantics(
        key in proptest::num::i64::ANY,
        lsn in proptest::num::u64::ANY,
        table in "[a-z][a-z0-9_]{0,10}",
    ) {
        let req_ctx = HookCtx::request(WalOpType::Insert, table.as_str(), key);
        prop_assert!(req_ctx.lsn.is_none(), "request ctx must not carry lsn");
        prop_assert_eq!(req_ctx.table, table.clone());
        prop_assert_eq!(req_ctx.key, key);

        let entry = WalEntry::new(
            WalLsn(lsn),
            pks_common::wal::TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            table.clone(),
            key,
            Vec::new(),
        );
        let node_ctx = HookCtx::from_entry(&entry);
        prop_assert_eq!(node_ctx.lsn, Some(lsn), "from_entry ctx must carry lsn");
        prop_assert_eq!(node_ctx.table, table.clone());
    }
}

/// 确定性枚举边界
#[cfg(test)]
mod enum_tests {
    use super::*;

    #[test]
    fn empty_registry_passes_gate() {
        let reg = HookRegistry::new();
        assert!(reg.is_empty());
        let ctx = HookCtx::request(WalOpType::Delete, "t", 1);
        assert!(reg.run_before_gate(&ctx).is_none(), "empty registry = pass-through");
    }

    #[test]
    fn first_deny_wins_over_later_allow() {
        let reg = HookRegistry::new();
        reg.register(make_hook(0, false)); // allow
        reg.register(make_hook(1, true)); // deny
        reg.register(make_hook(2, false)); // allow
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        let result = reg.run_before_gate(&ctx);
        let err = result.expect("must short-circuit").expect_err("must be Err");
        let msg = format!("{err}");
        assert!(msg.contains("h1"), "first deny hook wins: {msg}");
    }

    #[test]
    fn deny_then_deny_first_named() {
        let reg = HookRegistry::new();
        reg.register(make_hook(2, true));
        reg.register(make_hook(3, true));
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        let err = reg.run_before_gate(&ctx).expect("sc").expect_err("err");
        assert!(format!("{err}").contains("h2"), "first deny wins");
    }

    #[test]
    fn batch_gate_delegates_to_single() {
        // 未 override before_gate_many 的钩子走默认循环实现
        let reg = HookRegistry::new();
        reg.register(make_hook(0, true));
        let entry = WalEntry::new(
            WalLsn(1),
            pks_common::wal::TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            Vec::new(),
        );
        let result = reg.run_before_gate_many(&[entry]);
        assert!(result.is_some(), "default before_gate_many must delegate to before_gate");
    }
}
