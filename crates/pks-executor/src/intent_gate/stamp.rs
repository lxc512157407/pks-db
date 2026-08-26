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

use std::cell::{Cell, RefCell};

thread_local! {
    static INTENT_PASS_FLAG: Cell<bool> = const { Cell::new(false) };
    // S4 审计扩展：闸门 L1 判定结果（matched|observed）随放行戳同栈传递，
    // 供审计 extend 的 intent_match_result 字段读取。与 INTENT_PASS_FLAG
    // 同生命周期（盖章时写入、guard drop 时清除），跨请求零残留。
    static INTENT_MATCH_RESULT: RefCell<Option<&'static str>> = const { RefCell::new(None) };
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
        INTENT_MATCH_RESULT.with(|s| *s.borrow_mut() = None);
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

/// S4：check_intent_gate Pass 分支记录 L1 判定（matched|observed）。
/// 与放行戳分离：非闸门操作的 Pass 无戳但同栈读取（take）后自然清空。
pub fn record_gate_match(m: &'static str) {
    INTENT_MATCH_RESULT.with(|s| *s.borrow_mut() = Some(m));
}

/// S4：取出 L1 判定（take 语义防残留；None = 非闸门操作或未记录）。
pub fn take_gate_match() -> Option<&'static str> {
    INTENT_MATCH_RESULT.with(|s| s.borrow_mut().take())
}

/// 当前调用栈的意图 L1 判定结果（非 take 语义；无戳 = None）。
pub fn intent_match_result() -> Option<&'static str> {
    INTENT_MATCH_RESULT.with(|s| *s.borrow())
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
            record_gate_match("matched");
            let _g = stamp_intent_pass();
            assert!(intent_gate_passed(), "guard 存续期应为 true");
            assert_eq!(intent_match_result(), Some("matched"));
        }
        assert!(!intent_gate_passed(), "guard drop 后应清除");
        assert_eq!(take_gate_match(), None, "match_result 应已被取走或清除");
    }

    #[test]
    fn stamp_not_leaky_across_nested_absence() {
        record_gate_match("observed");
        let _g = stamp_intent_pass();
        // 模拟嵌套读戳：同栈内恒 true
        assert!(intent_gate_passed());
        assert_eq!(take_gate_match(), Some("observed"));
        // take 语义：取走后为空
        assert_eq!(take_gate_match(), None);
    }
}
