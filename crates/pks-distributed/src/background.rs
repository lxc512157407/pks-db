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
//!
//! ## 线程模型（2026-08-05 修正）
//!
//! 这些循环在**专用 std::thread** 中运行，而非 tokio task。原因：
//! - heartbeat 调用 `transport.append_entries`（`reqwest::blocking`），是同步阻塞 IO
//! - 放在 tokio worker 线程会阻塞 event loop，影响所有 async 任务
//! - `std::thread::sleep` + 同步 IO 是定时复制循环的正确模型，零调度开销
//!
//! 线程分工：
//! ```
//! tokio runtime (async)  → 入站：MCP HTTP server + RaftGrpcServer
//! std::thread (sync)     → 出站复制：heartbeat + election tick（本模块）
//! GroupCommitWal thread  → 后台 fsync（已有，不动）
//! ```

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::election::ElectionManager;
use super::replication::ReplicationCoordinator;

/// 后台线程停止标志。`start_background_tasks` 返回 `Arc<AtomicBool>`，
/// 调用方 `store(true)` 即可让 heartbeat + election 线程在下一次循环退出。
/// 测试中 Drop guard 会自动停止，防止永生线程泄漏导致资源耗尽。
pub type StopFlag = Arc<AtomicBool>;

/// 启动所有分布式后台任务（专用线程，立即返回）
///
/// 内部 spawn 两个专用 std::thread（heartbeat + election tick），各自循环直到
/// 返回的 `StopFlag` 被设为 true。调用方无需 await——这个方法立即返回，
/// 线程在后台运行。
pub fn start_background_tasks(
    coordinator: Arc<ReplicationCoordinator>,
    election_manager: Arc<ElectionManager>,
    heartbeat_interval: Duration,
    tick_interval: Duration,
) -> StopFlag {
    let stop = Arc::new(AtomicBool::new(false));

    let coord = coordinator.clone();
    let stop_hb = stop.clone();
    std::thread::Builder::new()
        .name("pks-heartbeat".into())
        .spawn(move || heartbeat_loop(coord, heartbeat_interval, stop_hb))
        .expect("heartbeat thread spawn 失败");

    let stop_el = stop.clone();
    std::thread::Builder::new()
        .name("pks-election-tick".into())
        .spawn(move || election_tick_loop(election_manager, tick_interval, stop_el))
        .expect("election tick thread spawn 失败");

    stop
}

/// Multi-Raft：为每个 shard 各起 heartbeat + election tick 线程（per-shard 独立选举）。
///
/// `shards` 含每个 shard 的 (coordinator, ElectionManager)。每个 shard 各 2 个线程，
/// 互不影响：shard A 的 election timeout 不触发 shard B 重选，shard A 的 leader
/// 只发 shard A 的 heartbeat。
///
/// 线程数 = shard_count × 2。默认 4 shard = 8 线程，生产可接受。
/// 返回的 `StopFlag` 为 true 时所有 shard 的线程同步退出。
pub fn start_background_tasks_multi_shard(
    shards: Vec<(Arc<ReplicationCoordinator>, Arc<ElectionManager>)>,
    heartbeat_interval: Duration,
    tick_interval: Duration,
) -> StopFlag {
    let stop = Arc::new(AtomicBool::new(false));
    for (idx, (coord, election)) in shards.into_iter().enumerate() {
        let hb_coord = coord.clone();
        let stop_hb = stop.clone();
        std::thread::Builder::new()
            .name(format!("pks-heartbeat-shard{idx}"))
            .spawn(move || heartbeat_loop(hb_coord, heartbeat_interval, stop_hb))
            .expect("heartbeat thread spawn 失败");

        let stop_el = stop.clone();
        std::thread::Builder::new()
            .name(format!("pks-election-shard{idx}"))
            .spawn(move || election_tick_loop(election, tick_interval, stop_el))
            .expect("election tick thread spawn 失败");
    }
    stop
}

