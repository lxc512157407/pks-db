//! Raft Leader 选举逻辑
//!
//! 遵循 [plans/分布式.md Phase 1 阶段 1b](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 选举流程
//!
//! 1. Follower 在 election timeout 内未收到 Leader heartbeat → 变为 Candidate
//! 2. Candidate 自增 current_term，投自己一票
//! 3. Candidate 并行向所有节点发送 RequestVote
//! 4. 收到多数派同意 → 变为 Leader，立即发送 heartbeat
//! 5. 如果收到更高 term 的消息 → 退回 Follower
//!
//! ## 随机化 election timeout
//!
//! `election_timeout ∈ [min, max)`，每个节点随机选取，避免多节点同时发起选举导致分票。
//! 参考 Raft 论文 §5.4.1：随机化超时时间能有效避免选票被瓜分。

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::crypto::rng::fill_random;

use super::replication::ReplicationCoordinator;
use super::transport::{RequestVoteRequest, RequestVoteResponse};
use super::types::NodeId;

/// 选举状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElectionState {
    /// Follower：等待 Leader heartbeat
    Follower,
    /// Candidate：正在发起选举
    Candidate,
    /// Leader：已当选
    Leader,
}

/// 选举计时器
///
/// 跟踪上次收到 heartbeat 的时间，判断是否应发起选举。
pub struct ElectionTimer {
    /// 上次收到有效 Leader 消息的时间
    last_heartbeat: Mutex<Option<Instant>>,
    /// 当前 election timeout（随机化后的值）
    current_timeout: Mutex<Duration>,
    /// election timeout 下限
    timeout_min: Duration,
    /// election timeout 上限
    timeout_max: Duration,
}

impl ElectionTimer {
    pub fn new(min: Duration, max: Duration) -> Self {
        let initial = random_timeout(min, max);
        Self {
            last_heartbeat: Mutex::new(None),
            current_timeout: Mutex::new(initial),
            timeout_min: min,
            timeout_max: max,
        }
    }

    /// 记录收到 Leader heartbeat（重置计时器）
    pub fn record_heartbeat(&self) {
        *self.last_heartbeat.lock() = Some(Instant::now());
        // 收到 heartbeat 后重新随机化 timeout（防下任 Leader 用同样的 timeout）
        *self.current_timeout.lock() = random_timeout(self.timeout_min, self.timeout_max);
    }

    /// 是否应该发起选举（election timeout 已过期）
    pub fn should_start_election(&self) -> bool {
        let last = self.last_heartbeat.lock();
        match *last {
            None => true, // 从未收到 heartbeat
            Some(t) => t.elapsed() >= *self.current_timeout.lock(),
        }
    }

    /// 重置计时器（变为 Candidate 后调用，等待下一轮）
    pub fn reset(&self) {
        *self.last_heartbeat.lock() = Some(Instant::now());
        *self.current_timeout.lock() = random_timeout(self.timeout_min, self.timeout_max);
    }

    /// 当前 timeout
    pub fn current_timeout(&self) -> Duration {
        *self.current_timeout.lock()
    }
}

/// 生成 [min, max) 区间内的随机 election timeout
fn random_timeout(min: Duration, max: Duration) -> Duration {
    let min_ms = min.as_millis() as u64;
    let max_ms = max.as_millis() as u64;
    if max_ms <= min_ms {
        return min;
    }
    let range = max_ms - min_ms;
    // 用密码学安全随机源生成随机偏移
    let mut buf = [0u8; 8];
    let offset = if fill_random(&mut buf).is_ok() {
        u64::from_le_bytes(buf) % range
    } else {
        // 安全随机源不可用时，用当前时间纳秒作伪随机（选举场景容忍弱随机）
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        nanos % range
    };
    Duration::from_millis(min_ms + offset)
}

/// 选举管理器
///
/// 封装 Leader 选举的核心逻辑。由后台 tokio task 定期调用 `tick()` 驱动。
pub struct ElectionManager {
    /// 所属的复制协调器
    coordinator: Arc<ReplicationCoordinator>,
    /// 选举计时器
    timer: ElectionTimer,
    /// 选举状态
    state: Mutex<ElectionState>,
    /// 本轮收到的票数
    votes_received: Mutex<usize>,
    /// 本节点 ID
    local_id: NodeId,
    /// 集群节点总数（构造期快照，仅作 current_node_count 读失败时的回退与
    /// 观测值——majority 一律走动态读，见 current_node_count 注释）
    node_count: usize,
}

