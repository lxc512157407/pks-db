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
pub mod reader;
pub mod checkpoint;
pub mod recovery;
pub mod types;
pub mod wal_manager;

// 重新导出公共 API
pub use checkpoint::{decode_checkpoint, encode_checkpoint, CheckpointDirtyPage, CheckpointTxn};
pub use group_commit::GroupCommitWal;
pub use reader::WalReader;
pub use recovery::AriesRecovery;
pub use types::{WalConfig, WalEntry, WalOpType};
pub use wal_manager::WalTxnManager;
