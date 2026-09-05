//! Phase 2: Multi-Raft 分片路由器
//!
//! 遵循 [plans/分布式.md §三-3.2](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 核心设计
//!
//! - **ShardRouter**：根据 table + shard_key + 分片策略 → target (ShardId, NodeId)
//! - **亲和性分片**：相关表同分片，JOIN 零跨网络
//! - **默认策略**：未配置亲和组 → 按主键哈希分片
//! - **与 Phase 1 兼容**：Phase 1 单分片扩展为 Phase 2 多分片时，ShardRouter 插入 RemoteShardBackend
//!
//! ## 使用方式
//!
//! ```rust
//! let router = ShardRouter::new(ShardConfig::default(), shard_map, affinity_groups);
//! let (shard_id, leader_node) = router.route("users", 42);
//! ```

use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::distributed::types::{NodeAddr, NodeId};

// ────────────────────────────────────────────────────────────────────────────────
// 分片标识
// ────────────────────────────────────────────────────────────────────────────────

/// 分片 ID（集群内唯一）
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct ShardId(pub u32);

impl ShardId {
    pub const fn new(id: u32) -> Self {
        Self(id)
    }
}

impl std::fmt::Display for ShardId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "shard-{}", self.0)
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 分片策略
// ────────────────────────────────────────────────────────────────────────────────

/// 分片策略
///
/// | 策略 | 适用场景 | 优点 | 缺点 |
/// |------|---------|------|------|
/// | **Hash**（默认） | OLTP、随机写入 | 负载均衡 | 范围查询需全分片扫描 |
/// | **Range** | 时序数据、日志 | 范围查询高效 | 热点写入（最新分片） |
/// | **Affinity** | 有外键关联的表组 | JOIN 零跨网络 | 需手动指定亲和组 |
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum ShardStrategy {
    /// 哈希分片：key % shard_count
    #[default]
    Hash,
    /// 范围分片：按 key 范围分配
    Range,
}

// ────────────────────────────────────────────────────────────────────────────────
// 分片配置
// ────────────────────────────────────────────────────────────────────────────────

/// 分片配置
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ShardConfig {
    /// 分片总数（默认 4）
    pub shard_count: u32,
    /// 分片键（默认 "id"）
    pub shard_key: String,
    /// 分片策略（默认 Hash）
    pub strategy: ShardStrategy,
    /// 每个分片的副本数（默认 3）
    pub replication_factor: usize,
}

impl Default for ShardConfig {
    fn default() -> Self {
        Self {
            shard_count: 4,
            shard_key: "id".to_string(),
            strategy: ShardStrategy::default(),
            replication_factor: 3,
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 亲和性分片组
// ────────────────────────────────────────────────────────────────────────────────

/// 亲和性分片组
///
/// 组内所有表共享同一个分片键，确保相关表数据落在同一节点。
/// 覆盖 90%+ 业务场景（同一个用户的数据操作）。
#[derive(Debug, Clone)]
pub struct AffinityGroup {
    /// 共享的分片键名（如 "user_id"）
    pub shard_key: String,
    /// 组内表名列表
    pub tables: Vec<String>,
}

impl AffinityGroup {
    pub fn new(shard_key: impl Into<String>, tables: Vec<String>) -> Self {
        Self {
            shard_key: shard_key.into(),
            tables,
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 分片映射表
// ────────────────────────────────────────────────────────────────────────────────

/// 分片放置信息
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ShardPlacement {
    /// 分片 ID
    pub shard_id: ShardId,
    /// 该分片的 Leader 节点
    pub leader: NodeId,
    /// 该分片的 Follower 节点列表
    pub followers: Vec<NodeId>,
    /// D4：该分片所在机架（rack-aware 放置策略用）。None = 无机架信息。
    #[serde(default)]
    pub rack_id: Option<String>,
}

impl ShardPlacement {
    pub fn new(shard_id: ShardId, leader: NodeId, followers: Vec<NodeId>) -> Self {
        Self {
            shard_id,
            leader,
            followers,
            rack_id: None,
        }
    }
}

/// 分片映射表
///
/// 全局元数据，由 Raft 共识集群管理。
/// 每个路由节点本地缓存，通过 Lease 保证一致性。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ShardMap {
    /// shard_id → 放置信息
    pub placements: HashMap<ShardId, ShardPlacement>,
}

impl ShardMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// 插入一个分片放置
    pub fn insert(&mut self, placement: ShardPlacement) {
        self.placements.insert(placement.shard_id, placement);
    }

    /// 查找分片的 Leader 节点
    pub fn leader_of(&self, shard_id: ShardId) -> Option<NodeId> {
        self.placements.get(&shard_id).map(|p| p.leader)
    }

    /// 查找分片的所有成员节点
    pub fn members_of(&self, shard_id: ShardId) -> Vec<NodeId> {
        self.placements.get(&shard_id).map_or(Vec::new(), |p| {
            let mut members = vec![p.leader];
            members.extend(p.followers.iter().copied());
            members
        })
    }

    /// 所有分片 ID 列表
    pub fn shard_ids(&self) -> Vec<ShardId> {
        self.placements.keys().copied().collect()
    }
}

// ────────────────────────────────────────────────────────────────────────────────