impl ElectionManager {
    pub fn new(
        coordinator: Arc<ReplicationCoordinator>,
        local_id: NodeId,
        node_count: usize,
        election_timeout_min: Duration,
        election_timeout_max: Duration,
    ) -> Self {
        Self {
            coordinator,
            timer: ElectionTimer::new(election_timeout_min, election_timeout_max),
            state: Mutex::new(ElectionState::Follower),
            votes_received: Mutex::new(0),
            local_id,
            node_count,
        }
    }

    /// 集群节点数（P1 codeview 2026-09-29：动态读 coordinator 当前配置）。
    ///
    /// 优先实时配置（随 apply_membership_change 更新）；读不到时回退构造期
    /// 值（防御性——cluster_config 正常恒可读）。静态 node_count 字段保留
    /// 供回退与观测，不再参与 majority 计算。
    fn current_node_count(&self) -> usize {
        self.coordinator.cluster_config().nodes.len().max(1)
    }

    /// 选举时钟驱动（由后台 tokio task 周期调用）
    ///
    /// 返回当前选举状态。
    pub fn tick(&self) -> ElectionState {
        let current_state = *self.state.lock();

        match current_state {
            ElectionState::Leader => {
                // Leader 不需要选举，保持 heartbeat 即可
                ElectionState::Leader
            }
            ElectionState::Follower => {
                // 检查是否 election timeout
                if self.timer.should_start_election() {
                    self.start_election();
                }
                *self.state.lock()
            }
            ElectionState::Candidate => {
                // Candidate 等待投票结果，如果再次 timeout 则发起新一轮
                if self.timer.should_start_election() {
                    self.start_election();
                }
                *self.state.lock()
            }
        }
    }

    /// 发起选举
    ///
    /// 通常由 `tick()` 在 election timeout 后自动调用。
    /// 测试中可直接调用以模拟故障切换。
    pub fn start_election(&self) {
        // P3 Pre-Vote: 正式自增 term 前，先发 pre-vote 探多数派。
        // pre-vote 不增 term、不改 voted_for、不 step down——防止 disruptive server。
        let current_term = self.coordinator.current_term();
        let last_log_index = self.coordinator.next_log_index().saturating_sub(1);
        let last_log_term = self.coordinator.last_log_term(last_log_index);

        let pre_vote_req = RequestVoteRequest {
            shard_id: self.coordinator.shard_id().0,
            term: current_term, // 不增 term
            candidate_id: self.local_id,
            last_log_index,
            last_log_term,
            pre_vote: true,
        };
        let pre_votes = self.coordinator.broadcast_request_vote(&pre_vote_req);
        // P1 修复（codeview 2026-09-29）：majority 动态读当前配置——原实现用
        // 构造期固化的 node_count，成员变更（3→5 扩容）后 majority 仍按 3 算
        // （=2）：两候选人各拿 2 票即可同 term 双 Leader，quorum 无交集击穿
        // Raft 最核心不变量。coordinator 的 config 随 apply_membership_change
        // 实时更新（ElectionManager 本就持有其 Arc）。
        let majority = self.current_node_count() / 2 + 1;
        tracing::debug!(
            node = %self.local_id,
            shard = self.coordinator.shard_id().0,
            pre_votes,
            majority,
            "pre-vote tally"
        );
        if pre_votes < majority {
            tracing::info!(
                node = %self.local_id,
                pre_votes,
                majority,
                "pre-vote below majority; aborting election to stay non-disruptive"
            );
            return;
        }

        // Pre-vote 通过 → 正式选举
        let term = current_term + 1;
        tracing::info!(
            node = %self.local_id,
            term,
            "pre-vote granted; starting formal leader election"
        );

        // 更新状态
        {
            let mut state = self.state.lock();
            *state = ElectionState::Candidate;
        }
        {
            let mut votes = self.votes_received.lock();
            *votes = 1; // 投自己一票
        }

        // 更新任期
        self.coordinator.become_candidate(term);

        // 重置计时器（等待选举结果）
        self.timer.reset();

        // 发送 RequestVote——last_log_index/term 必须填真实值（Raft Election Restriction）
        let last_log_index = self.coordinator.next_log_index().saturating_sub(1);
        let last_log_term = self.coordinator.last_log_term(last_log_index);

        let request = RequestVoteRequest {
            shard_id: self.coordinator.shard_id().0,
            term,
            candidate_id: self.local_id,
            last_log_index,
            last_log_term,
            pre_vote: false, // 正式选举
        };

        let votes = self.coordinator.broadcast_request_vote(&request);
        tracing::debug!(
            node = %self.local_id,
            shard = self.coordinator.shard_id().0,
            term,
            formal_votes = votes,
            majority,
            "formal election tally"
        );

        // 检查是否获得多数派（动态配置，见 pre_vote 处 P1 修复注释）
        let majority = self.current_node_count() / 2 + 1;
        if votes >= majority {
            self.become_leader(term);
        }
    }

