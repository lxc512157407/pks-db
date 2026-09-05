//! 共享 WAL（Shared Write-Ahead Log）抽象层
//!
//! 遵循 [plans/分布式.md Phase 3](file:///f:/datachain/pks-db/plans/分布式.md) 存算分离设计。
//!
//! ## 设计动机
//!
//! Phase 1/2 中，每个节点独立持有 `GroupCommitWal`（本地 WAL 文件）。
//! Raft 复制将 WAL 条目广播到 Followers，每个 Follower 写自己的本地 WAL。
//! 这导致：
//! - 计算节点与存储耦合：节点宕机 = 本地 WAL 丢失风险
//! - 无法弹性扩缩容：新增计算节点需从 Leader 全量拉取日志
//! - 存储成本高：热数据与冷数据混在同一 SSD
//!
//! Phase 3 引入 `SharedWal` trait，将 WAL 接口抽象化：
//! - **LocalWal**：当前 `GroupCommitWal` 的直接包装（Phase 1/2 兼容）
//! - **PalfWal**：共享日志服务（Phase 3 新增），多个计算节点共用同一日志流
//!
//! ## 架构对比
//!
//! ```text
//! Phase 1/2（当前）:
//!   Client → Compute Node → Local GroupCommitWal → Local Storage
//!                         ↓ Raft
//!                     Follower Local WAL → Follower Storage
//!
//! Phase 3（目标）:
//!   Client → Stateless Compute Node → SharedWal Service → Shared Storage
//!                                     (PALF-like log)
//!   Compute Node 宕机 → 新节点从 SharedWal 恢复 → 零数据丢失
//!   扩缩容 → 新节点接入 SharedWal → 秒级就绪
//! ```
//!
//! ## 引用
//!
//! - OceanBase Bacchus (VLDB 2026): PALF (Paxos-backed Append-only Log File system)
//! - PolarDB PolarCXLMem (SIGMOD 2025): 共享内存池化
use std::path::PathBuf;
use std::sync::Arc;

use crate::distributed::types::AckLevel;
use crate::error::PksResult;
use crate::storage::wal::WalEntry;

pub use local::LocalSharedWal;
pub use palf::{PalfLogEntry, PalfWal};

mod local;
mod palf;

#[cfg(test)]
mod tests;

// ────────────────────────────────────────────────────────────────────────────────

/// 共享 WAL 抽象 trait
///
/// 将 WAL 的 core 操作抽象为 trait，支持本地实现（Phase 1/2）和远程共享实现（Phase 3）。
///
/// ## 设计约束
///
/// - **Object-safe**：支持 `Arc<dyn SharedWal>` 动态分发（RemoteShardBackend 等场景）
/// - **不暴露 fsync 语义**：上层不关心数据是否已落盘，只关心是否已持久化（多数派确认）
/// - **LSN 单调递增**：所有实现的 LSN 全局单调递增，恢复时从 last_lsn 继续
pub trait SharedWal: Send + Sync {
    /// 追加一批日志条目
    ///
    /// 返回每条 entry 对应的 LSN（与入参顺序一一对应）。
    ///
    /// `ack_level` 决定持久化语义：
    /// - `Majority`：等待多数派持久化确认（RPO = 0）
    /// - `Parallel`：本地持久化与网络复制并行（RPO = 0）
    /// - `LeaderOnly`：仅本地持久化（可能静默丢失）
    fn append(&self, entries: &[WalEntry], ack_level: AckLevel) -> PksResult<Vec<u64>>;

    /// 从指定 LSN 开始读取日志条目（含 start_lsn）
    ///
    /// 用于恢复/追赶场景。
    fn read_from(&self, start_lsn: u64) -> PksResult<Vec<WalEntry>>;

    /// 读取最后 N 条日志（用于快照生成前的日志截断）
    fn read_last(&self, n: usize) -> PksResult<Vec<WalEntry>>;

    /// 截断指定 LSN 之前的日志（日志压缩 / 快照后调用）
    fn truncate(&self, below_lsn: u64) -> PksResult<()>;

    /// 获取最后一条已持久化的 LSN
    fn last_lsn(&self) -> u64;

    /// 当前节点是否是日志的 Leader（用于 Leader 直写优化）
    fn is_leader(&self) -> bool;

    /// 获取 Leader 地址（用于客户端重定向）
    fn leader_addr(&self) -> Option<std::net::SocketAddr>;

    /// plan26 3.6：本地形态向下转型钩子（默认 None）。
    ///
    /// 仅 LocalSharedWal 覆写——供 admin 层触达底层 GroupCommitWal 做
    /// 攒批参数热调（GET/PUT /api/wal）。远程形态返回 None（无本地攒批）。
    fn as_local(&self) -> Option<&LocalSharedWal> {
        None
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// SharedWal 适配：LocalSharedWal → dyn SharedWal
// ────────────────────────────────────────────────────────────────────────────────

/// 将 `LocalSharedWal` 包装为 `Arc<dyn SharedWal>`（Phase 3 统一入口）
pub fn local_shared_wal(
    wal: Arc<crate::storage::wal::GroupCommitWal>,
    hook: Arc<dyn crate::distributed::wal_hook::WalReplicationHook>,
    default_ack: AckLevel,
    wal_path: PathBuf,
) -> Arc<dyn SharedWal> {
    Arc::new(LocalSharedWal::new(wal, hook, default_ack, wal_path))
}

/// 创建单节点模式的 `Arc<dyn SharedWal>`
pub fn single_node_shared_wal(
    wal: Arc<crate::storage::wal::GroupCommitWal>,
    wal_path: PathBuf,
) -> Arc<dyn SharedWal> {
    Arc::new(LocalSharedWal::single_node(wal, wal_path))
}
