//! 分片分裂/合并/重平衡——规划（ShardManager）与执行（MigrationExecutor）分离（原单文件 1111 行拆分）。

use crate::distributed::shard_router::{ShardConfig, ShardId, ShardMap};
use crate::distributed::types::NodeId;

pub use executor::MigrationExecutor;
pub use manager::ShardManager;

mod executor;
mod manager;

#[cfg(test)]
mod tests;

// ────────────────────────────────────────────────────────────────────────────────
// 迁移计划
// ────────────────────────────────────────────────────────────────────────────────

/// 单个数据迁移步骤
#[derive(Debug, Clone)]
pub struct MigrationStep {
    /// 表名
    pub table: String,
    /// 旧分片 ID（迁移源）
    pub from_shard: ShardId,
    /// 新分片 ID（迁移目标）
    pub to_shard: ShardId,
    /// 新分片 Leader 节点
    pub to_leader: NodeId,
}

/// 分片分裂/合并的完整迁移计划
#[derive(Debug, Clone)]
pub struct MigrationPlan {
    /// 新的分片配置
    pub new_config: ShardConfig,
    /// 新的分片映射
    pub new_map: ShardMap,
    /// 迁移步骤列表（空 = 无需迁移，如纯元数据变更）
    pub steps: Vec<MigrationStep>,
}

impl MigrationPlan {
    /// 是否需要数据迁移
    pub fn needs_migration(&self) -> bool {
        !self.steps.is_empty()
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 迁移报告类型（执行器本体见 executor.rs）
// ────────────────────────────────────────────────────────────────────────────────

/// 迁移执行结果报告
#[derive(Debug, Default, Clone)]
pub struct MigrationReport {
    /// 扫描的行总数
    pub rows_scanned: u64,
    /// 成功迁移的行数（物理搬移到新节点）
    pub rows_migrated: u64,
    /// 跳过的行数（新 Leader == 旧 Leader，无需搬移）
    pub rows_skipped: u64,
    /// 迁移失败的行数
    pub rows_failed: u64,
    /// 处理的 (table, from_shard) 组合数
    pub sources_processed: usize,
    /// 错误详情（前 N 条，避免无限增长）
    pub errors: Vec<String>,
}
