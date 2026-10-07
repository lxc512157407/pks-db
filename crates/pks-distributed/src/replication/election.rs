use super::ReplicationCoordinator;
use crate::distributed::transport::{AppendEntriesRequest, TransportError};
use crate::distributed::types::{AckLevel, NodeId, NodeRole, RaftLogEntry};
use crate::storage::wal::{TxnId, WalLsn};

impl ReplicationCoordinator {
    // ─── 选举支持方法（供 ElectionManager 调用）───

    /// 变为 Candidate，自增 term
    ///
    /// 🔴-1 修复（batch 07 审计）：更新 `current_term` + `voted_for` 后立即
    /// `persist_state()`。若节点在此后 crash，重启会丢失本轮投票记录——
    /// 两个候选人各自只拿到 1 票（自己），但都以为已有 1/2 票，可能同时认为
    /// 自己当选，违反 Raft 最多一个 Leader 的保证。
    pub fn become_candidate(&self, new_term: u64) {
        let mut inner = self.inner.lock();
        inner.current_term = new_term;
        inner.role = NodeRole::Candidate;
        inner.voted_for = Some(self.config.read().local_id); // 投自己
        inner.known_leader = None;
        drop(inner);
        self.persist_state();
    }

    /// 变为 Leader
    pub fn become_leader(&self, term: u64) {
        let local_id = self.config.read().local_id;
        let mut inner = self.inner.lock();
        inner.current_term = term;
        inner.role = NodeRole::Leader;
        inner.known_leader = Some(local_id);
        // P3 Pre-Vote 条件3：本节点即 Leader，Leader 显然「活着」→ 刷新时效锚点。
        // （本节点在任期内本就因 `role != Leader` 拒绝他人 pre-vote；此处在退位后
        //   仍能挡住紧随其后的扰动性探票，属纵深防御。）
        inner.last_leader_contact = Some(std::time::Instant::now());
        // 重置所有 Follower 的 next_index 到 next_log_index
        let next = inner.next_log_index;
        for ni in inner.next_index.values_mut() {
            *ni = next;
        }
        drop(inner);
        self.persist_state();
        // CR-E1/E2：本节点当选 → 通知选举层（重置计时器语义）与路由层（Leader 是我）
        self.notify_leader_change(Some(local_id), term);

        // P0-2 Figure 8: 新 Leader 追加一条本 term 的 noop entry。
        // Raft 论文 Figure 8 指出：Leader 不能用旧 term 的条目直接 commit。
        // 新 Leader 必须先 commit 一条本 term 的 noop，establish authority 后才能
        // 安全推进 commit_index 到旧 term 条目。noop 用 Checkpoint+空data占位（不改结构体）。
        let noop_index = {
            let mut inner = self.inner.lock();
            let idx = inner.next_log_index;
            inner.next_log_index += 1;
            idx
        };
        let noop = RaftLogEntry {
            term,
            index: noop_index,
            shard_id: self.shard_id().0 as u64,
            wal_entry: crate::storage::wal::WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                crate::storage::wal::WalOpType::Checkpoint,
                String::new(),
                0,
                Vec::new(),
            ),
            membership: None,
        };
        // 🔴-17.2 修复：noop 持久化后立即复制到 Followers + 推进 commit_index。
        // 原 noop 仅本地持久化，不调 replicate_to_followers——若 Leader 在下一个心跳
        // 间隔内崩溃，noop 永未复制/未 commit。虽然 advance_commit_index_multi 的
        // term 门禁已防住 Figure 8 的 commit 越权，但缩短这个窗口可避免新 Leader
        // 上任后长时间无法 commit 任何写入（必须等下次心跳往返）。
        // noop 复制失败不 fatal——下个心跳会补发（noop 已在 Leader 日志里，
        // replicate_to_followers 按 next_index 发，未 ACK 的 Follower 下次重试）。
        let entries = vec![noop];
        if let Err(e) = self.persist_entries(&entries, true) {
            // noop 丢失只影响 Figure 8 窗口的收敛速度（下批写入会补齐），不破坏
            // 安全性；但必须显式可见，不能静默吞掉。
            tracing::error!(error = %e, "new leader noop entry persistence failed");
        }
        tracing::info!(term, noop_index, "new leader appended figure-8 noop entry");
        if let Ok(acked_count) = self.replicate_to_followers(term, &entries, AckLevel::Majority) {
            self.update_match_index(&entries);
            self.advance_commit_index_multi(noop_index, acked_count);
        }
    }

    /// 退回 Follower（收到更高 term 的消息）
    pub fn step_down_to_follower(&self, new_term: u64) {
        let mut inner = self.inner.lock();
        if new_term > inner.current_term {
            inner.current_term = new_term;
            inner.voted_for = None;
        }
        inner.role = NodeRole::Follower;
        drop(inner);
        self.persist_state();
        // CR-E1/E2：退位 → Leader 未知（等下一个合法 AppendEntries 确认新 Leader）
        self.notify_leader_change(None, new_term);
    }

    /// 尝试投票给某候选人（Raft restriction: one vote per term）
    ///
    /// 返回是否投票成功。
    /// 尝试投票（Raft §5.4.1 Election Restriction）。
    ///
    /// 除了 term + voted_for 检查，还必须校验候选人的日志至少与本机一样新：
    /// 先比 last_log_term（大则更新），term 相同再比 last_log_index。
    /// 日志更旧的候选人不能当选——否则会覆盖已 commit 的数据。
    pub fn try_vote(
        &self,
        candidate: NodeId,
        term: u64,
        cand_last_index: u64,
        cand_last_term: u64,
    ) -> bool {
        let mut inner = self.inner.lock();
        // 只在 term >= current_term 时才考虑
        if term < inner.current_term {
            return false;
        }

        // Election Restriction：候选人的日志至少与本机一样新
        //
        // 关键：必须在更新 current_term 之前捕获 my_last_term，
        // 否则更新后的 current_term 会变成 candidate_term，
        // 导致 memory 模式下 my_last_term 被高估 → 错误拒绝合法候选人。
        let my_last_index = inner.next_log_index.saturating_sub(1);
        let my_last_term = if let Some(ref store) = self.log_store {
            store.lock().term_for_index(my_last_index).unwrap_or(0)
        } else {
            // 无 log_store（纯内存模式）：本机日志条目全由此前收到的
            // AppendEntries 带入（其 term ≤ 更新前的 current_term），
            // 用更新前的 current_term 作保守上界。
            inner.current_term
        };

        // 更新任期（如果 Leader 的 term 更高）—— 在捕获 my_last_term 之后
        if term > inner.current_term {
            inner.current_term = term;
            inner.voted_for = None;
            inner.role = NodeRole::Follower;
            // 🔴-2 修复（batch 07 审计）：term 更新后立即持久化。
            // 若后续 log_up_to_date 检查失败提前返回 false，或 voted_for 检查失败，
            // 此处的 term 提升不会被 persist_state() 覆盖（后者仅在 granted=true 时调用）。
            // 不持久化的后果：crash 后重启的节点 term 回退到旧值，可能接受过时 Leader
            // 的 AppendEntries（该 Leader 已在本更高 term 当选，其旧 term 条目应被拒绝）。
            drop(inner);
            self.persist_state();
            inner = self.inner.lock(); // persist_state 释放了锁，重新获取以继续 voted_for 检查
        }

        let log_up_to_date = (cand_last_term, cand_last_index) >= (my_last_term, my_last_index);
        if !log_up_to_date {
            tracing::warn!(
                candidate = ?candidate,
                cand_last_term,
                cand_last_index,
                my_last_term,
                my_last_index,
                "election restriction: candidate log older; refusing vote"
            );
            return false;
        }

        let granted = match inner.voted_for {
            None => {
                inner.voted_for = Some(candidate);
                true
            }
            Some(id) if id == candidate => true, // 已投给同一人
            _ => false,
        };
        drop(inner);
        if granted {
            self.persist_state();
        }
        granted
    }

    /// P3 Pre-Vote: 预投票检查——只判断"会不会投"，不改任何状态（voted_for/term/role 不变）。
    /// 防止 disruptive server：被分区的节点恢复后高 term 打断正常集群。
    /// 返回 true = "如果你正式选举我会投你"。
    pub fn pre_vote(&self, term: u64, cand_last_index: u64, cand_last_term: u64) -> bool {
        let inner = self.inner.lock();
        // 条件1: term >= current_term（但不像 try_vote 那样更新 current_term）
        if term < inner.current_term {
            return false;
        }
        // 条件2: Election Restriction（日志至少一样新）
        let my_last_index = inner.next_log_index.saturating_sub(1);
        let my_last_term = if let Some(ref store) = self.log_store {
            store.lock().term_for_index(my_last_index).unwrap_or(0)
        } else {
            inner.current_term
        };
        let log_ok = (cand_last_term, cand_last_index) >= (my_last_term, my_last_index);
        if !log_ok {
            return false;
        }
        // 条件3: 本节点认为当前 Leader 还活着（**最近**收到过合法 Leader 消息）→ 拒绝 pre-vote。
        //
        // Raft 论文 §9.6 / Ongaro 博士论文：若在**最小选举超时**窗口内收到过当前 Leader
        // 的合法消息，就不授予投票（也不推进任期）。此前的实现只判 `role != Leader`，
        // 与「注释声明要防 disruptive server」的语义不符：跟随者 `role != Leader` 恒真，
        // 于是**日志已更新但被分区**的节点也能拿到跟随者的无脑授予 → pre-vote 过半 →
        // 抬高任期 → 迫使**仍能触达多数派**的健康 Leader 退位（可用性扰动）。
        //
        // 安全性论证（为何 `election_timeout_min` 足够）：健康 Leader 能触达多数派 M_L，
        // 其中每个节点距上次心跳 < min（前提：心跳间隔 << 最小选举超时）。任何 pre-vote
        // 多数派 Q 与 M_L 必有交集（|M_L| + |Q| > n），交集中的节点必拒绝 → pre-vote
        // 无法过半，任期不会被抬高。
        //
        // 锁序：与 `send_heartbeat` 一致（持 inner 后取 config 读锁）；全仓无「持 config
        // 写锁再取 inner」的嵌套（membership 的 `config.write()` 是语句级临时量），故无死锁环。
        if let Some(contact) = inner.last_leader_contact
            && contact.elapsed() < self.config.read().replication.election_timeout_min()
        {
            return false;
        }
        // Leader 自己也不会同意别人的 pre-vote（本节点在任期内）。
        inner.role != NodeRole::Leader
    }

    /// 广播 RequestVote，返回收到的同意票数（含自己）
    pub fn broadcast_request_vote(
        &self,
        request: &crate::distributed::transport::RequestVoteRequest,
    ) -> usize {
        if self.is_single_node() {
            return 1; // 只有自己
        }

        let local_id = self.config.read().local_id;
        let peers: Vec<NodeId> = self
            .config
            .read()
            .nodes
            .iter()
            .filter(move |n| n.id != local_id)
            .map(|n| n.id)
            .collect();

        let mut votes = 1; // 自己投自己
        for peer_id in &peers {
            match self.transport.request_vote(*peer_id, request.clone()) {
                Ok(resp) => {
                    if resp.vote_granted {
                        votes += 1;
                    }
                    // 如果收到更高 term，step down
                    if resp.term > self.inner.lock().current_term {
                        self.step_down_to_follower(resp.term);
                    }
                }
                Err(e) => {
                    tracing::warn!(peer = %peer_id, error = %e, "request_vote rpc failed");
                }
            }
        }
        votes
    }

    /// 发送 heartbeat（Leader 定期调用）
    ///
    /// 返回是否成功发送给多数派。
    pub fn send_heartbeat(&self) -> Result<usize, TransportError> {
        if self.is_single_node() {
            return Ok(1);
        }
        {
            use std::sync::atomic::{AtomicU32, Ordering};
            static HB_ENTRY: AtomicU32 = AtomicU32::new(0);
            let n = HB_ENTRY.fetch_add(1, Ordering::Relaxed);
        }

        let (term, leader_id, commit_index, next_index) = {
            let inner = self.inner.lock();
            (
                inner.current_term,
                self.config.read().local_id,
                inner.commit_index,
                inner.next_log_index,
            )
        };

        let local_id = self.config.read().local_id;
        let peers: Vec<NodeId> = self
            .config
            .read()
            .nodes
            .iter()
            .filter(move |n| n.id != local_id)
            .map(|n| n.id)
            .collect();

        let mut ack_count = 1; // 自己算一票
        // P1-D3：收集成功 ACK 的 match_index，循环后统一合并并驱动 commit 推进。
        let mut matched: Vec<(NodeId, u64)> = Vec::new();
        // 🟠-17.10 修复：prev_log_term 应从本地日志查真实值，不是填当前 term。
        // 与 replicate_to_followers 一致：用 term_for_index(prev_log_index)。
        // 原实现填 term（当前任期）→ Follower handle_append_entries 仍校验 prevLogTerm
        // （L1113），分叉节点可能错误接受心跳 → 压制合法选举。
        // （FollowerCatchUp2 后全局 prev 仅作无追赶条目时的回退值，per-peer
        // 追赶请求在循环内按 peer_next 重算。）
        let prev_log_index = next_index.saturating_sub(1);
        let prev_log_term = if prev_log_index == 0 {
            0
        } else if let Some(ref store) = self.log_store {
            store.lock().term_for_index(prev_log_index).unwrap_or(term)
        } else {
            term // 无 log_store（纯内存模式）：回退到原简化假设
        };

        for peer_id in &peers {
            // CR-2026-09-06-FollowerCatchUp2（三节点集群 E2E 发现的引擎缺口）：
            // 原实现统一发空 entries 心跳——失败时只 decrement_next_index，
            // 但**没有任何路径会按 per-peer next_index 携带历史条目补发**：
            // replicate_batch 只发新批（E4b 修复后落后于批开头就停止重试，
            // "等 heartbeat 对齐"），而 heartbeat 对齐了 next_index 却不发条目
            // → 分区愈合/重启落后的 Follower 永远追不上（除非恰好来一批
            // 新写入且 prev 恰好对齐）。Raft 标准做法：Leader 对 next_index
            // 落后的 peer 直接携带 [next_index, next_log_index) 的条目发送。
            //
            // 仅持久化模式可补发（RaftLogStore 提供历史条目）；纯内存模式
            // 无历史条目来源，维持空心跳降级（内存模式 Log Matching 边界
            // 已在 wal_divergence_tests 入档；生产部署必用 with_persistence）。
            let peer_next = {
                let inner = self.inner.lock();
                inner.next_index.get(peer_id).copied().unwrap_or(1)
            };
            let catchup_entries: Vec<crate::distributed::types::RaftLogEntry> = if peer_next
                < next_index
                && let Some(ref store) = self.log_store
            {
                let from = peer_next.max(1);
                match store.lock().recover_entries_from(from) {
                    Ok(entries) => entries,
                    Err(e) => {
                        tracing::warn!(peer = %peer_id, error = %e, "heartbeat catch-up entry read failed; degrading to empty heartbeat");
                        Vec::new()
                    }
                }
            } else if peer_next < next_index {
                // CR-2026-09-08-P6：内存模式追赶降级的可观测性——Follower 落后
                // 但无 RaftLogStore 可回读历史条目，只能维持空心跳（Log Matching
                // 边界）。debug 级别：心跳热路径不刷屏；生产必用 with_persistence
                // 时此分支不可达。
                tracing::debug!(
                    peer = %peer_id,
                    peer_next,
                    leader_next = next_index,
                    "in-memory mode has no history to catch up; lagging follower keeps empty heartbeat (p6 boundary; production must use with_persistence)"
                );
                Vec::new()
            } else {
                Vec::new()
            };

            // prev 按该 peer 的 next_index 计算（追赶语义），无追赶条目时用全局值
            let (hb_prev_index, hb_prev_term) = if catchup_entries.is_empty() {
                (prev_log_index, prev_log_term)
            } else {
                let p = peer_next.saturating_sub(1);
                let t = if p == 0 {
                    0
                } else if let Some(ref store) = self.log_store {
                    store.lock().term_for_index(p).unwrap_or(term)
                } else {
                    term
                };
                (p, t)
            };
            let peer_request = AppendEntriesRequest {
                shard_id: self.shard_id.0,
                term,
                leader_id,
                prev_log_index: hb_prev_index,
                prev_log_term: hb_prev_term,
                entries: catchup_entries,
                leader_commit: commit_index,
                leader_hlc_ts: self.hlc.now().encode(),
            };
            match self.transport.append_entries(*peer_id, peer_request) {
                Ok(resp) => {
                    if resp.success {
                        ack_count += 1;
                        matched.push((*peer_id, resp.match_index));
                    } else {
                        // CR-2026-09-06-#24-FollowerCatchUp：heartbeat 收到失败
                        // 响应时也应回退 next_index——否则 replicate_batch 失败后
                        // heartbeat 继续带着错误的 next_index 发 AppendEntries，
                        // 永远无法对齐。这就是"Follower 落后补发不存在"的引擎缺口。
                        self.decrement_next_index(*peer_id);
                    }
                }
                Err(e) => {
                    tracing::trace!(peer = %peer_id, error = %e, "{}", pks_common::i18n::msg("heartbeat failed", &[]));
                }
            }
        }

        // P1-D3：心跳 ACK = 复制进度。统一 max-merge match/next_index（含
        // #24b 的 next_index 推进）后，按「第 majority 高的 match_index」
        // 推进 commit（advance_commit_index_multi 内含 Figure 8 检查），并
        // 消化 pending 队列——LeaderOnly 写（replicate_batch 不等 ACK）由此
        // 获得 commit 通道与 apply 时机。
        if !matched.is_empty() {
            self.update_match_index_from_responses(matched);
        }
        let majority = self.config.read().replication.majority();
        let mut positions: Vec<u64> = {
            let inner = self.inner.lock();
            let mut v: Vec<u64> = inner.match_index.values().copied().collect();
            // Leader 自身持有 [1, next_log_index) 全部条目
            v.push(inner.next_log_index.saturating_sub(1));
            v
        };
        positions.sort_unstable_by(|a, b| b.cmp(a));
        if let Some(&candidate) = positions.get(majority.saturating_sub(1)) {
            if candidate > 0 {
                self.advance_commit_index_multi(candidate, majority);
                let _ = self.apply_pending_upto();
            }
        }

        Ok(ack_count)
    }
}

