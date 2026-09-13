use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::super::types::{NodeAddr, NodeId};
use super::builders::fnv_hash;
use super::types::{AffinityGroup, ShardConfig, ShardId, ShardMap, ShardPlacement, ShardStrategy};

// ShardRouter — 分片路由器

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
    ///
    /// CR-2026-09-08-P25：分片键 = 表名/亲和组 shard_key，**key 不混入哈希**。
    /// 原实现 `fnv(shard_key) ^ fnv(key)` 使同一张表的不同 key 路由到不同
    /// shard，直接破坏两个前提：
    /// ① P19（单表 scan 只读所在 shard）——merge_remote_scan 用 key=0 计算
    ///   shard，而点查/写入用 key=N 计算，两者路由到**不同** shard → 点查
    ///   转发到 shard A 的 leader，对端 scan 又转发 shard B 的 leader =
    ///   ping-pong 转发环（E2E P20 残留卡点的最终根因）；
    /// ② 数据完整性——同表数据被拆散到多个 shard，任何单 shard 读取都
    ///   只见部分行（scan(key=0) 恒丢其他 shard 的行）。
    /// key 参数保留（接口兼容 + 亲和组语义下未来可做行级分片），当前恒不参与。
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
        let hash = fnv_hash(shard_key_str.as_bytes());
        Some(ShardId(hash % shard_count))
    }

    /// 计算一组 (table, key) 涉及的分片数
    ///
    /// 返回 `1` 表示单分片事务（短路优化：无需 2PC）。
    pub fn count_distinct_shards(&self, operations: &[(String, i64)]) -> Option<usize> {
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
