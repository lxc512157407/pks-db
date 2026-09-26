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
            return Err(PksError::Internal(
                "non-Leader node cannot propose membership change".into(),
            ));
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
                        "成员变更幂等重入：节点已在集群配置中（此前 propose 已生效），跳过"
                    );
                    return Ok(());
                }
                return Err(PksError::Internal(format!(
                    "membership change validation failed: {}",
                    reason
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

                self.config.write().apply_membership_change(&change);

                let mut inner = self.inner.lock();
                if change.is_add() {
                    inner.match_index.insert(change.target_id(), 0);
                    inner.next_index.insert(change.target_id(), index + 1);
                    tracing::info!(node = %change.target_id(), index, "新节点加入，已初始化 match/next_index");
                } else if change.is_remove() {
                    inner.match_index.remove(&change.target_id());
                    inner.next_index.remove(&change.target_id());
                    tracing::info!(node = %change.target_id(), index, "节点移除，已清理 match/next_index");
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "成员变更复制失败");
                return Err(PksError::Internal(format!(
                    "membership change replication failed: {}",
                    e
                )));
            }
        }

        Ok(())
    }

    // ─── 公共 API ───
}