/// Heartbeat 循环（专用线程，阻塞运行）
///
/// 仅 Leader 发送心跳。每个间隔发送一次 AppendEntries(entries=[])。
/// `stop` 为 true 时退出循环。
fn heartbeat_loop(
    coordinator: Arc<ReplicationCoordinator>,
    interval_duration: Duration,
    stop: StopFlag,
) {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(interval_duration);

        // 只有 Leader 发送 heartbeat
        let stats = coordinator.stats();
        if !stats.role.is_leader() {
            use std::sync::atomic::{AtomicU32, Ordering};
            static NOT_L: AtomicU32 = AtomicU32::new(0);
            let n = NOT_L.fetch_add(1, Ordering::Relaxed);
            continue;
        }

        match coordinator.send_heartbeat() {
            Ok(ack_count) => {
                use std::sync::atomic::AtomicU32;
                static HB_OK: AtomicU32 = AtomicU32::new(0);
                let n = HB_OK.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                use std::sync::atomic::AtomicU32;
                static HB_ERR: AtomicU32 = AtomicU32::new(0);
                let n = HB_ERR.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// 选举 tick 循环（专用线程，阻塞运行）
///
/// 每 tick_interval 调用 ElectionManager::tick()。
/// - Follower: 检查 election timeout 是否过期
/// - Candidate: 检查选举是否超时
/// - Leader: 无需操作
fn election_tick_loop(
    election_manager: Arc<ElectionManager>,
    interval_duration: Duration,
    stop: StopFlag,
) {
    let mut __n = 0u32;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(interval_duration);
        __n += 1;
        let state = election_manager.tick();
        tracing::trace!(state = ?state, "election tick");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::TestStorage;
    use crate::distributed::hlc::HlcClock;
    use crate::distributed::replication::ReplicationCoordinator;
    use crate::distributed::state_machine::PksDbStateMachine;
    use crate::distributed::transport::{PassthroughTransport, ReplicationTransport};
    use crate::distributed::types::{ClusterConfig, NodeId};
    use crate::storage::pks_backend::StorageBackend;
    use std::sync::Arc;

    fn make_coordinator() -> (Arc<ReplicationCoordinator>, ClusterConfig) {
        let config = ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let storage: Arc<dyn StorageBackend> = Arc::new(TestStorage::new());
        let sm = Arc::new(PksDbStateMachine::new(storage));
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let coordinator = Arc::new(ReplicationCoordinator::new(
            config.clone(),
            transport,
            sm,
            hlc,
        ));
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

        // start_background_tasks 内部 spawn 专用线程并立即返回。
        // 这里只验证它不 panic + 线程启动后能在 200ms 内选举出 Leader。
        let stop = start_background_tasks(
            coordinator.clone(),
            election_manager.clone(),
            Duration::from_millis(50),
            Duration::from_millis(50),
        );

        std::thread::sleep(Duration::from_millis(200));

        let stats = coordinator.stats();
        assert!(stats.role.is_leader(), "单节点应为 Leader");

        // 停止后台线程，防止永生线程泄漏导致全量测试时资源耗尽
        stop.store(true, Ordering::Relaxed);

    /// multi-shard：每 shard 各起 heartbeat + election 线程，StopFlag 统一停
    #[test]
    fn start_background_tasks_multi_shard_boots_and_stops() {
        let mut shards = Vec::new();
        for _ in 0..2 {
            let (coordinator, config) = make_coordinator();
            let election_manager = Arc::new(ElectionManager::new(
                coordinator.clone(),
                config.local_id,
                1,
                config.replication.election_timeout_min(),
                config.replication.election_timeout_max(),
            ));
            shards.push((coordinator, election_manager));
        }
        let stop = start_background_tasks_multi_shard(
            shards,
            Duration::from_millis(50),
            Duration::from_millis(20),
        );
        // 线程已 spawn；短跑后统一停（不 panic 即通过）
        std::thread::sleep(Duration::from_millis(150));
        stop.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(50));
    }
    }
}
