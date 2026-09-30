/// 分片数据迁移执行器
use super::manager::ShardManager;
use super::{MigrationPlan, MigrationReport};
use crate::distributed::remote_backend::NodeRpcClient;
use crate::distributed::shard_router::{AffinityGroup, ShardId, ShardRouter};
use crate::distributed::types::NodeId;
use crate::error::PksResult;
use crate::storage::pks_backend::Row;
use std::collections::HashMap;
use std::sync::Arc;

/// 接收 `MigrationPlan`，通过 `NodeRpcClient` 将数据从旧分片 Leader 搬移到新分片 Leader。
///
/// ## 执行流程
///
/// 1. 按 `(table, from_shard)` 分组迁移步骤，避免对同一分片重复扫描
/// 2. 对每个分组：通过 RPC 扫描旧 Leader 的全量行数据
/// 3. 对每行：用新配置重新计算目标分片，若新 Leader ≠ 旧 Leader 则插入新 Leader + 删除旧 Leader
/// 4. 返回 `MigrationReport` 统计
///
/// ## 安全保证
///
/// - **先写后删**：插入成功后才删除旧数据，失败时保留原始数据（宁可重复不可丢失）
/// - **同节点跳过**：新 Leader == 旧 Leader 时跳过，避免无意义的网络往返
/// - **错误隔离**：单行失败不中断整体迁移，错误收集到 report.errors
/// - **幂等**：insert_binary 是 upsert 语义，重试安全；delete 失败不致命（残留数据不影响正确性）
pub struct MigrationExecutor {
    /// 跨节点 RPC 客户端
    rpc: Arc<dyn NodeRpcClient>,
    /// 当前（迁移前）分片路由器
    router: Arc<ShardRouter>,
    /// 亲和性组配置（构建新路由器用）
    affinity_groups: Vec<AffinityGroup>,
}

impl MigrationExecutor {
    /// 创建迁移执行器
    pub fn new(
        rpc: Arc<dyn NodeRpcClient>,
        router: Arc<ShardRouter>,
        affinity_groups: Vec<AffinityGroup>,
    ) -> Self {
        Self {
            rpc,
            router,
            affinity_groups,
        }
    }

    /// 从当前路由器自动提取亲和性组
    pub fn from_router(rpc: Arc<dyn NodeRpcClient>, router: Arc<ShardRouter>) -> Self {
        let affinity_groups = router.affinity_groups();
        Self::new(rpc, router, affinity_groups)
    }

    /// 执行迁移计划
    ///
    /// **调用顺序**：
    /// 1. `ShardManager::plan_split/plan_merge/plan_rebalance` → 生成 `MigrationPlan`
    /// 2. `MigrationExecutor::execute(plan)` → 搬移数据（本方法）
    /// 3. `ShardManager::apply(router, plan)` → 切换元数据
    pub fn execute(&self, plan: &MigrationPlan) -> PksResult<MigrationReport> {
        // 即使无数据需要迁移（空 tables），也必须 apply 新 config 切路由——
        // split 的目的是翻倍 shard_count，数据迁移是副作用而非前提。
        if !plan.needs_migration() {
            ShardManager::apply(&self.router, plan);
            return Ok(MigrationReport::default());
        }

        // 构建新路由器（用新配置 + 新映射 + 相同亲和性组）
        let new_router = ShardRouter::new(
            Arc::new(plan.new_config.clone()),
            plan.new_map.clone(),
            self.affinity_groups.clone(),
        );

        // 按 (table, from_shard) 分组，避免重复扫描
        let mut sources: HashMap<(String, ShardId), ()> = HashMap::new();
        for step in &plan.steps {
            sources.insert((step.table.clone(), step.from_shard), ());
        }

        let mut report = MigrationReport::default();
        const MAX_ERRORS: usize = 50;

        // Phase 1: 收集所有源数据快照（在迁移写入前完成全部扫描）
        //
        // 关键正确性约束：迁移过程中 remote_insert 会修改目标节点数据，若边扫边迁，
        // 后扫描的节点会读到前面迁移写入的数据 → rows_scanned 虚高 + 重复迁移。
        // 改为两阶段：先快照所有源节点的行，再统一执行迁移。
        //
        // 按 (table, old_leader) 去重：多个 from_shard 可能映射到同一个物理 Leader
        // （3 节点 4 分片时必有一个节点同时 Leader 两个分片），逐 shard 扫描会重复计数。
        let snapshots = self.collect_source_snapshots(&sources, &mut report);

        // Phase 2: 基于快照执行迁移（写入不再影响扫描结果）
        for (table, old_leader, rows) in snapshots {
            for row in rows {
                self.migrate_row(
                    &table,
                    old_leader,
                    row,
                    &new_router,
                    &mut report,
                    MAX_ERRORS,
                );
            }
        }

        tracing::info!(
            scanned = report.rows_scanned,
            migrated = report.rows_migrated,
            skipped = report.rows_skipped,
            failed = report.rows_failed,
            sources = report.sources_processed,
            "migration completed"
        );

        // 关键正确性：搬完数据后必须切换路由表（ShardMap + ShardConfig）。
        // 否则新写入仍走旧路由 → 数据不一致（搬到新 shard 但写入落旧 shard）。
        // ShardManager::apply 原子更新 router 的 shard_map + config。
        ShardManager::apply(&self.router, plan);

        Ok(report)
    }

