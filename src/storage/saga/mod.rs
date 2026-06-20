//! Saga 跨表事务编排器
//!
//! 与传统 ACID 事务不同，Saga 采用"逐步补偿"策略：
//!   1. 顺序执行每个 Saga 步骤
//!   2. 如果某步失败，逆序执行已成功步骤的补偿操作
//!   3. 每个 Saga 步骤是一个普通的 DSQP 操作
//!   4. 每个补偿操作也是普通的 DSQP 操作（通常是 Delete 或恢复旧值）

pub mod context;
mod executor;
mod types;
pub use context::TransactionContext;
pub use executor::{SagaExecutor, SagaJournalEntry};
pub use types::{SagaResult, SagaStep, SagaStepResult};
