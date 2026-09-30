use super::{MigrationPlan, MigrationStep};
use crate::distributed::shard_router::{
    AffinityGroup, ShardConfig, ShardId, ShardRouter, build_load_aware_shard_map,
};
use crate::distributed::types::{ClusterConfig, NodeId};
use crate::error::{PksError, PksResult};
use std::collections::HashMap;
use std::sync::Arc;

// ────────────────────────────────────────────────────────────────────────────────
// 分片管理器
// ────────────────────────────────────────────────────────────────────────────────

/// 分片分裂/合并管理器
///
/// 负责计算元数据变更（ShardConfig + ShardMap）和生成迁移计划。
/// 实际的数据迁移由调用方（DsqpExecutor 或 admin API）执行。
pub struct ShardManager;

impl ShardManager {
    /// 分片数上限（防止元数据爆炸 + shard_coordinators 内存泄漏）。
    pub const MAX_SHARD_COUNT: u32 = 1024;

    /// 计算分裂计划：将 shard_count 翻倍
    ///
    /// **前提**：当前 `shard_count > 0`。
    ///
    /// 返回新的 ShardConfig + ShardMap + 迁移步骤。
    /// 调用方负责：
    /// 1. 通过共识广播新 ShardConfig + ShardMap
    /// 2. 执行迁移步骤（扫描旧分片 → 写入新分片）
    /// 3. 切换 ShardRouter 到新配置
    pub fn plan_split(
        router: &ShardRouter,
        cluster: &ClusterConfig,
        affinity_groups: &[AffinityGroup],
        tables: &[String],
    ) -> PksResult<MigrationPlan> {
        let old_count = router.config().shard_count;
        if old_count == 0 {
            return Err(PksError::Internal(
                pks_common::i18n::msg("shard split failed: current shard_count is 0", &[]).into(),
            ));
        }

        let new_count = old_count * 2;
        if new_count > Self::MAX_SHARD_COUNT {
            return Err(PksError::Internal(pks_common::i18n::msg(
                "shard split failed: target shard_count={0} exceeds cap {1}",
                &[&new_count.to_string(), &Self::MAX_SHARD_COUNT.to_string()],
            )));
        }
        // split 不读负载（纯分裂，Leader 分布应保持稳定）
        Self::build_migration_plan(
            router,
            new_count,
            cluster,
            affinity_groups,
            tables,
            &HashMap::new(),
        )
    }

    /// 计算合并计划：将 shard_count 减半
    ///
    /// **前提**：当前 `shard_count >= 2`。
    pub fn plan_merge(
        router: &ShardRouter,
        cluster: &ClusterConfig,
        affinity_groups: &[AffinityGroup],
        tables: &[String],
    ) -> PksResult<MigrationPlan> {
        let old_count = router.config().shard_count;
        if old_count < 2 {
            return Err(PksError::Internal(pks_common::i18n::msg(
                "shard merge failed: current shard_count={0} < 2, cannot halve",
                &[&old_count.to_string()],
            )));
        }

        let new_count = old_count / 2;
        // merge 不读负载（纯合并，Leader 分布应保持稳定）
        Self::build_migration_plan(
            router,
            new_count,
            cluster,
            affinity_groups,
            tables,
            &HashMap::new(),
        )
    }

    /// 计算手动重平衡计划：调整到指定 shard_count。
    ///
    /// `node_loads` 为各节点当前请求负载——负载低的优先当 Leader（D6-4）。
    /// 传空 HashMap 退化为 round-robin。
    pub fn plan_rebalance(
        router: &ShardRouter,
        cluster: &ClusterConfig,
        affinity_groups: &[AffinityGroup],
        tables: &[String],
        target_count: u32,
        node_loads: &HashMap<NodeId, u64>,
    ) -> PksResult<MigrationPlan> {
        if target_count == 0 {
            return Err(PksError::Internal(
                pks_common::i18n::msg("rebalance failed: target_count must not be 0", &[]).into(),
            ));
        }
        if target_count > Self::MAX_SHARD_COUNT {
            return Err(PksError::Internal(pks_common::i18n::msg(
                "rebalance failed: target shard_count={0} exceeds cap {1}",
                &[&target_count.to_string(), &Self::MAX_SHARD_COUNT.to_string()],
            )));
        }
        Self::build_migration_plan(
            router,
            target_count,
            cluster,
            affinity_groups,
            tables,
            node_loads,
        )
    }

