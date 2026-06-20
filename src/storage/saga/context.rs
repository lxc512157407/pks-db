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
