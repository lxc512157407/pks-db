//! Snapshot 生命周期管理
//!
//! 遵循 [plans/分布式.md Phase 1b §8](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 快照触发时机
//!
//! 1. **日志压缩**：当日志长度超过阈值时，创建快照并截断旧日志
//! 2. **新节点加入**：当 Follower 的 `next_index` < 快照 `last_included_index` 时，
//!    Leader 发送 InstallSnapshot 而非 AppendEntries
//!
//! ## 快照流程
//!
//! ```text
//! Leader:
//!   1. state_machine.create_snapshot() → Snapshot { data, last_included_index }
//!   2. transport.install_snapshot(follower, Snapshot) → Response
//!   3. 截断 [1, last_included_index] 的日志（释放空间）
//!
//! Follower:
//!   1. handle_install_snapshot(request)
//!   2. state_machine.restore_snapshot(snapshot) → 全表重建
//!   3. commit_index = last_included_index
//! ```

use std::sync::Arc;

use crate::distributed::replication::ReplicationCoordinator;
use crate::distributed::transport::InstallSnapshotRequest;
use crate::distributed::types::NodeId;
use crate::error::PksResult;

/// 快照管理器
///
/// 封装快照创建、传输、恢复的全生命周期。
pub struct SnapshotManager {
    coordinator: Arc<ReplicationCoordinator>,
    /// 日志压缩阈值（当日志长度超过此值时触发快照）
    compaction_threshold: u64,
}

impl SnapshotManager {
    pub fn new(coordinator: Arc<ReplicationCoordinator>, threshold: u64) -> Self {
        Self {
            coordinator,
            compaction_threshold: threshold,
        }
    }

    /// 默认阈值：10000 条日志
    pub fn default_threshold() -> u64 {
        10_000
    }

    /// 检查是否需要触发快照
    ///
    /// CR-2026-09-08-P8：判定依据改为"快照边界之后的日志量"
    /// （next_log_index - last_included_index）。原公式 next-commit 算的是
    /// 未提交积压——稳态下全部 Majority 提交后恒为 0，自动压缩永不触发，
    /// raft_log 无界增长（正是 background 压缩线程要防的问题）。
    pub fn should_compact(&self) -> bool {
        let stats = self.coordinator.stats();
        let log_since_snapshot =
            stats.next_log_index.saturating_sub(stats.last_included_index);
        log_since_snapshot >= self.compaction_threshold
    }

    /// CR-2026-09-06-#3：暴露阈值与 Leader 判定，供 runtime 层为多 shard
    /// 构建独立 SnapshotManager（与 builder 同一配置来源）并做 per-shard
    /// Leader 检查（原循环直接用外部 coordinator.is_leader()）。
    pub fn compaction_threshold(&self) -> u64 {
        self.compaction_threshold
    }

    pub fn is_leader(&self) -> bool {
        self.coordinator.is_leader()
    }

    /// Leader 创建快照并推送到所有 Follower
    ///
    /// 返回成功推送的 Follower 数量。
    pub fn create_and_push(&self) -> PksResult<usize> {
        // 1. 创建快照
        let snapshot = self.coordinator.create_snapshot()?;
        tracing::info!(
            index = snapshot.last_included_index,
            bytes = snapshot.data.len(),
            "leader snapshot created"
        );

        // 2. 推送到所有 Follower
        let stats = self.coordinator.stats();
        let mut pushed = 0;

        for (peer_id, &match_idx) in &stats.match_index {
            // 如果 Follower 的 match_index < 快照的 last_included_index，
            // 说明 Follower 落后太多，需要 InstallSnapshot
            if match_idx < snapshot.last_included_index {
                let request = InstallSnapshotRequest {
                    shard_id: self.coordinator.shard_id().0,
                    term: stats.current_term,
                    leader_id: self.coordinator.known_leader().unwrap_or(NodeId::new(0)),
                    last_included_index: snapshot.last_included_index,
                    last_included_term: snapshot.last_included_term,
                    data: snapshot.data.clone(),
                    done: true,
                };

                match self.coordinator.install_snapshot_to_peer(*peer_id, request) {
                    Ok(resp) if resp.install_ok => {
                        pushed += 1;
                        tracing::info!(
                            peer = %peer_id,
                            index = snapshot.last_included_index,
                            "snapshot pushed to follower"
                        );
                    }
                    // CR-2026-09-06-#4：Follower 收到快照但恢复失败——不计入成功，
                    // 由下轮 compaction 检查重推（match_index 未推进会持续触发）。
                    Ok(_) => {
                        tracing::warn!(
                            peer = %peer_id,
                            index = snapshot.last_included_index,
                            "follower restore after snapshot failed (install_ok=false); repushing next round"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(peer = %peer_id, error = %e, "snapshot push failed");
                    }
                }
            }
        }

        Ok(pushed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::TestStorage;
    use crate::distributed::hlc::HlcClock;
    use crate::distributed::state_machine::PksDbStateMachine;
    use crate::distributed::transport::{PassthroughTransport, ReplicationTransport};
    use crate::distributed::types::ClusterConfig;
    use crate::storage::pks_backend::StorageBackend;

    fn make_snapshot_manager() -> SnapshotManager {
        let config = ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let storage: Arc<dyn StorageBackend> = Arc::new(TestStorage::new());
        let sm = Arc::new(PksDbStateMachine::new(storage));
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let coordinator = Arc::new(ReplicationCoordinator::new(config, transport, sm, hlc));
        SnapshotManager::new(coordinator, 100)
    }

    #[test]
    fn snapshot_manager_creation() {
        let mgr = make_snapshot_manager();
        assert_eq!(mgr.compaction_threshold, 100);
    }

    #[test]
    fn snapshot_should_compact_initially_false() {
        let mgr = make_snapshot_manager();
        // 单节点初始状态：commit_index=0, next_log_index=0 → log_len=0 < threshold
        assert!(!mgr.should_compact());
    }

    #[test]
    fn snapshot_create_on_single_node() {
        let mgr = make_snapshot_manager();
        // 单节点模式下 create_and_push 应成功（无 Follower 需要推送）
        let pushed = mgr.create_and_push().unwrap();
        assert_eq!(pushed, 0); // 单节点无 peer
    }
}
