//! 分布式核心类型定义
//!
//! 遵循 [plans/分布式.md §三](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 关键设计
//!
//! - `RaftLogEntry` 统一日志流：`term + index`（Raft 层）+ `WalEntry`（存储层载荷）
//! - 两个编号空间隐式映射：Raft (term, index) ↔ WAL LSN，通过持久化的 `last_applied` 桥接
//! - `AckLevel` 两级确认：`Majority`（RPO=0）vs `LeaderOnly`（高性能，可丢失）
//! - `ReplicationConfig` 三级优先级：请求级 > 表级 > 全局默认

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use crate::storage::wal::{TxnId, WalEntry, WalLsn};

// ────────────────────────────────────────────────────────────────────────────────
// 节点标识
// ────────────────────────────────────────────────────────────────────────────────

/// 节点 ID（集群内唯一）
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct NodeId(pub u64);

impl NodeId {
    pub const fn new(id: u64) -> Self {
        Self(id)
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "node-{}", self.0)
    }
}

impl From<u64> for NodeId {
    fn from(id: u64) -> Self {
        Self(id)
    }
}

/// 节点网络地址
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeAddr {
    pub id: NodeId,
    pub rpc_addr: SocketAddr,
    /// 内部通信地址（同一进程内使用，跳过网络栈）
    pub internal_addr: Option<SocketAddr>,
    /// D4：机架 ID（rack-aware 副本放置用）。None = 无机架信息，退化为 round-robin。
    pub rack_id: Option<String>,
}

impl NodeAddr {
    /// D4：便捷构造（rack_id = None）
    pub fn new(id: NodeId, rpc_addr: SocketAddr) -> Self {
        Self {
            id,
            rpc_addr,
            internal_addr: None,
            rack_id: None,
        }
    }

    /// D4：设置机架 ID（builder 风格）
    pub fn with_rack(mut self, rack_id: impl Into<String>) -> Self {
        self.rack_id = Some(rack_id.into());
        self
    }
}

/// 节点角色
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeRole {
    Leader,
    Follower,
    Candidate,
    /// Learner（无投票权，仅接收日志复制）
    ///
    /// Phase 3 无状态计算节点使用此角色：
    /// - 不参与 Leader 选举
    /// - 接收 Raft 日志复制（保持与 Leader 数据一致）
    /// - 可随时替换/重启（无状态）
    Learner,
}

