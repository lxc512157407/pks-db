//! 复制进度与提交推进（自 replicate.rs 1:1 下沉）：match_index 维护 / commit_index 推进。

use super::ReplicationCoordinator;
use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, ReplicationTransport, TransportError,
};
use crate::distributed::types::{AckLevel, NodeId, RaftLogEntry};
use crate::error::PksResult;
use crate::storage::wal::WalEntry;
use std::sync::Arc;

impl ReplicationCoordinator {
    /// next_index 锚定（next_index 由 per-peer 重试维护，反映真实进度）。
    pub(crate) fn update_match_index(&self, entries: &[RaftLogEntry]) {
        let last_index = entries.last().map(|e| e.index).unwrap_or(0);
        let mut inner = self.inner.lock();
        // CR-E6：先快照 next_index（迭代中不能同时不可变借用 inner）。
        let next_index_snapshot: Vec<(NodeId, u64)> = inner
            .next_index
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        for (peer, mi) in inner.match_index.iter_mut() {
            let ni = next_index_snapshot
                .iter()
                .find(|(p, _)| p == peer)
                .map(|(_, v)| *v)
                .unwrap_or(1);
            // next_index > last_index 说明该 peer 已确认过 last_index（重试循环
            // 推进 ni 到已 ACK 位置+1）；next_index <= last_index 说明仍在追赶
            // 或未响应——保持原 match_index，由精确路径（from_responses）推进。
            if ni > last_index {
                *mi = (*mi).max(last_index);
            }
        }
    }

    /// 根据 AppendEntriesResponse 精确更新 match_index
    ///
    /// 仅更新本次成功 ACK 的 Follower，未 ACK 的保持原值。
    /// 比 `update_match_index` 更精确，避免对未响应 Follower 的错误推进。
    pub(crate) fn update_match_index_from_responses(&self, matched: Vec<(NodeId, u64)>) {
        let mut inner = self.inner.lock();
        for (peer_id, mi) in matched {
            if let Some(slot) = inner.match_index.get_mut(&peer_id) {
                // match_index 单调递增：取 max
                if mi > *slot {
                    *slot = mi;
                }
            }
            // CR-2026-09-06-#24b：ACK 成功后显式推进 next_index = mi+1（Raft 论文
            // 标准维护动作，与 heartbeat 追赶路径 election.rs:350 语义对齐）。
            // 此前只更新 match_index 不推进 ni——重试路径切片锚点停在旧位置，
            // 会重发 Follower 已确认的条目（幂等但浪费往返）。
            // max 语义防乱序响应回退（旧批的 ACK 晚到时不覆盖新值）。
            // 只升不降：decrement 路径是刻意的无 mi+1 下限设计（见 decrement
            // 处注释），分叉场景下 match_index 可能 stale-high，无下限回退是
            // 对齐探测的唯一活路。
            if let Some(ni) = inner.next_index.get_mut(&peer_id) {
                let advanced = mi + 1;
                if advanced > *ni {
                    *ni = advanced;
                }
            }
        }
    }

    /// 递减某 Follower 的 next_index（日志不匹配时回退）
    /// CR-2026-09-06-#24：降指定节点 next_index（1 次 1 步）。
    /// replicate_batch 与 send_heartbeat 共用（heartbeat 失败响应也需回退）。
    ///
    /// **为什么故意不设 match_index+1 下限（CR-2026-09-06-#24b）**：
    /// 选举时只重置 next_index、不重置 match_index（election.rs become_leader），
    /// 分叉场景（Figure 8）下 match_index 可能 stale-high——Follower 在别的
    /// Leader 手下截断过冲突后缀，本节点 mi 记着已被截掉的位置。若本函数以
    /// mi+1 为下限，prev=mi 永远被拒且降不下去 → 活锁，对齐探测的唯一活路
    /// 被自己堵死。乱序 ACK（stale 成功响应把 mi 顶高）同理由此纠偏。
    /// 宁可重复探测，不可活锁。
    pub fn decrement_next_index(&self, node_id: NodeId) {
        let mut inner = self.inner.lock();
        if let Some(ni) = inner.next_index.get_mut(&node_id) {
            *ni = ni.saturating_sub(1).max(1);
        }
    }

    /// 单节点模式：推进 commitIndex
    pub(crate) fn advance_commit_index_single(&self, last_applied: u64) {
        let mut inner = self.inner.lock();
        if last_applied > inner.commit_index {
            inner.commit_index = last_applied;
        }
    }

    /// 多节点模式：根据 ACK 数推进 commitIndex
    /// P0-2 Figure 8：只推进 current_term 的条目（旧 term 条目不能直接 commit）
    pub(crate) fn advance_commit_index_multi(&self, last_index: u64, ack_count: usize) {
        let majority = self.config.read().replication.majority();
        if ack_count >= majority {
            let mut inner = self.inner.lock();
            // Figure 8 安全检查：last_index 对应的条目 term 必须 == current_term
            let last_term = if let Some(ref store) = self.log_store {
                store.lock().term_for_index(last_index)
            } else {
                // 无 log_store：用 current_term 作保守值（当前 batch 全用 current_term 构造）
                Some(inner.current_term)
            };
            if last_term != Some(inner.current_term) {
                tracing::debug!(
                    last_index,
                    last_term = ?last_term,
                    current_term = inner.current_term,
                    "Figure 8: 拒绝推进 commit_index（条目非 current_term，等 noop commit 间接推进）"
                );
                return;
            }
            if last_index > inner.commit_index {
                inner.commit_index = last_index;
                tracing::debug!(
                    commit_index = last_index,
                    ack_count,
                    majority,
                    "commitIndex 推进到多数派确认位置"
                );
            }
        }
    }
}
