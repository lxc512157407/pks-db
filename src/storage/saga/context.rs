//! Saga 事务上下文。
//!
//! 该对象承载单次 Saga 执行的隔离状态，避免执行器把运行期状态散落到全局变量。

use crate::protocol::DsqpResponse;
use std::collections::HashMap;

/// 单次事务/Saga 的隔离上下文。
#[derive(Debug, Default)]
pub struct TransactionContext {
    id: String,
    step_outputs: HashMap<String, DsqpResponse>,
}

impl TransactionContext {
    /// 创建新的事务上下文。
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            step_outputs: HashMap::new(),
        }
    }

    /// 返回上下文 ID。
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 记录步骤输出，供补偿和后续步骤读取。
    pub fn record_step_output(&mut self, step: impl Into<String>, response: DsqpResponse) {
        self.step_outputs.insert(step.into(), response);
    }

    /// 获取步骤输出。
    pub fn step_output(&self, step: &str) -> Option<&DsqpResponse> {
        self.step_outputs.get(step)
    }
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：TransactionContext 覆盖率测试
// ============================================================================

#[cfg(test)]
mod context_tests {
    use super::*;
    use crate::protocol::DsqpResponse;

    #[test]
    fn new_creates_with_id() {
        let ctx = TransactionContext::new("test-id");
        assert_eq!(ctx.id(), "test-id");
    }

    #[test]
    fn new_with_string() {
        let ctx = TransactionContext::new(String::from("my-id"));
        assert_eq!(ctx.id(), "my-id");
    }

    #[test]
    fn new_with_empty_id() {
        let ctx = TransactionContext::new("");
        assert_eq!(ctx.id(), "");
    }

    #[test]
    fn step_output_returns_none_for_missing() {
        let ctx = TransactionContext::new("test");
        assert!(ctx.step_output("nonexistent").is_none());
    }

    #[test]
    fn record_and_retrieve_step_output() {
        let mut ctx = TransactionContext::new("test");
        let resp = DsqpResponse::default();
        ctx.record_step_output("step1", resp);

        let output = ctx.step_output("step1");
        assert!(output.is_some());
    }

    #[test]
    fn record_multiple_steps() {
        let mut ctx = TransactionContext::new("test");
        ctx.record_step_output("step1", DsqpResponse::default());
        ctx.record_step_output("step2", DsqpResponse::default());
        ctx.record_step_output("step3", DsqpResponse::default());

        assert!(ctx.step_output("step1").is_some());
        assert!(ctx.step_output("step2").is_some());
        assert!(ctx.step_output("step3").is_some());
        assert!(ctx.step_output("step4").is_none());
    }

    #[test]
    fn record_overwrites_existing() {
        let mut ctx = TransactionContext::new("test");
        ctx.record_step_output("step1", DsqpResponse::default());
        ctx.record_step_output("step1", DsqpResponse::default());

        // 应该只有一个记录
        assert!(ctx.step_output("step1").is_some());
    }

    #[test]
    fn default_is_empty() {
        let ctx = TransactionContext::default();
        assert_eq!(ctx.id(), "");
        assert!(ctx.step_output("any").is_none());
    }

    #[test]
    fn debug_format() {
        let ctx = TransactionContext::new("test");
        let debug = format!("{:?}", ctx);
        assert!(debug.contains("TransactionContext"));
        assert!(debug.contains("test"));
    }

    // ==================== 不变量测试（铁律29阶段2）====================

    #[test]
    fn id_never_changes_after_creation() {
        let ctx = TransactionContext::new("fixed-id");
        // id 没有 setter，创建后不可变
        assert_eq!(ctx.id(), "fixed-id");
        assert_eq!(ctx.id(), "fixed-id"); // 多次读取一致
    }

    #[test]
    fn step_output_independent_of_id() {
        let mut ctx1 = TransactionContext::new("id1");
        let mut ctx2 = TransactionContext::new("id2");

        ctx1.record_step_output("step", DsqpResponse::default());
        assert!(ctx1.step_output("step").is_some());
        assert!(ctx2.step_output("step").is_none());
    }
}
