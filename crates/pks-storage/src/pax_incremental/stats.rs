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

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod incremental_stats_tests {
    use super::*;

    /// record_incremental：计数累加 + io_saved 计算
    #[test]
    fn incremental_counts_and_io_saved() {
        let mut st = IncrementalStats::default();
        st.record_incremental(10, 100);
        assert_eq!(st.incremental_checkpoints, 1);
        assert_eq!(st.total_checkpoints, 1);
        assert_eq!(st.total_dirty_blocks, 10);
        assert_eq!(st.total_blocks, 100);
        // 节省 = (1 - 10/100) * 100 = 90
        assert!((st.io_saved_percent - 90.0).abs() < 1e-9);
    }

    /// io_saved_percent：total=0 防除零（保持上一次值，不更新）
    #[test]
    fn incremental_total_zero_guard() {
        let mut st = IncrementalStats::default();
        st.record_incremental(0, 0);
        assert_eq!(st.total_checkpoints, 1);
        assert_eq!(st.io_saved_percent, 0.0, "total=0 不更新 io_saved");
    }

    /// record_full：只加全量计数，不动 dirty
    #[test]
    fn full_checkpoint_counts() {
        let mut st = IncrementalStats::default();
        st.record_full(200);
        assert_eq!(st.full_checkpoints, 1);
        assert_eq!(st.total_checkpoints, 1);
        assert_eq!(st.total_blocks, 200);
        assert_eq!(st.total_dirty_blocks, 0, "全量不走 dirty 记账");
        assert_eq!(st.merges, 0);
    }

    /// record_merge 与生命周期混合累加
    #[test]
    fn merges_accumulate() {
        let mut st = IncrementalStats::default();
        st.record_merge();
        st.record_merge();
        st.record_incremental(5, 50);
        assert_eq!(st.merges, 2);
        assert_eq!(st.total_checkpoints, 1, "merge 不计 checkpoint");
    }
}
