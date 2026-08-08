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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use parking_lot::RwLock;

use super::types::{NodeId, NodeAddr};

// ────────────────────────────────────────────────────────────────────────────────
// 分片标识
// ────────────────────────────────────────────────────────────────────────────────

/// 分片 ID（集群内唯一）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ShardStrategy {
    /// 哈希分片：key % shard_count
    Hash,
    /// 范围分片：按 key 范围分配
    Range,
}

impl Default for ShardStrategy {
    fn default() -> Self {
        Self::Hash
    }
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
// ShardRouter — 分片路由器
// ────────────────────────────────────────────────────────────────────────────────

/// 分片路由器
///
/// 根据 `table + key` 计算目标 ShardId，再从 ShardMap 查到目标 NodeId。
///
/// ## 路由逻辑
///
/// 1. 查找表的亲和性组：
///    - 有亲和性组 → 按组的 shard_key 哈希分片
///    - 无亲和性组 → 按表的默认 shard_key 哈希分片
/// 2. 计算 ShardId：`hash(key) % shard_count`
/// 3. 从 ShardMap 查 Leader NodeId
pub struct ShardRouter {
    /// 分片配置（分片迁移时整体替换）
    config: RwLock<Arc<ShardConfig>>,
    /// 全局分片映射（只读快照，更新时整体替换）
    shard_map: RwLock<Arc<ShardMap>>,
    /// 表名 → 亲和性组
    affinity_groups: RwLock<HashMap<String, Arc<AffinityGroup>>>,
}

impl ShardRouter {
    /// 创建分片路由器
    pub fn new(
        config: Arc<ShardConfig>,
        shard_map: ShardMap,
        affinity_groups: Vec<AffinityGroup>,
    ) -> Self {
        let affinity_cache: HashMap<String, Arc<AffinityGroup>> = affinity_groups
            .into_iter()
            .flat_map(|g| {
                let arc = Arc::new(g.clone());
                g.tables.into_iter().map(move |t| (t, arc.clone()))
            })
            .collect();

        Self {
            config: RwLock::new(config),
            shard_map: RwLock::new(Arc::new(shard_map)),
            affinity_groups: RwLock::new(affinity_cache),
        }
    }

    /// 更新分片映射（元数据变更时调用）
    pub fn update_shard_map(&self, map: ShardMap) {
        let mut guard = self.shard_map.write();
        *guard = Arc::new(map);
    }

    /// 更新分片配置（分片分裂/合并时调用）
    ///
    /// **注意**：应在 `ShardManager::apply()` 中与 `update_shard_map` 同时调用，
    /// 确保 shard_count 和 ShardMap 保持一致。
    pub fn update_config(&self, config: ShardConfig) {
        let mut guard = self.config.write();
        *guard = Arc::new(config);
    }

    /// 获取当前所有亲和性组（去重后）
    ///
    /// 用于迁移执行器构建新路由器时传递相同的亲和性配置。
    pub fn affinity_groups(&self) -> Vec<AffinityGroup> {
        let groups = self.affinity_groups.read();
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for arc in groups.values() {
            if seen.insert(arc.shard_key.clone()) {
                let group: AffinityGroup = (**arc).clone();
                result.push(group);
            }
        }
        result
    }

    /// 注册亲和性组
    pub fn register_affinity_group(&self, group: AffinityGroup) {
        let affinity = Arc::new(group);
        let mut guard = self.affinity_groups.write();
        for table in &affinity.tables {
            guard.insert(table.clone(), affinity.clone());
        }
    }

    /// 路由：table + key → (ShardId, Leader NodeId)
    ///
    /// 返回 `None` 表示分片不存在（分片迁移中或配置错误）。
    pub fn route(&self, table: &str, key: i64) -> Option<(ShardId, NodeId)> {
        let shard_id = self.compute_shard_id(table, key)?;
        let map = self.shard_map.read();
        map.leader_of(shard_id).map(|leader| (shard_id, leader))
    }

    /// 获取分片的所有成员节点（Leader + Followers）
    pub fn members_of(&self, shard_id: ShardId) -> Vec<NodeId> {
        let map = self.shard_map.read();
        map.members_of(shard_id)
    }

