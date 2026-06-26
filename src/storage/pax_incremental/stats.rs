//! 增量检查点性能统计

/// 增量检查点性能统计
#[derive(Debug, Clone, Default)]
pub struct IncrementalStats {
    /// 总 checkpoint 次数
    pub total_checkpoints: u64,
    /// 增量 checkpoint 次数
    pub incremental_checkpoints: u64,
    /// 全量 checkpoint 次数
    pub full_checkpoints: u64,
    /// 合并次数
    pub merges: u64,
    /// 累计脏块数
    pub total_dirty_blocks: u64,
    /// 累计总块数
    pub total_blocks: u64,
    /// 节省的 IO 百分比
    pub io_saved_percent: f64,
}

impl IncrementalStats {
    /// 记录一次增量 checkpoint
    pub fn record_incremental(&mut self, dirty: usize, total: usize) {
        self.incremental_checkpoints += 1;
        self.total_checkpoints += 1;
        self.total_dirty_blocks += dirty as u64;
        self.total_blocks += total as u64;
        if total > 0 {
            self.io_saved_percent = ((1.0 - dirty as f64 / total as f64) * 100.0).max(0.0);
        }
    }

    /// 记录一次全量 checkpoint
    pub fn record_full(&mut self, total: usize) {
        self.full_checkpoints += 1;
        self.total_checkpoints += 1;
        self.total_blocks += total as u64;
    }

    /// 记录一次合并
    pub fn record_merge(&mut self) {
        self.merges += 1;
    }
}