    /// 构建迁移计划的核心逻辑
    ///
    /// 统一检测两种数据移动需求：
    /// 1. **shard_count 变更**（分裂/合并）：key 的 hash%count 映射到不同分片
    /// 2. **Leader 变更**（rebalance）：相同 shard_id 但 Leader 节点不同，数据需物理搬移
    fn build_migration_plan(
        router: &ShardRouter,
        new_count: u32,
        cluster: &ClusterConfig,
        affinity_groups: &[AffinityGroup],
        tables: &[String],
        node_loads: &HashMap<NodeId, u64>,
    ) -> PksResult<MigrationPlan> {
        let old_config = router.config();

        // 1. 构建新配置
        let new_config = ShardConfig {
            shard_count: new_count,
            shard_key: old_config.shard_key.clone(),
            strategy: old_config.strategy,
            replication_factor: old_config.replication_factor,
        };

        // 2. 构建新分片映射（负载感知 Leader 分配——D6-4）
        let new_map = build_load_aware_shard_map(
            new_count,
            &cluster.nodes,
            new_config.replication_factor,
            node_loads,
        );

        // 3. 构建临时新路由器（用于计算新分片 + Leader）
        let new_router = ShardRouter::new(
            Arc::new(new_config.clone()),
            new_map.clone(),
            affinity_groups.to_vec(),
        );

        // 4. 采样检测数据移动需求
        //
        // 对每张表的每个 key，比较 (old_shard, old_leader) vs (new_shard, new_leader)。
        // 只要 Leader 节点不同（无论 shard_id 是否变化），数据就需要物理搬移。
        let old_count = old_config.shard_count;
        let mut steps: Vec<MigrationStep> = Vec::new();

        for table in tables {
            // 采样足够多的 key 覆盖所有分片对
            // 1024 个 key × hash%count 能覆盖到绝大多数 (from, to) 组合
            let sample_range = std::cmp::max(1024, (old_count.max(new_count) * 64) as i64);
            let sample_keys: Vec<i64> = (0..sample_range).collect();
            let mut moves: HashMap<(ShardId, ShardId), NodeId> = HashMap::new();

            for key in &sample_keys {
                let old_shard = router.compute_shard_id(table, *key);
                let new_route = new_router.route(table, *key);

                if let (Some(old_shard), Some((new_shard, new_leader))) = (old_shard, new_route) {
                    let old_leader = router.shard_leader(old_shard);
                    // Leader 节点变化 → 数据需要搬移（无论 shard_id 是否变化）
                    if old_leader.is_some_and(|old| old != new_leader) {
                        moves.insert((old_shard, new_shard), new_leader);
                    }
                }
            }

            for ((from_shard, to_shard), to_leader) in moves {
                steps.push(MigrationStep {
                    table: table.clone(),
                    from_shard,
                    to_shard,
                    to_leader,
                });
            }
        }

        Ok(MigrationPlan {
            new_config,
            new_map,
            steps,
        })
    }

    /// 应用迁移计划到 ShardRouter（元数据切换）
    ///
    /// **必须在数据迁移完成后调用**。此方法同时更新 ShardMap 和 ShardConfig，
    /// 确保 shard_count 与分片映射保持一致。
    ///
    /// 典型流程：
    /// 1. `MigrationExecutor::execute(plan)` — 搬移数据
    /// 2. `ShardManager::apply(router, plan)` — 切换元数据
    pub fn apply(router: &ShardRouter, plan: &MigrationPlan) {
        let old_count = router.config().shard_count;
        router.update_shard_map(plan.new_map.clone());
        router.update_config(plan.new_config.clone());
        tracing::info!(
            old_count,
            new_count = plan.new_config.shard_count,
            migration_steps = plan.steps.len(),
            "shard config switched (shardmap + shardconfig updated)"
        );
    }
}
