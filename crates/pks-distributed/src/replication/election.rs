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
            tracing::error!(error = %e, "新 Leader noop entry 持久化失败");
        }
        tracing::info!(term, noop_index, "新 Leader 追加 Figure 8 noop entry");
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
                "Election Restriction: 候选人日志更旧，拒绝投票"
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
        // 条件3: 本节点认为当前 Leader 还活着（heartbeat 在窗口内）→ 拒绝 pre-vote
        // 如果 Leader 还活着，不需要重新选举
        // （简化检查：role 不是 Leader 时即可能同意；Leader 自己不会同意别人的 pre-vote）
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
                    tracing::warn!(peer = %peer_id, error = %e, "RequestVote 失败");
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
                        tracing::warn!(peer = %peer_id, error = %e, "heartbeat 追赶条目读取失败，退化为空心跳");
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
                    "内存模式无历史条目可追赶，落后 Follower 维持空心跳降级（P6 边界，生产必用 with_persistence）"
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
                        // 追赶成功：推进该 peer 的 next_index 到 match+1
                        if resp.match_index + 1 > peer_next {
                            self.inner
                                .lock()
                                .next_index
                                .insert(*peer_id, resp.match_index + 1);
                        }
                    } else {
                        // CR-2026-09-06-#24-FollowerCatchUp：heartbeat 收到失败
                        // 响应时也应回退 next_index——否则 replicate_batch 失败后
                        // heartbeat 继续带着错误的 next_index 发 AppendEntries，
                        // 永远无法对齐。这就是"Follower 落后补发不存在"的引擎缺口。
                        self.decrement_next_index(*peer_id);
                    }
                }
                Err(e) => {
                    tracing::trace!(peer = %peer_id, error = %e, "heartbeat 失败");
                }
            }
        }

        Ok(ack_count)
    }
}
