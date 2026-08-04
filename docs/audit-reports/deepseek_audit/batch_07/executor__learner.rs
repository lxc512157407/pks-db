//! Executor 层统一学习器挂载点。
//!
//! 该 trait 是控制面入口，各 TableHandle 可上报统计，学习器输出新配置建议。

use crate::config::PksConfig;

/// 表级运行统计快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableStatsSnapshot {
    /// 表名。
    pub table: String,
    /// 读操作次数。
    pub reads: u64,
    /// 写操作次数。
    pub writes: u64,
}

/// 统一学习器接口。
pub trait UnifiedLearner: Send + Sync {
    /// 消费表级统计。
    fn observe(&self, stats: TableStatsSnapshot);

    /// 生成新的配置建议；`None` 表示当前无需调整。
    fn recommend_config(&self) -> Option<PksConfig>;
}

/// 默认空学习器，作为 Plan 5 的最小生产挂载实现。
#[derive(Debug, Default)]
pub struct NoopUnifiedLearner;

impl UnifiedLearner for NoopUnifiedLearner {
    fn observe(&self, _stats: TableStatsSnapshot) {}

    fn recommend_config(&self) -> Option<PksConfig> {
        None
    }
}