impl NodeRole {
    pub fn is_leader(&self) -> bool {
        matches!(self, Self::Leader)
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// Raft 日志条目（统一日志流）
// ────────────────────────────────────────────────────────────────────────────────

/// Raft 日志条目 = (term, index) + WalEntry 载荷
///
/// 统一日志流设计：Raft Log **即** WAL。`WalEntry` 直接作为 Raft Log Entry 的载荷，
/// 避免 Raft Log + ARIES WAL 双写反模式。
///
/// 两个编号空间：
/// - **Raft 层**: `(term, index)` — 共识协议层，标识日志在 Raft 日志流中的位置
/// - **存储层**: `LSN` — `WalEntry.lsn`，标识本地 WAL 文件中的偏移
/// - **映射**: Raft Apply 时按 index 顺序写本地 WAL，LSN 由本地 WAL 分配器递增
///
/// ## 成员变更条目（P1-2）
///
/// 当 `membership` 为 `Some(_)` 时，此条目是 **成员变更条目**（Joint Consensus 简化版）：
/// - `wal_entry` 字段为占位（空 WalEntry），不进状态机 Apply
/// - Leader 在 commit 后调用 `ClusterConfig::apply_membership_change` 更新集群拓扑
/// - Follower 在收到 AppendEntries 时立即应用（Cold → Cnew 单步跳转）
#[derive(Debug, Clone)]
pub struct RaftLogEntry {
    /// Raft 任期号（由 Leader 分配）
    pub term: u64,
    /// Raft 日志序号（全局递增，从 1 开始）
    pub index: u64,
    /// 所属 shard（Multi-Raft：各 shard 日志索引空间独立，状态机 apply 去重
    /// 必须含 shard 维度，否则跨 shard 同 (index,term) 条目被误判重复而静默丢弃）
    pub shard_id: u64,
    /// 现有 ARIES WAL 条目（含 LSN、txn_id、table、key、data 等）
    pub wal_entry: WalEntry,
    /// 成员变更载荷（P1-2）：`Some(_)` 表示此条目是成员变更，`None` 表示普通数据条目
    pub membership: Option<super::membership::MembershipChange>,
}

impl RaftLogEntry {
    pub fn new(term: u64, index: u64, wal_entry: WalEntry) -> Self {
        Self {
            term,
            index,
            shard_id: 0, // 单 group 默认；Multi-Raft 路径由 replicate_batch 显式填充
            wal_entry,
            membership: None,
        }
    }

    /// 创建成员变更条目（P1-2）
    ///
    /// `wal_entry` 为占位（空 entry，仅用于 LSN 分配）；实际成员变更信息在 `membership` 字段。
    pub fn new_membership(
        term: u64,
        index: u64,
        change: super::membership::MembershipChange,
    ) -> Self {
        Self {
            term,
            index,
            // 成员变更条目同样默认 shard 0；Multi-Raft 路径由 replicate_batch 显式填充
            shard_id: 0,
            wal_entry: WalEntry::new(
                WalLsn(0),
                TxnId(
                    // LSN 由 ReplicationCoordinator 分配
                    0,
                ),
                WalLsn(0),
                crate::storage::wal::WalOpType::Checkpoint, // 占位：状态机会跳过
                String::new(),
                0,
                Vec::new(),
            ),
            membership: Some(change),
        }
    }

    /// 是否为成员变更条目
    pub fn is_membership_change(&self) -> bool {
        self.membership.is_some()
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 复制确认级别
// ────────────────────────────────────────────────────────────────────────────────

/// 复制确认级别（Plan34 破环#10 已下沉 `pks_common::types`；此处 re-export
/// 保持全库 `crate::distributed::types::AckLevel` / `crate::distributed::AckLevel`
/// 引用零改动）。hooks 域直引 common 定义，cfg(not(distributed)) fallback 已删。
pub use pks_common::types::AckLevel;

// ────────────────────────────────────────────────────────────────────────────────
// 复制配置
// ────────────────────────────────────────────────────────────────────────────────

/// 复制配置
///
/// 优先级：请求级覆盖 > 表级覆盖 > 全局默认。
#[derive(Debug, Clone)]
pub struct ReplicationConfig {
    /// 全局默认确认级别（未指定时为 `Majority`，安全优先）
    pub default_ack_level: AckLevel,
    /// 表级覆盖：table_name → AckLevel
    pub per_table_ack: HashMap<String, AckLevel>,
    /// 复制组内节点数（用于计算 majority：`nodes/2 + 1`）
    pub node_count: usize,
    /// Raft election timeout 下限（ms）
    pub election_timeout_min_ms: u64,
    /// Raft election timeout 上限（ms）
    pub election_timeout_max_ms: u64,
    /// Raft heartbeat interval（ms）
    pub heartbeat_interval_ms: u64,
    /// 单节点模式（1 节点，无 Follower）— 跳过所有 Raft 逻辑，passthrough
    pub single_node: bool,
}

impl Default for ReplicationConfig {
    fn default() -> Self {
        Self {
            default_ack_level: AckLevel::default(),
            per_table_ack: HashMap::new(),
            node_count: 1,
            election_timeout_min_ms: 150,
            election_timeout_max_ms: 300,
            heartbeat_interval_ms: 50,
            single_node: true,
        }
    }
}

impl ReplicationConfig {
    /// 三节点集群的典型配置
    pub fn three_node() -> Self {
        Self {
            node_count: 3,
            single_node: false,
            ..Default::default()
        }
    }

    /// 查询某表的有效 AckLevel（表级 > 全局默认）
    pub fn ack_level_for(&self, table: &str) -> AckLevel {
        self.per_table_ack
            .get(table)
            .copied()
            .unwrap_or(self.default_ack_level)
    }

    /// 跨表事务的 AckLevel（取最严格级别，木桶效应）
    pub fn ack_level_for_tables(&self, tables: &[&str]) -> AckLevel {
        let mut level = AckLevel::LeaderOnly;
        for t in tables {
            level = level.stricter(self.ack_level_for(t));
        }
        level
    }

    /// 计算多数派数量
    pub fn majority(&self) -> usize {
        self.node_count / 2 + 1
    }

    /// 是否为单节点模式（跳过所有 Raft 逻辑）
    pub fn is_single_node(&self) -> bool {
        self.single_node || self.node_count <= 1
    }

    pub fn election_timeout_min(&self) -> Duration {
        Duration::from_millis(self.election_timeout_min_ms)
    }

    pub fn election_timeout_max(&self) -> Duration {
        Duration::from_millis(self.election_timeout_max_ms)
    }

    pub fn heartbeat_interval(&self) -> Duration {
        Duration::from_millis(self.heartbeat_interval_ms)
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 集群配置
// ────────────────────────────────────────────────────────────────────────────────

/// 集群拓扑配置
#[derive(Debug, Clone)]
pub struct ClusterConfig {
    /// 本节点 ID
    pub local_id: NodeId,
    /// 集群内所有节点地址
    pub nodes: Vec<NodeAddr>,
    /// 复制配置
    pub replication: ReplicationConfig,
}

impl ClusterConfig {
    /// 单节点模式（嵌入式无复制）
    pub fn single_node() -> Self {
        Self {
            local_id: NodeId::new(1),
            nodes: Vec::new(),
            replication: ReplicationConfig::default(),
        }
    }

    /// 三节点集群
    pub fn three_node(local_id: u64, node_addrs: Vec<NodeAddr>) -> Self {
        let mut cfg = Self {
            local_id: NodeId::new(local_id),
            nodes: node_addrs,
            replication: ReplicationConfig::three_node(),
        };
        cfg.replication.node_count = cfg.nodes.len();
        cfg
    }

    /// 查找本地节点地址
    pub fn local_addr(&self) -> Option<&NodeAddr> {
        self.nodes.iter().find(|n| n.id == self.local_id)
    }

    /// 查找其他节点地址（用于 Raft 复制）
    pub fn peer_addrs(&self) -> Vec<&NodeAddr> {
        self.nodes
            .iter()
            .filter(|n| n.id != self.local_id)
            .collect()
    }

    /// 总节点数
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
    // ─── P1-2: 成员变更（Joint Consensus 简化版 — 单步成员变更） ───────────────

    /// 应用一次成员变更（Cold → Cnew 单步跳转）
    ///
    /// 单步成员变更的安全性来自 Diego Ongaro PhD §4.3：一次只增删一个节点时，
    /// majority(Cold) ∩ majority(Cnew) ≠ ∅，不会出现两个 quorum 在同一 term
    /// 各自决定的不一致问题，因此无需 Joint Consensus 的两阶段提交。
    ///
    /// 返回变更后的新节点数。
    pub fn apply_membership_change(
        &mut self,
        change: &super::membership::MembershipChange,
    ) -> usize {
        match change.kind {
            super::membership::MembershipChangeKind::AddNode => {
                if !self.nodes.iter().any(|n| n.id == change.node.id) {
                    self.nodes.push(change.node.clone());
                }
            }
            super::membership::MembershipChangeKind::RemoveNode => {
                self.nodes.retain(|n| n.id != change.node.id);
            }
        }
        self.replication.node_count = self.nodes.len();
        self.replication.single_node = self.nodes.len() <= 1;
        self.nodes.len()
    }

    /// 检查一次成员变更是否合法（单步成员变更约束）
    ///
    /// 返回 `Ok(())` 表示合法，返回 `Err(reason)` 表示拒绝。
    pub fn validate_membership_change(
        &self,
        change: &super::membership::MembershipChange,
    ) -> Result<(), String> {
        match change.kind {
            super::membership::MembershipChangeKind::AddNode => {
                if self.nodes.iter().any(|n| n.id == change.node.id) {
                    return Err(format!("node {} already exists", change.node.id));
                }
                Ok(())
            }
            super::membership::MembershipChangeKind::RemoveNode => {
                if !self.nodes.iter().any(|n| n.id == change.node.id) {
                    return Err(format!("node {} does not exist", change.node.id));
                }
                if self.nodes.len() <= 1 {
                    return Err(pks_common::i18n::msg(
                        "cannot remove the last node of the cluster",
                        &[],
                    ));
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ack_level_stricter() {
        assert_eq!(
            AckLevel::Majority.stricter(AckLevel::LeaderOnly),
            AckLevel::Majority
        );
        assert_eq!(
            AckLevel::LeaderOnly.stricter(AckLevel::Majority),
            AckLevel::Majority
        );
        assert_eq!(
            AckLevel::LeaderOnly.stricter(AckLevel::LeaderOnly),
            AckLevel::LeaderOnly
        );
    }

    #[test]
    fn replication_config_majority() {
        let cfg = ReplicationConfig::three_node();
        assert_eq!(cfg.majority(), 2);
        assert!(!cfg.is_single_node());
    }

    #[test]
    fn replication_config_single_node() {
        let cfg = ReplicationConfig::default();
        assert!(cfg.is_single_node());
        assert_eq!(cfg.majority(), 1);
    }

    #[test]
    fn ack_level_for_tables_cross_table_transaction() {
        let mut cfg = ReplicationConfig::default();
        cfg.per_table_ack
            .insert("orders".into(), AckLevel::Majority);
        cfg.per_table_ack
            .insert("logs".into(), AckLevel::LeaderOnly);

        // 跨表事务取最严格级别
        assert_eq!(
            cfg.ack_level_for_tables(&["orders", "logs"]),
            AckLevel::Majority
        );
    }

    #[test]
    fn cluster_config_single_node() {
        let cfg = ClusterConfig::single_node();
        assert_eq!(cfg.local_id, NodeId::new(1));
        assert!(cfg.replication.is_single_node());
    }
}
