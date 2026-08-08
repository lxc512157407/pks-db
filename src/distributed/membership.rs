//! 成员变更 — Joint Consensus 简化版（单步成员变更）
//!
//! 遵循 [plans/分布式.md §4.1 openraft Joint Consensus](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 简化策略
//!
//! Diego Ongaro 在 PhD 论文 §4.3 证明：**一次只增删一个节点**时，
//! majority(Cold) ∩ majority(Cnew) ≠ ∅ 必然成立，可以直接 Cold → Cnew 单步跳转，
//! 无需 Joint Consensus 的两阶段提交（Cold → Cold,new → Cnew）。
//!
//! 这是 etcd / Consul / TiKV 等系统采用的工程化简化路径：
//! - 一次只允许增删一个节点（连续多次变更需排队）
//! - Leader 在变更期间保持稳定（变更前先确认自己是 Leader）
//! - 变更作为特殊 Raft 日志条目复制，commit 后生效
//!
//! ## 安全性论证
//!
//! 假设旧配置 Cold 有 N 个节点（majority = N/2+1），新配置 Cnew 有 N+1 或 N-1 个节点：
//!
//! - **AddNode**：Cnew 多数派 = (N+1)/2+1，Cold 多数派 = N/2+1。
//!   两者交集 ≥ 1（任一 Cnew 多数派至少有一个 Cold 节点）。
//! - **RemoveNode**：Cnew 多数派 = (N-1)/2+1，Cold 多数派 = N/2+1。
//!   两者交集 ≥ 1（被移除节点不可能同时属于两个多数派）。
//!
//! 因此不可能出现同一 term 下两个 quorum 各自决定的不一致问题。
//!
//! ## 流程
//!
//! ```text
//! Leader:
//!   1. validate_membership_change(change) → 校验单步约束
//!   2. propose_membership_change(change) → 写一条 RaftLogEntry(membership=Some)
//!   3. replicate_batch → 复制到 Followers
//!   4. commit 后 → apply_membership_change 更新本地 config
//!
//! Follower:
//!   1. handle_append_entries 收到 membership 条目
//!   2. 立即 apply_membership_change 更新本地 config（Cold → Cnew）
//!   3. 不进状态机 Apply（成员变更不修改存储引擎数据）
//! ```

use super::types::{ClusterConfig, NodeAddr, NodeId};

/// 成员变更类型
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembershipChangeKind {
    /// 添加节点
    AddNode,
    /// 移除节点
    RemoveNode,
}

/// 成员变更条目（Raft 日志载荷）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembershipChange {
    /// 变更类型
    pub kind: MembershipChangeKind,
    /// 目标节点
    pub node: NodeAddr,
}

impl MembershipChange {
    /// 创建添加节点变更
    pub fn add_node(node: NodeAddr) -> Self {
        Self {
            kind: MembershipChangeKind::AddNode,
            node,
        }
    }

    /// 创建移除节点变更
    pub fn remove_node(node: NodeAddr) -> Self {
        Self {
            kind: MembershipChangeKind::RemoveNode,
            node,
        }
    }

    /// 创建移除节点变更（仅凭 NodeId，从已有 ClusterConfig 中查找地址）
    pub fn remove_node_by_id(id: NodeId, config: &ClusterConfig) -> Option<Self> {
        config
            .nodes
            .iter()
            .find(|n| n.id == id)
            .map(|n| Self::remove_node(n.clone()))
    }

    /// 是否为添加节点
    pub fn is_add(&self) -> bool {
        matches!(self.kind, MembershipChangeKind::AddNode)
    }

    /// 是否为移除节点
    pub fn is_remove(&self) -> bool {
        matches!(self.kind, MembershipChangeKind::RemoveNode)
    }

