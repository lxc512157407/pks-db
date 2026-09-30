//! Follower 推送面（自 replicate.rs 1:1 下沉）：并行 append_entries / 快照追赶 / 结果收集。

use super::ReplicationCoordinator;
use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, ReplicationTransport, TransportError,
};
use crate::distributed::types::{AckLevel, NodeId, RaftLogEntry};
use crate::error::PksResult;
use crate::storage::wal::WalEntry;
use std::sync::Arc;

impl ReplicationCoordinator {
    /// 返回成功 ACK 的节点数（含 Leader 自己）。
    pub(crate) fn replicate_to_followers(
        &self,
        term: u64,
        entries: &[RaftLogEntry],
        _ack_level: AckLevel,
    ) -> Result<usize, TransportError> {
        let peers: Vec<NodeId> = {
            let inner = self.inner.lock();
            inner.match_index.keys().copied().collect()
        };

        if peers.is_empty() {
            return Ok(1); // 只有 Leader 自己
        }

        // CR-2026-09-06-E4：本批首条 index（重试切片锚点）。
        // entries 由 replicate_batch 按 start..start+n 连续分配，first().index 即锚。
        let start_index = entries.first().map(|e| e.index).unwrap_or(1);

        // 🟠-3 修复：prev_log_term 不再简化假设为当前 term，而是从本地日志查真实 term。
        // 日志分叉场景下（分区+选举），同一 index 可能有不同 term 的条目，
        // prevLogTerm 检查是 Raft 防止冲突的核心机制。
        let prev_log_index = entries.first().map(|e| e.index).unwrap_or(1) - 1;
        let prev_log_term = if prev_log_index == 0 {
            0
        } else if let Some(ref store) = self.log_store {
            store.lock().term_for_index(prev_log_index).unwrap_or(term)
        } else {
            // 无 log_store（纯内存模式）：回退到原简化假设
            term
        };

        let leader_commit = self.inner.lock().commit_index;

        let request = AppendEntriesRequest {
            shard_id: self.shard_id.0,
            term,
            leader_id: self.config.read().local_id,
            prev_log_index,
            prev_log_term,
            entries: entries.to_vec(),
            leader_commit,
            leader_hlc_ts: self.hlc.now().encode(),
        };

        // P1-2: 快照回退——若某 peer 的 next_index 已被快照截断，改发 InstallSnapshot。
        // 落后 Follower 的 AppendEntries 会一直失败（prev_log_index 条目已删），
        // 必须用快照补齐才能追上。
        let last_included = self
            .log_store
            .as_ref()
            .map(|s| s.lock().last_included_index())
            .unwrap_or(0);
        let peers_need_snapshot: Vec<NodeId> = if last_included > 0 {
            let inner = self.inner.lock();
            peers
                .iter()
                .copied()
                .filter(|&pid| {
                    let ni = inner.next_index.get(&pid).copied().unwrap_or(1);
                    ni <= last_included
                })
                .collect()
        } else {
            Vec::new()
        };
        // 对需要快照的 peer 发 InstallSnapshot（非并行，快照传输本身较重）
        self.install_snapshot_to_lagging_peers(&peers_need_snapshot, last_included);
        // 只对不需要快照的 peer 发 AppendEntries
        let peers_ae: Vec<NodeId> = peers
            .iter()
            .copied()
            .filter(|pid| !peers_need_snapshot.contains(pid))
            .collect();

        // 并行发送给所有 Follower（带 per-peer 重试：日志不匹配时降 next_index 重发）
        let majority = self.config.read().replication.majority();
        let transport_ref = &self.transport;

        let results: Vec<(NodeId, Result<AppendEntriesResponse, TransportError>)> =
            std::thread::scope(|s| {
                let handles: Vec<_> = peers_ae
                    .iter()
                    .map(|&peer_id| {
                        let req_clone = request.clone();
                        s.spawn(move || {
                            self.replicate_to_single_peer(
                                peer_id,
                                &req_clone,
                                entries,
                                term,
                                start_index,
                                transport_ref,
                            )
                        })
                    })
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });

        let _ = majority; // 暂未在并行模式下使用（已全部发出）

        // 处理结果（顺序不重要，因为已经并行完成）
        let (ack_count, matched) = Self::collect_replication_results(results, majority);

        // 批量更新 match_index（来自 AppendEntriesResponse 精确值）
        if !matched.is_empty() {
            self.update_match_index_from_responses(matched);
        }

        Ok(ack_count)
    }

    /// 对需要快照的 peer 发 InstallSnapshot（非并行，快照传输本身较重）。
    ///
    /// 仅做副作用（创建快照 + 发送 + 日志），无返回值。
    fn install_snapshot_to_lagging_peers(
        &self,
        peers_need_snapshot: &[NodeId],
        last_included: u64,
    ) {
        for &peer_id in peers_need_snapshot {
            tracing::info!(
                peer = ?peer_id,
                last_included,
                "peer next_index <= last_included_index; sending install_snapshot instead"
            );
            // 构造快照请求（先创建快照再发）
            match self.create_snapshot() {
                Ok(snapshot) => {
                    let req = crate::distributed::transport::InstallSnapshotRequest {
                        shard_id: self.shard_id.0,
                        term: self.inner.lock().current_term,
                        leader_id: self.config.read().local_id,
                        last_included_index: snapshot.last_included_index,
                        last_included_term: snapshot.last_included_term,
                        data: snapshot.data,
                        done: true, // 单次发送完整快照
                    };
                    if let Err(e) = self.install_snapshot_to_peer(peer_id, req) {
                        tracing::warn!(peer = ?peer_id, error = %e, "install_snapshot failed");
                    }
                }
                Err(e) => {
                    tracing::warn!(peer = ?peer_id, error = %e, "snapshot creation failed; cannot install_snapshot");
                }
            }
        }
    }

