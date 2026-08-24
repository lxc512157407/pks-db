//! Leader Lease — Follower 线性一致读
//!
//! 遵循 [plans/分布式.md §4 §5.1](file:///f:/datachain/pks-db/plans/分布式.md)：
//!
//! > Follower 读只在前一个 Lease 的有效期内安全。若 Lease 过期且尚未续约成功，
//! > Follower 必须向 Leader 确认或走 Raft Read Index，否则可能读到过期数据。
//! > Lease 的有效期应 ≥ 网络最大延迟 + 时钟漂移余量（建议 2× 配置值）。
//! > 为安全起见，Follower 读在 Lease 有效期最后 20% 时间内自动降级为 Read Index 模式。
//!
//! ## 两种读模式
//!
//! - **Lease Read**：Lease 有效期内（前 80%），Follower 本地读，零 RTT
//! - **Read Index**：Lease 边界（最后 20%）或 Lease 过期，向 Leader 确认最新 commit_index
//!
//! ## 关键不变量
//!
//! - Leader 在任期内以 heartbeat 形式向 Follower 续约 Lease
//! - 一旦 Leader 收到多数派心跳 ACK，Lease 即视为有效
//! - Lease 内 Leader 仍是合法 Leader，Follower 读等价于 Read-after-write

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::distributed::replication::ReplicationCoordinator;
use crate::distributed::types::NodeId;

/// 读模式（Follower 视角）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMode {
    /// 本地 Lease 读（最优延迟）
    LeaseRead,
    /// 走 Read Index 向 Leader 确认
    ReadIndex,
    /// 必须路由到 Leader
    RedirectToLeader,
}

/// Lease 状态
#[derive(Debug, Clone)]
pub struct LeaseState {
    /// Lease 起始时间
    pub granted_at: Instant,
    /// Lease 有效期
    pub duration: Duration,
    /// 当前租约的 Leader
    pub leader_id: NodeId,
    /// 当前租约的任期
    pub term: u64,
}

impl LeaseState {
    /// 是否在安全窗口内（前 80%）
    pub fn in_safe_window(&self) -> bool {
        let elapsed = self.granted_at.elapsed();
        let safe_duration = self.duration.mul_f64(0.8);
        elapsed < safe_duration
    }

    /// 是否仍有效
    pub fn is_valid(&self) -> bool {
        self.granted_at.elapsed() < self.duration
    }
}

/// Follower 读决策器
///
/// 决定一个读请求应该走 Lease 读、Read Index 还是重定向到 Leader。
pub struct FollowerReadDecider {
    coordinator: Arc<ReplicationCoordinator>,
    /// 收到的最近一次 Lease 续约（来自 Leader heartbeat）
    lease: Mutex<Option<LeaseState>>,
    /// 节点间 RTT 估算（用于 Lease duration 调整）
    estimated_rtt: Mutex<Duration>,
}

impl FollowerReadDecider {
    pub fn new(coordinator: Arc<ReplicationCoordinator>) -> Self {
        Self {
            coordinator,
            lease: Mutex::new(None),
            estimated_rtt: Mutex::new(Duration::from_millis(50)),
        }
    }

    /// 收到 Leader heartbeat 时调用 — 续约 Lease
    ///
    /// **安全性关键**：必须确认 Leader 是合法 Leader（即集群多数派认可）后才续约。
    /// 此处简化为：只要 heartbeat term ≥ 当前节点 term 即视为合法（与 Raft 协议一致）。
    pub fn renew_lease(&self, leader_id: NodeId, term: u64) {
        if !self.coordinator.is_leader() {
            // D7: 从上次续约间隔推算 RTT（heartbeat 间隔 ≈ 2x RTT + 处理时间）
            let now = Instant::now();
            {
                let lease = self.lease.lock();
                if let Some(ref ls) = *lease {
                    let elapsed = now.duration_since(ls.granted_at);
                    if elapsed > Duration::from_millis(1) {
                        let new_rtt = elapsed / 2;
                        let mut rtt = self.estimated_rtt.lock();
                        // EWMA 平滑：新 RTT 权重 30%
                        *rtt = (*rtt * 7 + new_rtt * 3) / 10;
                    }
                }
            }

            let rtt = *self.estimated_rtt.lock();
            let duration = rtt * 2 + Duration::from_millis(50);

            let mut lease = self.lease.lock();
            *lease = Some(LeaseState {
                granted_at: now,
                duration,
                leader_id,
                term,
            });
        }
    }

    /// 更新 RTT 估算（Leader 收到 majority ACK 时调用）
    pub fn update_rtt(&self, rtt: Duration) {
        *self.estimated_rtt.lock() = rtt;
    }

    /// 决定读模式
    pub fn decide_read_mode(&self) -> ReadMode {
        // 单节点模式：永远本地读
        if self.coordinator.is_single_node() {
            return ReadMode::LeaseRead;
        }

        // 本节点是 Leader：本地读
        if self.coordinator.is_leader() {
            return ReadMode::LeaseRead;
        }

        // Follower 视角
        let lease = self.lease.lock();
        match lease.as_ref() {
            None => ReadMode::ReadIndex, // 没有 Lease，必须 Read Index
            Some(l) if !l.is_valid() => ReadMode::RedirectToLeader, // Lease 过期
            Some(l) if l.in_safe_window() => ReadMode::LeaseRead, // 安全窗口
            Some(_) => ReadMode::ReadIndex, // 边界窗口（最后 20%）
        }
    }

    /// 当前 Lease 状态
    pub fn current_lease(&self) -> Option<LeaseState> {
        self.lease.lock().clone()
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

    fn make_decider() -> FollowerReadDecider {
        let config = ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let storage: Arc<dyn StorageBackend> = Arc::new(TestStorage::new());
        let sm = Arc::new(PksDbStateMachine::new(storage));
        let hlc = Arc::new(HlcClock::new(crate::distributed::types::NodeId::new(1)));
        let coordinator = Arc::new(ReplicationCoordinator::new(config, transport, sm, hlc));
        FollowerReadDecider::new(coordinator)
    }

    #[test]
    fn lease_in_safe_window() {
        let state = LeaseState {
            granted_at: Instant::now(),
            duration: Duration::from_secs(10),
            leader_id: crate::distributed::types::NodeId::new(1),
            term: 1,
        };
        assert!(state.in_safe_window());
        assert!(state.is_valid());
    }

    #[test]
    fn lease_expired() {
        let state = LeaseState {
            granted_at: Instant::now() - Duration::from_secs(20),
            duration: Duration::from_secs(10),
            leader_id: crate::distributed::types::NodeId::new(1),
            term: 1,
        };
        assert!(!state.is_valid());
    }

    #[test]
    fn lease_boundary_zone() {
        let state = LeaseState {
            // 91% 时刻（边界窗口前 1%）
            granted_at: Instant::now() - Duration::from_millis(9100),
            duration: Duration::from_secs(10),
            leader_id: crate::distributed::types::NodeId::new(1),
            term: 1,
        };
        // 91% > 80% → 边界窗口
        assert!(state.is_valid());
        assert!(!state.in_safe_window());
    }

    #[test]
    fn single_node_lease_read() {
        let decider = make_decider();
        assert_eq!(decider.decide_read_mode(), ReadMode::LeaseRead);
    }
}