    /// 当选 Leader
    fn become_leader(&self, term: u64) {
        tracing::info!(
            node = %self.local_id,
            term,
            "elected leader"
        );
        {
            let mut state = self.state.lock();
            *state = ElectionState::Leader;
        }
        self.coordinator.become_leader(term);
        self.timer.record_heartbeat();
    }

    /// 处理 RequestVote 请求（Follower 侧）
    ///
    /// 返回是否投票同意。
    pub fn handle_request_vote(&self, request: &RequestVoteRequest) -> RequestVoteResponse {
        let current_term = self.coordinator.current_term();

        // 如果请求的 term < 当前 term，拒绝
        if request.term < current_term {
            return RequestVoteResponse {
                shard_id: request.shard_id,
                term: current_term,
                vote_granted: false,
            };
        }

        // P3 Pre-Vote: 预投票不改任何状态（不 step down、不记 voted_for）
        if request.pre_vote {
            let granted = self.coordinator.pre_vote(
                request.term,
                request.last_log_index,
                request.last_log_term,
            );
            return RequestVoteResponse {
                shard_id: request.shard_id,
                term: self.coordinator.current_term(), // 返回自己的 term（不更新）
                vote_granted: granted,
            };
        }

        // 如果请求的 term > 当前 term，更新自己的 term 并退回 Follower
        if request.term > current_term {
            self.coordinator.step_down_to_follower(request.term);
            {
                let mut state = self.state.lock();
                *state = ElectionState::Follower;
            }
        }

        // 检查是否已经投过票（Raft restriction: one vote per term + log up-to-date）
        let vote_granted = self.coordinator.try_vote(
            request.candidate_id,
            request.term,
            request.last_log_index,
            request.last_log_term,
        );

        let response_term = self.coordinator.current_term();
        RequestVoteResponse {
            shard_id: request.shard_id,
            term: response_term,
            vote_granted,
        }
    }

    /// 处理 Leader heartbeat（收到合法 Leader 的消息）
    ///
    /// 重置 election timer，退回 Follower（如果不是 Follower 的话）。
    pub fn handle_leader_message(&self, term: u64, leader_id: NodeId) {
        let current_term = self.coordinator.current_term();

        if term >= current_term {
            // 合法 Leader，退回 Follower
            if term > current_term {
                self.coordinator.step_down_to_follower(term);
            }
            {
                let mut state = self.state.lock();
                *state = ElectionState::Follower;
            }
            self.timer.record_heartbeat();
            tracing::debug!(
                node = %self.local_id,
                leader = %leader_id,
                term,
                "leader heartbeat received; election timer reset"
            );
        }
    }

    /// 当前选举状态
    pub fn state(&self) -> ElectionState {
        *self.state.lock()
    }

    /// 是否为 Leader
    pub fn is_leader(&self) -> bool {
        *self.state.lock() == ElectionState::Leader
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn election_timer_random_timeout() {
        let timer = ElectionTimer::new(Duration::from_millis(150), Duration::from_millis(300));
        let t1 = timer.current_timeout();
        let t2 = {
            let timer2 = ElectionTimer::new(Duration::from_millis(150), Duration::from_millis(300));
            timer2.current_timeout()
        };

        // 两次随机生成的 timeout 大概率不同（极小概率相同）
        // 这里不严格断言不等，只断言在范围内
        assert!(t1 >= Duration::from_millis(150));
        assert!(t1 < Duration::from_millis(300));
        assert!(t2 >= Duration::from_millis(150));
        assert!(t2 < Duration::from_millis(300));
    }

    #[test]
    fn election_timer_initial_should_elect() {
        let timer = ElectionTimer::new(Duration::from_millis(10), Duration::from_millis(20));
        // 初始无 heartbeat → 应该发起选举
        assert!(timer.should_start_election());
    }

    #[test]
    fn election_timer_resets_on_heartbeat() {
        let timer = ElectionTimer::new(Duration::from_millis(100), Duration::from_millis(200));
        timer.record_heartbeat();
        // 刚收到 heartbeat → 不应该发起选举
        assert!(!timer.should_start_election());
    }
}