    /// 目标节点 ID
    pub fn target_id(&self) -> NodeId {
        self.node.id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    fn make_node(id: u64, port: u16) -> NodeAddr {
        NodeAddr {
            id: NodeId::new(id),
            rpc_addr: format!("127.0.0.1:{}", port).parse::<SocketAddr>().unwrap(),
            internal_addr: None,
            rack_id: None,
        }
    }

    fn make_three_node_config() -> ClusterConfig {
        ClusterConfig::three_node(
            1,
            vec![make_node(1, 8001), make_node(2, 8002), make_node(3, 8003)],
        )
    }

    #[test]
    fn membership_change_constructors() {
        let node = make_node(4, 8004);
        let add = MembershipChange::add_node(node.clone());
        assert!(add.is_add());
        assert!(!add.is_remove());
        assert_eq!(add.target_id(), NodeId::new(4));

        let rem = MembershipChange::remove_node(node);
        assert!(!rem.is_add());
        assert!(rem.is_remove());
        assert_eq!(rem.target_id(), NodeId::new(4));
    }

    #[test]
    fn remove_node_by_id_lookup() {
        let config = make_three_node_config();
        let change = MembershipChange::remove_node_by_id(NodeId::new(2), &config);
        assert!(change.is_some());
        assert!(change.unwrap().is_remove());
    }

    #[test]
    fn remove_node_by_id_missing() {
        let config = make_three_node_config();
        let change = MembershipChange::remove_node_by_id(NodeId::new(99), &config);
        assert!(change.is_none());
    }

    #[test]
    fn cluster_config_apply_add_node() {
        let mut config = make_three_node_config();
        assert_eq!(config.node_count(), 3);
        assert_eq!(config.replication.majority(), 2);

        let new_node = make_node(4, 8004);
        let change = MembershipChange::add_node(new_node);
        let new_count = config.apply_membership_change(&change);

        assert_eq!(new_count, 4);
        assert_eq!(config.replication.majority(), 3); // 4/2+1 = 3
        assert!(!config.replication.is_single_node());
    }

    #[test]
    fn cluster_config_apply_remove_node() {
        let mut config = make_three_node_config();
        let change = MembershipChange::remove_node_by_id(NodeId::new(3), &config).unwrap();
        let new_count = config.apply_membership_change(&change);

        assert_eq!(new_count, 2);
        assert_eq!(config.replication.majority(), 2); // 2/2+1 = 2
        assert!(!config.replication.is_single_node());
    }

    #[test]
    fn cluster_config_apply_remove_to_single_node() {
        let mut config = make_three_node_config();
        // 移除两个节点 → 缩到 1 节点 → 自动进入单节点模式
        let c1 = MembershipChange::remove_node_by_id(NodeId::new(3), &config).unwrap();
        config.apply_membership_change(&c1);
        let c2 = MembershipChange::remove_node_by_id(NodeId::new(2), &config).unwrap();
        config.apply_membership_change(&c2);

        assert_eq!(config.node_count(), 1);
        assert!(config.replication.is_single_node());
    }

    #[test]
    fn cluster_config_apply_add_idempotent() {
        let mut config = make_three_node_config();
        let new_node = make_node(4, 8004);

        // 第一次添加成功
        let c1 = MembershipChange::add_node(new_node.clone());
        let count1 = config.apply_membership_change(&c1);
        assert_eq!(count1, 4);

        // 重复添加同一节点 → 幂等，不增长
        let c2 = MembershipChange::add_node(new_node);
        let count2 = config.apply_membership_change(&c2);
        assert_eq!(count2, 4);
    }

    #[test]
    fn validate_add_node_already_exists() {
        let config = make_three_node_config();
        let existing = make_node(1, 8001);
        let change = MembershipChange::add_node(existing);
        assert!(config.validate_membership_change(&change).is_err());
    }

    #[test]
    fn validate_remove_node_not_exists() {
        let config = make_three_node_config();
        let stranger = make_node(99, 8099);
        let change = MembershipChange::remove_node(stranger);
        assert!(config.validate_membership_change(&change).is_err());
    }

    #[test]
    fn validate_remove_last_node_rejected() {
        let mut config = ClusterConfig::single_node();
        config.nodes.push(make_node(1, 8001));
        config.replication.node_count = 1;
        config.replication.single_node = true;

        let change = MembershipChange::remove_node(make_node(1, 8001));
        assert!(config.validate_membership_change(&change).is_err());
    }

    #[test]
    fn validate_legal_operations() {
        let config = make_three_node_config();

        // 合法添加
        let add = MembershipChange::add_node(make_node(4, 8004));
        assert!(config.validate_membership_change(&add).is_ok());

        // 合法移除
        let rem = MembershipChange::remove_node_by_id(NodeId::new(2), &config).unwrap();
        assert!(config.validate_membership_change(&rem).is_ok());
    }
}
