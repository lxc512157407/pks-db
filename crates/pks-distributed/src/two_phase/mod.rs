//! 两阶段提交（2PC）——操作描述 / 投票 / 决策日志 / 协调器（原单文件 1188 行拆分）。

pub use coordinator::{RemoteBackendHandle, TwoPhaseCoordinator};
pub use types::{CommitLog, TwoPhaseState, TxnOp, TxnOpType, Vote};

mod coordinator;
mod types;

#[cfg(test)]
mod tests;