    /// 单个 peer 的 AppendEntries 发送，带 per-peer 重试循环。
    ///
    /// Follower 拒绝（日志不匹配）时降 next_index 退后重发，
    /// 直到 Follower 接受或退到 prev_log_index=0（从头重传）。
    /// 返回 `(peer_id, 最终响应)`。
    fn replicate_to_single_peer(
        &self,
        peer_id: NodeId,
        request: &AppendEntriesRequest,
        entries: &[RaftLogEntry],
        term: u64,
        // CR-2026-09-06-E4：本批首条 index（重试切片的锚点）
        start_index: u64,
        transport: &Arc<dyn ReplicationTransport>,
    ) -> (NodeId, Result<AppendEntriesResponse, TransportError>) {
        let req_owned = request.clone();
        let mut resp = transport.append_entries(peer_id, req_owned.clone());
        let mut retries = 0;
        while retries < entries.len() + 2 {
            match &resp {
                Ok(r) if !r.success => {
                    // Follower 日志不匹配，降 next_index 重试
                    let prev_idx = {
                        let inner = self.inner.lock();
                        let ni = inner.next_index.get(&peer_id).copied().unwrap_or(1);
                        ni.saturating_sub(1)
                    };
                    // 如果已经退到 0 仍失败，放弃重试
                    if prev_idx == 0 && retries > 0 {
                        break;
                    }
                    self.decrement_next_index(peer_id);
                    let ni = {
                        let inner = self.inner.lock();
                        inner.next_index.get(&peer_id).copied().unwrap_or(1)
                    };
                    // CR-2026-09-06-E4b：next_index 回退越过本批首条（Follower 落后
                    // 于批开头）时停止重试——本批无法补齐 [ni, start_index) 的历史
                    // 条目（它们不在 entries 里），任何形式的重发都会在 Follower
                    // 日志留下 [ni, start_index) 空洞。正确路径是返回失败让
                    // heartbeat 常规流程对齐 next_index 后，由后续批次/快照追上。
                    if ni < start_index {
                        tracing::info!(
                            peer = %peer_id,
                            ni,
                            batch_start = start_index,
                            "peer behind batch start; stopping retries (later batches catch up after heartbeat aligns)"
                        );
                        break;
                    }
                    // 构造退后后的请求：prev_log_index = ni-1
                    let prev_log_index = ni.saturating_sub(1);
                    let prev_log_term = if prev_log_index == 0 {
                        0
                    } else if let Some(ref store) = self.log_store {
                        store.lock().term_for_index(prev_log_index).unwrap_or(term)
                    } else {
                        term // 内存模式回退
                    };
                    let retry_req = AppendEntriesRequest {
                        shard_id: req_owned.shard_id,
                        term: req_owned.term,
                        leader_id: req_owned.leader_id,
                        prev_log_index,
                        prev_log_term,
                        // CR-2026-09-06-E4：按回退后的 next_index 切片重发。
                        // 原实现 entries 原样重发：prev_log_index 已递减，但
                        // Follower 匹配 prev 后从 prev+1 开始追加，条目自带
                        // index 与追加位置错位 → 日志空洞。
                        // 切片语义：ni 是 Follower 下一条预期 index，重发必须
                        // 从 ni 开始（到批尾），使 prev_log_index = ni-1 与
                        // entries[0].index = ni 严格对齐（E4b 已保证 ni >= start_index，
                        // skip 落在批内，slice 恒非空）。
                        entries: {
                            let skip = (ni - start_index) as usize;
                            entries.get(skip..).unwrap_or(&[]).to_vec()
                        },
                        leader_commit: req_owned.leader_commit,
                        leader_hlc_ts: req_owned.leader_hlc_ts,
                    };
                    resp = transport.append_entries(peer_id, retry_req);
                    retries += 1;
                }
                _ => break,
            }
        }
        (peer_id, resp)
    }

    /// 汇总并行复制结果。
    ///
    /// 返回 `(ack_count, matched)`：ack_count 含 Leader 自己的一票；
    /// matched 收集成功 ACK 的 `(peer_id, match_index)`。
    fn collect_replication_results(
        results: Vec<(NodeId, Result<AppendEntriesResponse, TransportError>)>,
        majority: usize,
    ) -> (usize, Vec<(NodeId, u64)>) {
        let mut ack_count = 1; // Leader 自己算一票
        let mut matched: Vec<(NodeId, u64)> = Vec::new();
        for (peer_id, resp) in results {
            match resp {
                Ok(resp) => {
                    if resp.success {
                        ack_count += 1;
                        // 精确收集该 Follower 确认的 match_index（来自 AppendEntriesResponse）
                        matched.push((peer_id, resp.match_index));
                        tracing::trace!(
                            peer = %peer_id,
                            match_index = resp.match_index,
                            ack_count,
                            majority,
                            "Follower ACK 成功"
                        );
                    }
                    // success=false 的 Follower 已在 per-peer 重试循环中尽力追齐，
                    // 仍失败则跳过（heartbeat 会后续补齐）。
                }
                Err(e) => {
                    tracing::warn!(peer = %peer_id, error = %e, "follower replication failed");
                }
            }
            // 注：并行模式无提前返回优化（已全部发出），
            // 但若 Majority 级别，达到 majority 后即可释放等待者
        }
        (ack_count, matched)
    }
}
