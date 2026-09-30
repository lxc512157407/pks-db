//! 集群成员变更提案（自 mod.rs 1:1 下沉）：add/remove node → Raft membership 条目。

use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use crate::hlc::HlcClock;
use crate::state_machine::RaftStateMachine;
use crate::transport::ReplicationTransport;
use crate::types::{AckLevel, ClusterConfig, NodeId, NodeRole, RaftLogEntry};
use crate::error::{PksError, PksResult};

use super::{RaftInner, ReplicationCoordinator};

impl ReplicationCoordinator {

    /// 提议添加节点（单步成员变更 — Joint Consensus 简化版）
    ///
    /// Leader 将成员变更作为特殊 Raft 日志条目复制到 Followers。
    /// commit 后，所有节点应用 Cold → Cnew 单步跳转。
    pub fn propose_add_node(&self, node: crate::types::NodeAddr) -> PksResult<()> {
        self.propose_membership_change(crate::membership::MembershipChange::add_node(node))
    }

    /// 提议移除节点（单步成员变更）
    pub fn propose_remove_node(&self, node_id: NodeId) -> PksResult<()> {
        let change = {
            let config = self.config.read();
            crate::membership::MembershipChange::remove_node_by_id(node_id, &config)
                .ok_or_else(|| PksError::Internal(format!("node {} does not exist", node_id)))?
        };
        self.propose_membership_change(change)
    }

    /// 成员变更内部实现：校验 → 构造 Raft 日志 → 复制 → commit 后应用
    fn propose_membership_change(
        &self,
        change: crate::membership::MembershipChange,
    ) -> PksResult<()> {
        if !self.is_leader() {
            return Err(PksError::Internal(pks_common::i18n::msg(
                "non-Leader node cannot propose membership change",
                &[],
            )));
        }

        // P1-D4：单步变更一次一个在途——上一条变更条目尚未 commit（仍挂
        // pending 队列）时拒绝新提案。并发 Add/Remove 各自部分生效 = 脑裂向量。
        {
            let inner = self.inner.lock();
            if inner.pending_apply.iter().any(|e| e.membership.is_some()) {
                return Err(PksError::Internal(pks_common::i18n::msg(
                    "membership change already in flight (previous change not yet committed); retry after it settles",
                    &[],
                )));
            }
        }

        {
            let config = self.config.read();
            if let Err(reason) = config.validate_membership_change(&change) {
                // CR-2026-09-06-E5b：区分"已收敛"与"真冲突"。
                // propose 失败重试场景（条目已持久化、复制超时返回 Err，但本地/部分
                // Follower 已 apply_membership_change）：再次 propose 同一 AddNode 会被
                // "node already exists"拒绝 → 变更永久卡死。幂等重入判定：
                // 同 id 且同地址的 Add = 已收敛，直接返回 Ok（无新日志需要提交）；
                // 其余拒绝语义不变。Remove 不需要此处理（config 已无该节点时
                // remove_node_by_id 在上游就返回 None/Err，到不了这里）。
                let already_converged = change.is_add()
                    && config
                        .nodes
                        .iter()
                        .any(|n| n.id == change.node.id && n.rpc_addr == change.node.rpc_addr)
                    && reason.contains("already exists");
                if already_converged {
                    tracing::info!(
                        node = %change.target_id(),
                        "membership change idempotent re-entry: node already in cluster config (previous propose took effect), skipping"
                    );
                    return Ok(());
                }
                return Err(PksError::Internal(pks_common::i18n::msg(
                    "membership change validation failed: {0}",
                    &[&reason],
                )));
            }
        }

        let (term, index) = {
            let mut inner = self.inner.lock();
            let term = inner.current_term;
            let index = inner.next_log_index;
            inner.next_log_index += 1;
            (term, index)
        };
        let raft_entry = RaftLogEntry::new_membership(term, index, change.clone());

        // 成员变更必须同步 fsync（Majority 级别）；持久化失败 = 该变更未落盘，
        // 不能继续复制/提交，否则崩溃后成员配置回退（脑裂风险）。
        self.persist_entries(std::slice::from_ref(&raft_entry), true)?;

        if self.is_single_node() {
            self.config.write().apply_membership_change(&change);
            let mut inner = self.inner.lock();
            inner.commit_index = inner.commit_index.max(index);
            return Ok(());
        }

        let entries = vec![raft_entry.clone()];
        match self.replicate_to_followers(term, &entries, AckLevel::Majority) {
            Ok(acked_count) => {
                self.update_match_index(&entries);
                self.advance_commit_index_multi(index, acked_count);

                // P1-D4：配置生效必须以 commit 达成为前提。advance_commit_index_multi
                // 内部过半门未过（ACK 不足半数 / Figure 8 拒推旧 term 条目）时
                // commit_index 停在 index 之下，此时不得切换 Cnew——原实现
                // `Ok(acked_count)` 分支无条件 apply（replicate_to_followers 自计
                // 1 票，零 ACK 也返回 Ok），并发变更部分生效 = 脑裂向量。
                let committed = self.inner.lock().commit_index >= index;
                if !committed {
                    return Err(PksError::Internal(pks_common::i18n::msg(
                        "membership change not committed (acked {0}, below majority); config not switched, retry",
                        &[&acked_count.to_string()],
                    )));
                }

                // P0-D1：变更条目入 pending 队列，config 切换随 apply_pending_upto
                // 在 commit 后统一生效（与 DML 同一消费点，不再提前应用）。
                self.push_pending(&entries);
                self.apply_pending_upto()?;

                let mut inner = self.inner.lock();
                if change.is_add() {
                    inner.match_index.insert(change.target_id(), 0);
                    inner.next_index.insert(change.target_id(), index + 1);
                    tracing::info!(node = %change.target_id(), index, "node added; match/next_index initialized");
                } else if change.is_remove() {
                    inner.match_index.remove(&change.target_id());
                    inner.next_index.remove(&change.target_id());
                    tracing::info!(node = %change.target_id(), index, "node removed; match/next_index cleaned up");
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "membership change replication failed");
                return Err(PksError::Internal(pks_common::i18n::msg(
                    "membership change replication failed: {0}",
                    &[&e.to_string()],
                )));
            }
        }

        Ok(())
    }

    // ─── 公共 API ───
}