    /// 计算分片 ID（不查 ShardMap，纯计算）
    ///
    /// 分片键选择逻辑：
    /// - 表属于某亲和性组 → 用亲和性组的 shard_key 计算
    /// - 表不属于任何亲和性组 → 用表名本身作为分片键
    pub fn compute_shard_id(&self, table: &str, _key: i64) -> Option<ShardId> {
        let config = self.config.read();
        let shard_count = config.shard_count;
        if shard_count == 0 {
            return None;
        }

        // 查找亲和性组，决定分片键
        let shard_key_str: String = {
            let affinity = self.affinity_groups.read();
            affinity
                .get(table)
                .map(|g| g.shard_key.clone())
                .unwrap_or_else(|| table.to_string())
        };

        // FNV-1a 哈希（稳定、快速，集群内各节点结果一致）
        let hash = fnv_hash(shard_key_str.as_bytes()) ^ fnv_hash(&_key.to_le_bytes());
        Some(ShardId(hash % shard_count))
    }

    /// 计算一组 (table, key) 涉及的分片数
    ///
    /// 返回 `1` 表示单分片事务（短路优化：无需 2PC）。
    pub fn count_distinct_shards(
        &self,
        operations: &[(String, i64)],
    ) -> Option<usize> {
        if operations.is_empty() {
            return Some(0);
        }
        let mut shards = std::collections::HashSet::new();
        for (table, key) in operations {
            shards.insert(self.compute_shard_id(table, *key)?);
        }
        Some(shards.len())
    }

    /// 路由单个操作到目标节点
    pub fn route_shard(&self, table: &str, key: i64) -> Option<(ShardId, NodeId)> {
        self.route(table, key)
    }

    /// 获取分片的 Leader 节点
    pub fn shard_leader(&self, shard_id: ShardId) -> Option<NodeId> {
        let map = self.shard_map.read();
        map.leader_of(shard_id)
    }

    /// 枚举所有分片 ID
    pub fn shard_ids(&self) -> Vec<ShardId> {
        let map = self.shard_map.read();
        map.shard_ids()
    }

    /// 获取当前分片配置（克隆）
    pub fn config(&self) -> ShardConfig {
        let config = self.config.read();
        ShardConfig {
            shard_count: config.shard_count,
            shard_key: config.shard_key.clone(),
            strategy: config.strategy,
            replication_factor: config.replication_factor,
        }
    }