    /// Phase 1：收集所有源数据快照（迁移写入前完成全部扫描）。
    ///
    /// 关键正确性约束：迁移过程中 remote_insert 会修改目标节点数据，若边扫边迁，
    /// 后扫描的节点会读到前面迁移写入的数据 → rows_scanned 虚高 + 重复迁移。
    /// 改为两阶段：先快照所有源节点的行，再统一执行迁移。
    ///
    /// 按 (table, old_leader) 去重：多个 from_shard 可能映射到同一个物理 Leader
    /// （3 节点 4 分片时必有一个节点同时 Leader 两个分片），逐 shard 扫描会重复计数。
    fn collect_source_snapshots(
        &self,
        sources: &HashMap<(String, ShardId), ()>,
        report: &mut MigrationReport,
    ) -> Vec<(String, NodeId, Vec<Row>)> {
        let mut scanned_nodes: std::collections::HashSet<(String, NodeId)> =
            std::collections::HashSet::new();
        // (table, old_leader, rows) — 迁移前快照
        let mut snapshots: Vec<(String, NodeId, Vec<Row>)> = Vec::new();

        for (table, from_shard) in sources.keys() {
            let old_leader = match self.router.shard_leader(*from_shard) {
                Some(node) => node,
                None => {
                    report.errors.push(pks_common::i18n::msg(
                        "table={0}, from_shard={1}: old shard has no leader, skipped",
                        &[table, &from_shard.to_string()],
                    ));
                    continue;
                }
            };

            if !scanned_nodes.insert((table.clone(), old_leader)) {
                continue;
            }

            let rows = match self.rpc.remote_scan(old_leader, table, &HashMap::new()) {
                Ok(rows) => rows,
                Err(e) => {
                    report.errors.push(pks_common::i18n::msg(
                        "table={0}, from_shard={1}, old_leader={2}: scan failed: {3}",
                        &[
                            table,
                            &from_shard.to_string(),
                            &old_leader.to_string(),
                            &e.to_string(),
                        ],
                    ));
                    continue;
                }
            };

            report.rows_scanned += rows.len() as u64;
            report.sources_processed += 1;
            snapshots.push((table.clone(), old_leader, rows));
        }
        snapshots
    }

    /// Phase 2：迁移单行。用新路由计算目标分片，新 Leader ≠ 旧 Leader 时
    /// 插入新 Leader + 删除旧 Leader（先写后删，失败保留原数据）。
    fn migrate_row(
        &self,
        table: &str,
        old_leader: NodeId,
        row: Row,
        new_router: &ShardRouter,
        report: &mut MigrationReport,
        max_errors: usize,
    ) {
        let new_route = match new_router.route(table, row.key) {
            Some(route) => route,
            None => {
                report.rows_failed += 1;
                if report.errors.len() < max_errors {
                    report.errors.push(format!(
                        "table={}, key={}: new routing computation failed",
                        table, row.key
                    ));
                }
                return;
            }
        };

        let (_new_shard, new_leader) = new_route;

        if new_leader == old_leader {
            report.rows_skipped += 1;
            return;
        }

        // P27：命名字段转发（row 自带 field_names，与 values 一一对应）
        match self.rpc.remote_insert(
            new_leader,
            table,
            row.key,
            &row.values,
            &row.field_names,
        ) {
            Ok(()) => {
                if let Err(e) = self.rpc.remote_delete(old_leader, table, row.key) {
                    tracing::warn!(
                        table = %table,
                        key = row.key,
                        error = %e,
                        "failed to delete stale row after migration (no correctness impact)"
                    );
                }
                report.rows_migrated += 1;
            }
            Err(e) => {
                report.rows_failed += 1;
                if report.errors.len() < max_errors {
                    report.errors.push(format!(
                        "table={}, key={}: 插入新 Leader {} 失败: {}",
                        table, row.key, new_leader, e
                    ));
                }
            }
        }
    }
}
