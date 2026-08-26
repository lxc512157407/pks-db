//! 意图放行戳（intent pass stamp）—— plan37 S2（DSQP v1.6 §10.3.16）。
//!
//! # 解决的问题
//!
//! 意图闸门（`IntentGate::check`）通过后，下游执行器还需要知道
//! "这个毁灭性动作已被闸门放行"，用于解除执行器内部对无确认通道的
//! 一刀切拒绝（如 delete 空 filters 的 EXEC-001 防线）。
//!
//! # 机制
//!
//! 闸门 Pass（首发直过或确认重放消费成功）后，`execute_dispatch` 在
//! **同一调用栈**盖章（`stamp_intent_pass`）；`execute_delete` 等收尾
//! 执行器读戳（`intent_gate_passed`）决定是否放行。栈结束戳自然失效
//! （RAII guard 清除），跨请求不可复用。
//!
//! # 为什么 thread_local 而非 task_local
//!
//! execute → execute_dispatch → route_operation → execute_delete 是
//! 同步直调链（无 .await 切线程）；thread_local 生命周期 = 本次 execute
//! 调用栈，天然防跨请求残留。若未来出现异步切栈路径，需随
//! principal_ctx 的 task_local 惯例迁移（S5 IntentDefenseHook 复用本戳时
//! 同步评估）。
//!
//! # 防伪
//!
//! 戳只由 `check_intent_gate`（dispatch 内唯一闸门调用点）盖章；
//! 客户端请求字段无法触达本 thread_local。S5 IntentDefenseHook
//! 将把"缺戳的 enforce 表写入"作为第二道防线拦截。

use std::cell::Cell;

thread_local! {
    static INTENT_PASS_FLAG: Cell<bool> = const { Cell::new(false) };
}

/// 放行戳 guard：`execute_dispatch` 闸门通过后创建，栈结束自动清戳。
pub struct IntentPassGuard;

impl IntentPassGuard {
    /// 盖章并返回 guard（drop 时清戳）。
    pub(crate) fn new() -> Self {
        INTENT_PASS_FLAG.with(|s| s.set(true));
        IntentPassGuard
    }
}

impl Drop for IntentPassGuard {
    fn drop(&mut self) {
        INTENT_PASS_FLAG.with(|s| s.set(false));
    }
}

/// 当前调用栈是否持有意图闸门放行戳。
pub fn intent_gate_passed() -> bool {
    INTENT_PASS_FLAG.with(|s| s.get())
}

/// 供 dispatch 盖章的外部入口（同模块内 `IntentPassGuard::new` 的公开别名）。
pub fn stamp_intent_pass() -> IntentPassGuard {
    IntentPassGuard::new()
}

/// 戳名常量（审计/日志标识用）。
pub const INTENT_PASS_STAMP: &str = "__pks_intent_pass";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_set_and_cleared_by_guard() {
        assert!(!intent_gate_passed(), "无 guard 时应为 false");
        {
            let _g = stamp_intent_pass();
            assert!(intent_gate_passed(), "guard 存续期应为 true");
        }
        assert!(!intent_gate_passed(), "guard drop 后应清除");
    }

    #[test]
    fn stamp_not_leaky_across_nested_absence() {
        let _g = stamp_intent_pass();
        // 模拟嵌套读戳：同栈内恒 true
        assert!(intent_gate_passed());
    }
}