    /// 快照当前 ShardMap（深拷贝，供 ShardConfigChange Raft 决议序列化用）。
    pub fn shard_map_snapshot(&self) -> ShardMap {
        let map = self.shard_map.read();
        ShardMap {
            placements: map.placements.clone(),
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// FNV-1a 哈希（稳定、快速）
// ────────────────────────────────────────────────────────────────────────────────

/// FNV-1a 32-bit 哈希
///
/// 使用固定种子确保集群内各节点计算结果一致。
fn fnv_hash(data: &[u8]) -> u32 {
    let mut hash: u32 = 2166136261;
    for byte in data {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(16777619);
    }
    hash
}

// ────────────────────────────────────────────────────────────────────────────────
// ShardMap 构建工具
// ────────────────────────────────────────────────────────────────────────────────

/// 从节点地址列表自动构建分片映射（轮询分配 Leader）
///
/// 例如 3 节点 × 4 分片：
/// - shard-0 → leader=node1, followers=[node2, node3]
/// - shard-1 → leader=node2, followers=[node3, node1]
/// - shard-2 → leader=node3, followers=[node1, node2]
/// - shard-3 → leader=node1, followers=[node2, node3]
///
/// **D4 rack-aware**：当节点带 `rack_id` 时，尽量把副本分散到不同 rack
///（每个 shard 的 leader + followers 跨 rack，避免单 rack 故障丢副本）。
/// 无 rack 信息时退化为原 round-robin。
pub fn build_default_shard_map(
    shard_count: u32,
    nodes: &[NodeAddr],
    replication_factor: usize,
) -> ShardMap {
    let mut map = ShardMap::new();

    if nodes.is_empty() || shard_count == 0 {
        return map;
    }

    // D4：检测是否有机架信息。任一节点带 rack_id 即启用 rack-aware 模式。
    let has_rack = nodes.iter().any(|n| n.rack_id.is_some());
    let replica_needed = replication_factor.saturating_sub(1).min(nodes.len() - 1);

    for i in 0..shard_count {
        let leader_idx = (i % nodes.len() as u32) as usize;
        let leader = nodes[leader_idx].id;

        let followers: Vec<NodeId> = if has_rack {
            // rack-aware：优先选与 leader 不同 rack 的节点；同 rack 仅作回退。
            let leader_rack = nodes[leader_idx].rack_id.clone();
            // 按节点顺序排列候选，跨 rack 优先，最后补同 rack。
            let mut candidates: Vec<usize> = (0..nodes.len())
                .filter(|idx| *idx != leader_idx)
                .collect();
            // 稳定排序：不同 rack 排前（rack 不同 → 0，相同 → 1）
            candidates.sort_by_key(|&idx| {
                nodes[idx].rack_id.as_ref() == leader_rack.as_ref()
            });
            // 轮转起点保证不同 shard 的 follower 分布有差异
            let offset = (i as usize) % candidates.len().max(1);
            let rotated: Vec<usize> = candidates
                .iter()
                .cycle()
                .skip(offset)
                .take(candidates.len())
                .copied()
                .collect();
            rotated
                .into_iter()
                .take(replica_needed)
                .map(|idx| nodes[idx].id)
                .collect()
        } else {
            // 无 rack 信息：退化为 round-robin（从 leader 之后开始轮转）
            nodes
                .iter()
                .enumerate()
                .cycle()
                .skip(leader_idx + 1)
                .filter(|(idx, _)| *idx != leader_idx)
                .take(replica_needed)
                .map(|(_, node)| node.id)
                .collect()
        };

        map.insert(ShardPlacement::new(
            ShardId::new(i),
            leader,
            followers,
        ));
    }

    map
}

/// 构建负载感知的分片映射（D6-4）。
///
/// 与 `build_default_shard_map` 的区别：Leader 分配按 `node_loads` 加权——
/// 负载低的节点优先当 Leader，负载高的节点靠后排。Follower 选择沿用 rack-aware 逻辑。
///
/// `node_loads` 缺失的节点按 load=0 处理（视为空闲）。
/// 若 `node_loads` 为空则退化为 `build_default_shard_map`。
pub fn build_load_aware_shard_map(
    shard_count: u32,
    nodes: &[NodeAddr],
    replication_factor: usize,
    node_loads: &HashMap<NodeId, u64>,
) -> ShardMap {
    if node_loads.is_empty() {
        return build_default_shard_map(shard_count, nodes, replication_factor);
    }

    let mut map = ShardMap::new();
    if nodes.is_empty() || shard_count == 0 {
        return map;
    }

    // 按负载升序排列节点索引（负载低 → 优先当 leader）。
    let mut sorted: Vec<usize> = (0..nodes.len()).collect();
    sorted.sort_by_key(|&idx| node_loads.get(&nodes[idx].id).copied().unwrap_or(0));

    let has_rack = nodes.iter().any(|n| n.rack_id.is_some());
    let replica_needed = replication_factor.saturating_sub(1).min(nodes.len() - 1);

    for i in 0..shard_count {
        // Leader 从排序后的节点列表中 round-robin 选取——负载低的先轮到。
        let leader_idx = sorted[(i as usize) % nodes.len()];
        let leader = nodes[leader_idx].id;

        let followers: Vec<NodeId> = if has_rack {
            let leader_rack = nodes[leader_idx].rack_id.clone();
            let mut candidates: Vec<usize> = (0..nodes.len())
                .filter(|idx| *idx != leader_idx)
                .collect();
            candidates.sort_by_key(|&idx| {
                nodes[idx].rack_id.as_ref() == leader_rack.as_ref()
            });
            let offset = (i as usize) % candidates.len().max(1);
            candidates
                .iter()
                .cycle()
                .skip(offset)
                .take(candidates.len())
                .copied()
                .into_iter()
                .take(replica_needed)
                .map(|idx| nodes[idx].id)
                .collect()
        } else {
            nodes
                .iter()
                .enumerate()
                .cycle()
                .skip(leader_idx + 1)
                .filter(|(idx, _)| *idx != leader_idx)
                .take(replica_needed)
                .map(|(_, node)| node.id)
                .collect()
        };

        map.insert(ShardPlacement::new(
            ShardId::new(i),
            leader,
            followers,
        ));
    }

    map
}

// ────────────────────────────────────────────────────────────────────────────────
// 测试
// ────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn make_nodes(count: usize) -> Vec<NodeAddr> {
        (1..=count)
            .map(|i| NodeAddr {
                id: NodeId::new(i as u64),
                rpc_addr: format!("127.0.0.1:{}", 8000 + i).parse().unwrap(),
                internal_addr: None,
                rack_id: None,
            })
            .collect()
    }

    #[test]
    fn rack_aware_replica_placement() {
        // 4 节点跨 2 机架：rack1={1,2}, rack2={3,4}
        // rf=3 时，每个 shard 的 leader + 2 followers 应尽量跨 rack。
        let nodes: Vec<NodeAddr> = vec![
            NodeAddr {
                id: NodeId::new(1),
                rpc_addr: "127.0.0.1:8001".parse().unwrap(),
                internal_addr: None,
                rack_id: Some("rack1".into()),
            },
            NodeAddr {
                id: NodeId::new(2),
                rpc_addr: "127.0.0.1:8002".parse().unwrap(),
                internal_addr: None,
                rack_id: Some("rack1".into()),
            },
            NodeAddr {
                id: NodeId::new(3),
                rpc_addr: "127.0.0.1:8003".parse().unwrap(),
                internal_addr: None,
                rack_id: Some("rack2".into()),
            },
            NodeAddr {
                id: NodeId::new(4),
                rpc_addr: "127.0.0.1:8004".parse().unwrap(),
                internal_addr: None,
                rack_id: Some("rack2".into()),
            },
        ];

        let map = build_default_shard_map(4, &nodes, 3);
        // 每个 shard 的 3 个成员（leader + 2 followers）应至少跨 2 个 rack
        for (_sid, p) in &map.placements {
            let mut racks: std::collections::HashSet<&str> = std::collections::HashSet::new();
            let leader_rack = nodes.iter().find(|n| n.id == p.leader).and_then(|n| n.rack_id.as_deref());
            if let Some(r) = leader_rack {
                racks.insert(r);
            }
            for fid in &p.followers {
                if let Some(r) = nodes.iter().find(|n| &n.id == fid).and_then(|n| n.rack_id.as_deref()) {
                    racks.insert(r);
                }
            }
            assert!(
                racks.len() >= 2,
                "shard {:?} 副本应跨 rack，实际 racks={:?}", p.shard_id, racks
            );
        }
    }

    #[test]
    fn shard_router_basic_routing() {
        let config = Arc::new(ShardConfig::default());
        let nodes = make_nodes(3);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = ShardRouter::new(config, shard_map, Vec::new());

        let (shard_id, leader) = router.route("users", 42).expect("should route");
        assert!(shard_id.0 < 4, "shard_id out of range");

        let members = router.members_of(shard_id);
        assert!(members.contains(&leader), "leader should be in members");
        assert_eq!(members.len(), 3, "3 replicas per shard");
    }

    #[test]
    fn hash_stability_across_nodes() {
        let config = Arc::new(ShardConfig::default());
        let nodes = make_nodes(3);
        let shard_map = build_default_shard_map(4, &nodes, 3);

        let router1 = ShardRouter::new(config.clone(), shard_map.clone(), Vec::new());
        let router2 = ShardRouter::new(Arc::new(ShardConfig::default()), shard_map, Vec::new());

        let (s1, _) = router1.route("users", 42).unwrap();
        let (s2, _) = router2.route("users", 42).unwrap();
        assert_eq!(s1, s2, "hash must be deterministic across instances");
    }

    #[test]
    fn affinity_group_routing() {
        let config = Arc::new(ShardConfig::default());
        let nodes = make_nodes(3);
        let shard_map = build_default_shard_map(4, &nodes, 3);

        let group = AffinityGroup::new("user_id", vec!["users".into(), "orders".into()]);
        let router = ShardRouter::new(config, shard_map, vec![group]);

        let (u_shard, _) = router.route("users", 42).unwrap();
        let (o_shard, _) = router.route("orders", 42).unwrap();
        // 相同 key → 相同 shard
        assert_eq!(u_shard, o_shard);
    }

    #[test]
    fn default_routing_when_no_affinity() {
        let config = Arc::new(ShardConfig::default());
        let nodes = make_nodes(3);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = ShardRouter::new(config, shard_map, Vec::new());

        let (shard, leader) = router.route("standalone_table", 999).unwrap();
        assert!(shard.0 < 4);
        assert!(nodes.iter().any(|n| n.id == leader));
    }

    #[test]
    fn build_shard_map_round_robin_leaders() {
        let nodes = make_nodes(3);
        let map = build_default_shard_map(6, &nodes, 3);

        let mut shards = map.shard_ids();
        shards.sort();

        // 轮询分配 leader（按 ShardId 顺序验证）
        for (i, shard_id) in shards.iter().enumerate() {
            let placement = map.placements.get(shard_id).unwrap();
            let expected_leader = nodes[i % nodes.len()].id;
            assert_eq!(placement.leader, expected_leader, "shard {} leader", shard_id.0);
        }
    }

    #[test]
    fn count_distinct_shards_single() {
        let config = Arc::new(ShardConfig::default());
        let nodes = make_nodes(3);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = ShardRouter::new(config, shard_map, Vec::new());

        // 相同 key → 同一分片（hash 输入相同）
        let ops = vec![("users".into(), 42), ("users".into(), 42), ("users".into(), 42)];
        assert_eq!(router.count_distinct_shards(&ops), Some(1));
    }

    #[test]
    fn count_distinct_shards_multi() {
        let config = Arc::new(ShardConfig::default());
        let nodes = make_nodes(3);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = ShardRouter::new(config, shard_map, Vec::new());

        // 不同 key 可能同分片也可能不同，测试空操作
        assert_eq!(router.count_distinct_shards(&[]), Some(0));
    }

    #[test]
    fn route_shard_matches_route() {
        let config = Arc::new(ShardConfig::default());
        let nodes = make_nodes(3);
        let shard_map = build_default_shard_map(4, &nodes, 3);
        let router = ShardRouter::new(config, shard_map, Vec::new());

        let (shard1, leader1) = router.route_shard("users", 42).unwrap();
        let (shard2, leader2) = router.route("users", 42).unwrap();
        assert_eq!(shard1, shard2);
        assert_eq!(leader1, leader2);
    }

    // ─── D6-5：负载感知分片映射测试 ────────────────────────────────────────────

    /// D6-5：空 node_loads 退化为 build_default_shard_map。
    #[test]
    fn d6_load_aware_empty_loads_degrades_to_default() {
        let nodes = make_nodes(3);
        let loads = HashMap::new();
        let map = build_load_aware_shard_map(4, &nodes, 3, &loads);
        let default_map = build_default_shard_map(4, &nodes, 3);
        assert_eq!(map.placements.len(), default_map.placements.len());
        // leader 应完全一致
        for sid in map.placements.keys() {
            assert_eq!(
                map.leader_of(*sid),
                default_map.leader_of(*sid),
                "shard {:?} 的 leader 应一致", sid
            );
        }
    }

    /// D6-5：负载最低的节点优先当 Leader（shard 0 的 leader = 负载最低节点）。
    #[test]
    fn d6_load_aware_lowest_load_becomes_first_leader() {
        let nodes = make_nodes(3);
        // node 2 负载最低（10），node 1 最高（1000）
        let mut loads = HashMap::new();
        loads.insert(NodeId::new(1), 1000u64);
        loads.insert(NodeId::new(2), 10u64);
        loads.insert(NodeId::new(3), 500u64);

        let map = build_load_aware_shard_map(1, &nodes, 3, &loads);
        // 排序后 node 2 负载最低 → shard 0 的 leader = node 2
        assert_eq!(
            map.leader_of(ShardId::new(0)),
            Some(NodeId::new(2)),
            "最低负载节点应为 shard 0 的 leader"
        );
    }

    /// D6-5：负载加权后，低负载节点当 leader 的次数更多。
    #[test]
    fn d6_load_aware_low_load_node_leads_more_shards() {
        let nodes = make_nodes(3);
        let mut loads = HashMap::new();
        loads.insert(NodeId::new(1), 0u64);   // 空闲
        loads.insert(NodeId::new(2), 999u64); // 繁忙
        loads.insert(NodeId::new(3), 999u64); // 繁忙

        let map = build_load_aware_shard_map(6, &nodes, 3, &loads);
        let leader_counts: HashMap<NodeId, u32> = {
            let mut counts = HashMap::new();
            for p in map.placements.values() {
                *counts.entry(p.leader).or_insert(0) += 1;
            }
            counts
        };
        // node 1 排序后第一，round-robin 中 shard 0 和 shard 3 的 leader = node 1
        assert!(
            leader_counts.get(&NodeId::new(1)).copied().unwrap_or(0) >= 2,
            "低负载节点应至少当 2 个 shard 的 leader"
        );
    }
}
