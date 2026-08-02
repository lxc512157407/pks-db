//! 分布式后台任务
//!
//! 遵循 [plans/分布式.md Phase 1b](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! 两个核心循环：
//!
//! 1. **Election tick**（所有节点）— 每 50ms 检查 election timeout
//!    - Follower: 超时 → 发起选举
//!    - Candidate: 超时 → 新一轮选举
//!    - Leader: 无需操作
//!
//! 2. **Heartbeat**（仅 Leader）— 每 heartbeat_interval 发送
//!    - 空 AppendEntries 作为 heartbeat
//!    - 维持 Leader 地位，防止 Follower 发起选举

use std::sync::Arc;
use std::time::Duration;

use tokio::time::interval;

use super::election::ElectionManager;
use super::replication::ReplicationCoordinator;

/// 启动所有分布式后台任务
///
/// 在 tokio::spawn 中运行，永不返回。
pub async fn start_background_tasks(
    coordinator: Arc<ReplicationCoordinator>,
    election_manager: Arc<ElectionManager>,
    heartbeat_interval: Duration,
    tick_interval: Duration,
) {
    let heartbeat_task = tokio::spawn(heartbeat_loop(
        coordinator.clone(),
        heartbeat_interval,
    ));

    let election_task = tokio::spawn(election_tick_loop(
        election_manager.clone(),
        tick_interval,
    ));

    // 任一 task 退出则整体退出（不应发生）
    tokio::select! {
        res = heartbeat_task => {
            tracing::error!("heartbeat task 异常退出: {:?}", res);
        }
        res = election_task => {
            tracing::error!("election tick task 异常退出: {:?}", res);
        }
    }
}

/// Heartbeat 循环
///
/// 仅 Leader 发送心跳。每个间隔发送一次 AppendEntries(entries=[])。
async fn heartbeat_loop(
    coordinator: Arc<ReplicationCoordinator>,
    interval_duration: Duration,
) {
    let mut tick = interval(interval_duration);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tick.tick().await;

        // 只有 Leader 发送 heartbeat
        let stats = coordinator.stats();
        if !stats.role.is_leader() {
            continue;
        }

        match coordinator.send_heartbeat() {
            Ok(ack_count) => {
                tracing::trace!(
                    term = stats.current_term,
                    ack_count,
                    total = stats.match_index.len().saturating_add(1),
                    "heartbeat 发送成功"
                );
            }
            Err(e) => {
                tracing::warn!(error = %e, "heartbeat 发送失败");
            }
        }
    }
}

/// 选举 tick 循环
///
/// 每 tick_interval 调用 ElectionManager::tick()。
/// - Follower: 检查 election timeout 是否过期
/// - Candidate: 检查选举是否超时
/// - Leader: 无需操作
async fn election_tick_loop(
    election_manager: Arc<ElectionManager>,
    interval_duration: Duration,
) {
    let mut tick = interval(interval_duration);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tick.tick().await;

        let state = election_manager.tick();
        tracing::trace!(state = ?state, "election tick");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::hlc::HlcClock;
    use crate::distributed::replication::ReplicationCoordinator;
    use crate::distributed::state_machine::PksDbStateMachine;
    use crate::distributed::transport::{PassthroughTransport, ReplicationTransport};
    use crate::distributed::types::{ClusterConfig, NodeId};
    use crate::distributed::TestStorage;
    use crate::storage::pks_backend::StorageBackend;
    use std::sync::Arc;

    fn make_coordinator() -> (Arc<ReplicationCoordinator>, ClusterConfig) {
        let config = ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let storage: Arc<dyn StorageBackend> = Arc::new(TestStorage::new());
        let sm = Arc::new(PksDbStateMachine::new(storage));
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let coordinator = Arc::new(ReplicationCoordinator::new(config.clone(), transport, sm, hlc));
        (coordinator, config)
    }

    #[test]
    fn start_background_tasks_single_node() {
        let (coordinator, config) = make_coordinator();

        let election_manager = Arc::new(ElectionManager::new(
            coordinator.clone(),
            config.local_id,
            1,
            config.replication.election_timeout_min(),
            config.replication.election_timeout_max(),
        ));

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let bg = tokio::spawn(start_background_tasks(
                coordinator.clone(),
                election_manager.clone(),
                Duration::from_millis(50),
                Duration::from_millis(50),
            ));

            tokio::time::sleep(Duration::from_millis(200)).await;
            bg.abort();

            let stats = coordinator.stats();
            assert!(stats.role.is_leader(), "单节点应为 Leader");
        });
    }
}