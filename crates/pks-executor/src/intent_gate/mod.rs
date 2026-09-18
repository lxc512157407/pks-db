//! 意图闸门（DSQP v1.6 §10.3.16，plan37 S1）。
//!
//! 横切判定组件而非主路径逻辑：dispatch 组装 [`gate::GateRequest`] 后
//! 调 [`gate::IntentGate::check`]，主路径零 import 具体策略/审批实现
//! （架构 §3.6 插件优先 PR-check 答复——响应态 payload 无法走 before_gate，
//! 防线另由 S5 IntentDefenseHook 承担）。
//!
//! - [`policy`]：`__pks_intent_policy` 系统表 + 策略仓（缓存 + 回源）
//! - [`tokens`]：ConfirmTokenRegistry（指纹含 why / 原子 TAS / 主体作用域 / TTL）
//! - [`approval`]：L3 审批双档（record-only / verify trait）
//! - [`impact`]：L2 影响摘要 + TOCTOU 复核判定
//! - [`gate`]：三层编排器
//! - [`stamp`]：意图放行戳（闸门通过后盖章；下游执行器据此放行毁灭性收尾动作）

pub mod approval;
pub mod gate;
pub mod impact;
pub mod policy;
pub mod stamp;
pub mod tokens;

pub use gate::{current_subject, GateOutcome, GateRequest, IntentGate};
pub use policy::{
    ensure_intent_policy_table, intent_policy_entity_def, GovernanceMode, IntentPolicy,
    IntentPolicyStore, SYS_INTENT_POLICY,
};
pub use stamp::{
    intent_gate_passed, intent_match_result, stamp_intent_pass, IntentPassGuard, INTENT_PASS_STAMP,
};
pub use tokens::{operation_fingerprint, ConfirmTokenRegistry};

// plan41.1 P0 批次F：RecordOnly 档 / 工单 admin 面 / 指纹与规范化纯函数
#[cfg(test)]
#[path = "intent_gate_cov_tests.rs"]
mod intent_gate_cov_tests;
