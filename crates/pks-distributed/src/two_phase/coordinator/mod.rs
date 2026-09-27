//! 两阶段协调器域（coordinator.rs 目录化 1:1 下沉）。

use super::{CommitLog, TwoPhaseState, TxnOp, Vote};
use crate::distributed::remote_backend::NodeRpcClient;
use crate::distributed::shard_router::{ShardId, ShardRouter};
use crate::distributed::types::NodeId;
use crate::error::{PksError, PksResult};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 2PC 协调器对存储后端的抽象接口
///
/// 通过此 trait 调用参与者的 Prepare / Commit / Rollback 阶段。
pub trait RemoteBackendHandle: Send + Sync {
    /// 准备阶段：验证操作可行性 + 加写锁 + 写 undo log
    fn prepare_commit(&self, txn_id: &str, ops: &[TxnOp]) -> PksResult<bool>;

    /// 提交阶段：释放写锁 + 清 undo log + 使修改可见
    fn commit(&self, txn_id: &str) -> PksResult<()>;

    /// 中止阶段：回滚修改 + 释放写锁
    fn rollback(&self, txn_id: &str) -> PksResult<()>;
}

// ────────────────────────────────────────────────────────────────────────────────
// 2PC 协调器
// ────────────────────────────────────────────────────────────────────────────────

/// 跨分片两阶段提交协调器
///
/// ## 设计
///
/// - 持有 `NodeRpcClient` 直接与各分片 Leader 通信
/// - 本节点参与的 shard → 直接调用本地 backend
/// - 远程 shard → 通过 RPC 转发
/// - Commit Log 持久化Prepare/Decision，支持崩溃恢复
///
/// ## 使用方式
///
/// ```rust
/// let coordinator = TwoPhaseCoordinator::new(
///     Arc::new(commit_log),
///     Arc::new(shard_router),
///     local_id,
///     Arc::new(rpc_client),
///     Arc::new(local_backend),  // 实现 RemoteBackendHandle
/// );
///
/// if !coordinator.needs_two_phase(&ops).unwrap_or(true) {
///     // 单分片短路
/// } else {
///     coordinator.execute(&txn_id, ops)?;
/// }
/// ```
pub struct TwoPhaseCoordinator {
    commit_log: Arc<CommitLog>,
    pub(super) shard_router: Arc<ShardRouter>,
    local_id: NodeId,
    rpc: Arc<dyn NodeRpcClient>,
    local_backend: Arc<dyn RemoteBackendHandle>,
    /// CR-2026-09-06-#2：加时间戳支撑超时清理。
    /// 原实现 HashMap<String, TwoPhaseState> 永不删除 → 长进程 in_flight 无界增长。
    in_flight: RwLock<HashMap<String, (Instant, TwoPhaseState)>>,
    /// Prepare 阶段缓存的 ops_by_shard（供 commit/rollback 复用）
    /// CR-2026-09-06-#2：同样带时间戳，evict 时一并清。
    ops_cache: RwLock<HashMap<String, (Instant, HashMap<ShardId, Vec<TxnOp>>)>>,
}


mod lifecycle;
mod protocol;

pub use lifecycle::*;
pub use protocol::*;
