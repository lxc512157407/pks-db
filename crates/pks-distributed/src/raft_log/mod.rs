//! Raft 日志持久化（完整 WalEntry 版）
//!
//! 遵循 [plans/分布式.md §3.3](file:///f:/datachain/pks-db/plans/分布式.md)：
//! > Raft Log = WAL。统一日志流，避免 Raft Log + GroupCommitWal 双写。
//!
//! ## 设计理念
//!
//! **单节点是分布式的特例**。无论 1 节点还是 N 节点，都走 Raft 日志：
//! - 单节点：Leader 写 raft_log.dat → fsync → 直接 commit（无网络复制）
//! - 多节点：Leader 写 raft_log.dat → fsync → 复制到 Followers → majority ACK → commit
//!
//! 这样从 1 节点扩展到 N 节点时，WAL 机制完全不变。
//!
//! ## 存储格式
//!
//! ### raft_log.dat（完整 Raft 日志）
//!
//! ```text
//! 每条记录：
//!   [index: u64 LE] [term: u64 LE] [entry_len: u32 LE] [WalEntry 序列化数据]
//! ```
//!
//! WalEntry 序列化格式：
//! ```text
//!   [lsn: u64] [txn_id: u64] [prev_lsn: u64] [op_type: u8]
//!   [table_len: u32] [table: utf8] [key: i64]
//!   [data_len: u32] [data: bytes] [checksum: u32]
//! ```
//!
//! ### raft_state.dat（Raft 状态）
//!
//! ```text
//!   [current_term: u64 LE] [voted_for: u64 LE] = 16 字节
//! ```
//!
//! ## 后台 fsync 线程
//!
//! 参考 GroupCommitWal 的设计：
//! - 业务线程：序列化 → 写 BufWriter → 发送到 channel（立即返回）
//! - 后台线程：攒批 → fsync → 通知业务线程
//!
//! AckLevel::Majority 时同步等待 fsync 完成；
//! AckLevel::LeaderOnly 时可不等待（后台异步 fsync）。

use crossbeam_channel::Sender;
use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::thread;
use std::time::Duration;

pub use state_store::RaftStateStore;

mod state_store;
#[cfg(test)]
mod state_store_tests;
mod store;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod config_tests;

/// WAL 同步写入超时（30s）
const RAFT_LOG_SYNC_TIMEOUT: Duration = Duration::from_secs(30);

/// 后台 fsync 攒批通道容量
const FSYNC_CHANNEL_CAPACITY: usize = 10000;

/// fsync 请求
struct FsyncRequest {
    /// 本次 fsync 覆盖的最后一条 entry 的 index
    last_index: u64,
    /// 完成通知（None = 异步 fsync，不需要通知）
    done_tx: Option<std::sync::mpsc::Sender<io::Result<()>>>,
}

/// Raft 日志存储配置（可热更新，便于 dashboard 调优）
#[derive(Debug, Clone)]
pub struct RaftLogConfig {
    /// 最大攒批数（达到此数量立即触发 fsync）
    pub max_batch_size: usize,
    /// 最大攒批等待时间（超过此时间强制 fsync）
    pub max_batch_wait: Duration,
    /// 攒批 fsync 字节阈值（对齐 eMMC 擦除块，默认 4KB）
    pub flush_bytes_threshold: usize,
    /// BufWriter 容量
    pub buffer_capacity: usize,
}

impl Default for RaftLogConfig {
    fn default() -> Self {
        Self {
            max_batch_size: 64,
            max_batch_wait: Duration::from_millis(1),
            // 4KB 对齐 eMMC 擦除块，避免 Read-Modify-Write 放大写放大
            flush_bytes_threshold: 4096,
            buffer_capacity: 64 * 1024,
        }
    }
}

impl RaftLogConfig {
    /// 高吞吐配置（适合批量导入场景）
    pub fn high_throughput() -> Self {
        Self {
            max_batch_size: 256,
            max_batch_wait: Duration::from_millis(2),
            flush_bytes_threshold: 16 * 1024,
            buffer_capacity: 256 * 1024,
        }
    }

    /// 低延迟配置（适合 OLTP 强一致场景）
    pub fn low_latency() -> Self {
        Self {
            max_batch_size: 1,
            max_batch_wait: Duration::from_micros(100),
            flush_bytes_threshold: 0, // 不按字节触发
            buffer_capacity: 4 * 1024,
        }
    }

    /// eMMC 嵌入式优化（4KB 对齐 + 短超时）
    pub fn embedded_emmc() -> Self {
        Self {
            max_batch_size: 128,
            max_batch_wait: Duration::from_millis(100),
            flush_bytes_threshold: 4096,
            buffer_capacity: 16 * 1024,
        }
    }
}

/// Raft 日志持久化存储
///
/// 存储完整的 RaftLogEntry（含 WalEntry 全部字段），
/// 支持后台 fsync 线程攒批刷盘。
pub struct RaftLogStore {
    /// 日志文件（BufWriter 缓冲写入）
    file: BufWriter<File>,
    /// 日志文件路径
    path: PathBuf,
    /// 日志目录（用于持久化 raft_snapshot_meta.dat）
    dir: PathBuf,
    /// 下一条要写入的 index
    next_index: u64,
    /// 最大攒批数（达到此数量立即驱动 fsync 线程）
    max_batch_size: usize,
    /// 最大攒批等待时间（超过此时间强制 fsync）
    max_batch_wait: Duration,
    /// 攒批 fsync 字节阈值（对齐 eMMC 擦除块，默认 4KB）
    flush_bytes_threshold: usize,

    // ─── 后台 fsync 线程 ───
    /// fsync 请求通道
    fsync_tx: Sender<FsyncRequest>,
    /// 后台线程句柄
    handle: Option<thread::JoinHandle<()>>,
    /// 关闭标志
    shutdown: Arc<AtomicBool>,
    /// 已 fsync 到的最后一个 index（原子读取）
    synced_index: Arc<AtomicU64>,
    /// 🟠-3: index → term 映射（持久化 index 的 term 记录）。
    /// Follower 的 handle_append_entries 用此映射做 prevLogTerm 一致性检查，
    /// 防止日志分叉（不同 term 的冲突条目被错误接受）。
    term_for_index: parking_lot::Mutex<HashMap<u64, u64>>,
    /// P1-2: 快照包含的最后一条日志 index（此 index 及之前的日志已被截断）。
    /// term_for_index(i) 在 i <= last_included_index 时返回 last_included_term。
    /// 0 = 无快照。
    last_included_index: AtomicU64,
    /// P1-2: last_included_index 对应的 term。
    last_included_term: AtomicU64,
}
