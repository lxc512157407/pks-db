//! WAL (Write-Ahead Log) with Group Commit
//!
//! 论文支撑：
//! - ARIES (Mohan et al., SIGMOD 1992): WAL 标准协议
//! - Group Commit (PostgreSQL): 攒批 fsync，减少 I/O 次数
//! - SLOG (VLDB 2019): 面向分布式数据库的高效 WAL
//!
//! 设计目标：写吞吐 8x 提升
//!
//! 原理：
//!   传统 WAL：每次写入 → fsync → 返回（1 次 fsync/写）
//!   Group Commit：攒 N 个写入 → 单次 fsync → 批量返回（1 次 fsync/N 写）
//!
//! 延迟 vs 吞吐权衡：
//!   - 单次写延迟：可能略增（等待攒批，max 1ms）
//!   - 写吞吐：提升 4-8x（fsync 是最贵的操作，~10ms/次 on SSD）
//!
//! 实现：
//!   使用 crossbeam channel 做无锁队列，后台线程批量 fsync

pub mod group_commit;
pub mod group_commit_batch;
pub mod group_commit_io;
#[cfg(test)]
mod group_commit_io_tests;
pub mod reader;
pub(crate) mod timer_resolution_guard;
pub mod types;

// plan41 W1 差距 1：loom 确定性仿真（WAL GroupCommit 窗口交错模型）
// 双分支模式：默认 cfg(test) 用 std 原语冒烟；--cfg loom 时 loom::model 枚举全交错
#[cfg(test)]
mod loom_model;
#[cfg(test)]
mod batch_window_model;

#[cfg(all(test, feature = "failpoints"))]
mod group_commit_failpoints_tests;

// plan41 §11.38：group_commit 家族突变杀手（LSN 续播/前置校验/热调哨兵/字节公式）
#[cfg(test)]
mod group_commit_mutation_tests;

// 重新导出公共 API
pub use group_commit::GroupCommitWal;
pub use group_commit_batch::BatchPolicy;
pub use reader::WalReader;
pub use types::{GlobalLsn, ObserveLsn, TxnId, WalConfig, WalEntry, WalLsn, WalOpType};
#[cfg(test)]
mod tests;