#[cfg(test)]
mod tests {
    //! P3 Pre-Vote 条件3（Leader-contact 时效门禁）的行为锚定。
    //!
    //! 背景：原实现条件3 只判 `role != Leader`，跟随者恒真 → 「日志已更新但被分区」
    //! 的节点可凑够 pre-vote 多数派、抬高任期、迫使健康 Leader 退位。修复后在
    //! `pre_vote()` 补「距上次合法 Leader 消息 < election_timeout_min → 拒绝」。
    use super::*;
    use crate::distributed::state_machine::PksDbStateMachine;
    use crate::distributed::transport::{
        AppendEntriesRequest, PassthroughTransport, ReplicationTransport,
    };
    use crate::distributed::types::{ClusterConfig, NodeAddr};
    use crate::integration_tests::TestStorage;
    use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};
    use std::sync::Arc;
    use std::time::Duration;

    /// 三节点协调器（本节点 n1，初始 Follower）。
    ///
    /// 必须非单机：单机模式初始即 `Leader`，`pre_vote` 会因 `role == Leader` 直接拒绝，
    /// 无法隔离出条件3 的时效分支。
    fn make_three_node_coordinator(min_ms: u64, max_ms: u64) -> ReplicationCoordinator {
        let addrs: Vec<NodeAddr> = (1u64..=3)
            .map(|i| {
                NodeAddr::new(
                    NodeId::new(i),
                    format!("127.0.0.1:{}", 19300 + i).parse().unwrap(),
                )
            })
            .collect();
        let mut config = ClusterConfig::three_node(1, addrs);
        config.replication.election_timeout_min_ms = min_ms;
        config.replication.election_timeout_max_ms = max_ms;

        let transport = Arc::new(PassthroughTransport) as Arc<dyn ReplicationTransport>;
        let sm = Arc::new(PksDbStateMachine::new(Arc::new(TestStorage::new())));
        let hlc = Arc::new(crate::HlcClock::new(NodeId::new(1)));
        ReplicationCoordinator::new(config, transport, sm, hlc)
    }

    /// 来自 n2 的合法心跳（空 entries；prev=0 在空日志上必然匹配）。
    fn heartbeat(term: u64) -> AppendEntriesRequest {
        AppendEntriesRequest {
            shard_id: 0,
            term,
            leader_id: NodeId::new(2),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![],
            leader_commit: 0,
            leader_hlc_ts: 0,
        }
    }

    /// 来自 n2、携带一条 index=1 条目的合法 AppendEntries（推进 next_log_index 到 2）。
    fn append_one(term: u64) -> AppendEntriesRequest {
        let wal = WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t1".into(),
            1,
            vec![1u8],
        );
        AppendEntriesRequest {
            shard_id: 0,
            term,
            leader_id: NodeId::new(2),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![RaftLogEntry::new(term, 1, wal)],
            leader_commit: 1,
            leader_hlc_ts: 0,
        }
    }

    /// 无任何 Leader 接触 → 时效分支不触发 → 授予（修复前行为，须保持）。
    #[test]
    fn pre_vote_granted_without_leader_contact() {
        let coord = make_three_node_coordinator(150, 300);
        assert_eq!(
            coord.role(),
            NodeRole::Follower,
            "三节点非单机应初始为 Follower"
        );
        assert_eq!(
            coord.millis_since_leader_contact(),
            None,
            "尚未收到任何合法 Leader 消息"
        );
        assert!(
            coord.pre_vote(1, 0, 0),
            "无 Leader 接触时应授予（陈旧候选人由条件2 挡，不靠条件3）"
        );
    }

    /// 核心修复：刚收到合法 Leader 心跳 → 条件3 时效门禁生效 → 拒绝 pre-vote。
    ///
    /// 该候选人的 `cand_last_term=1` 已满足条件1&2（日志不旧），若按修复前的简化条件3
    /// 会得到 `true` —— 正是「已更新日志但被分区」的节点打断健康 Leader 的充要一环。
    #[test]
    fn pre_vote_rejected_when_leader_contact_recent() {
        let coord = make_three_node_coordinator(150, 300);
        assert!(
            coord.handle_append_entries(heartbeat(1)).success,
            "合法心跳应被接受"
        );

        assert!(
            !coord.pre_vote(1, 0, 1),
            "距上次 Leader 心跳 < election_timeout_min 时必须拒绝 pre-vote（条件3）"
        );
        assert!(
            coord
                .millis_since_leader_contact()
                .is_some_and(|ms| ms < 150),
            "应已记录到 Leader 接触且仍在窗口内"
        );
    }

    /// 窗口过期（Leader 真失联）后放行 → 不破坏 Liveness（否则故障切换做不了）。
    #[test]
    fn pre_vote_granted_after_election_timeout_elapsed() {
        let coord = make_three_node_coordinator(20, 40);
        assert!(coord.handle_append_entries(heartbeat(1)).success);
        assert!(!coord.pre_vote(1, 0, 1), "窗口内应拒绝");

        std::thread::sleep(Duration::from_millis(30));

        assert!(
            coord.pre_vote(1, 0, 1),
            "超过 election_timeout_min 后应放行（Leader 真失联时须能重选）"
        );
    }

    /// 条件1/2 未被修复破坏：`min=0` 使时效分支恒不触发，隔离出 term/日志两条判断。
    #[test]
    fn pre_vote_still_enforces_term_and_log_restriction() {
        let coord = make_three_node_coordinator(0, 0);
        assert!(
            coord.handle_append_entries(append_one(5)).success,
            "带条目的合法 AppendEntries 应被接受"
        );

        // 条件1：候选人 term 4 < 本机 5 → 拒
        assert!(!coord.pre_vote(4, 1, 5), "term 落后必须拒绝");
        // 条件2：候选人 last_log_term 4 < 本机 5 → 拒
        assert!(!coord.pre_vote(5, 1, 4), "日志更旧必须拒绝");
        // 对照：term 与日志均满足 → 授予（证明上面的拒绝确由条件1/2 造成）
        assert!(coord.pre_vote(5, 1, 5), "term 与日志均满足时应授予");
    }
}
