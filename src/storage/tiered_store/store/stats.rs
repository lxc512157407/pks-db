use super::super::config::TieredStats;
/// TieredStore 统计与维护
use super::core::TieredStore;

impl TieredStore {
    /// 获取统计信息
    pub fn stats(&self) -> TieredStats {
        TieredStats {
            hot_blocks: self.hot_blocks.len(),
            warm_blocks: self.warm_blocks.len(),
            cold_blocks: self.cold_blocks.len(),
            hot_memory: self.hot_memory,
            warm_memory: self.warm_memory,
            demotions: self.stats.demotions,
            promotions: self.stats.promotions,
            evictions: self.stats.evictions,
            memory_saved: self.stats.memory_saved,
        }
    }

    /// 格式化统计为可读字符串
    pub fn stats_summary(&self) -> String {
        let s = self.stats();
        format!(
            "TieredStore: Hot({} blocks, {:.1}MB) | Warm({} blocks, {:.1}MB) | Cold({} blocks) | Demotions:{} Promotions:{} Evictions:{} | Saved:{:.1}MB",
            s.hot_blocks, s.hot_memory as f64 / (1024.0 * 1024.0),
            s.warm_blocks, s.warm_memory as f64 / (1024.0 * 1024.0),
            s.cold_blocks, s.demotions, s.promotions, s.evictions,
            s.memory_saved as f64 / (1024.0 * 1024.0),
        )
    }

    /// 重置统计
    pub fn reset_stats(&mut self) {
        self.stats = TieredStats::default();
    }

    /// 移除一个块（从任何层）
    pub fn remove_block(&mut self, block_idx: usize) {
        if let Some(size) = self.hot_blocks.remove(&block_idx) {
            self.hot_memory -= size;
            if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
                self.hot_lru.remove(pos);
            }
        }
        if let Some(warm) = self.warm_blocks.remove(&block_idx) {
            self.warm_memory -= warm.memory_usage();
            self.remove_from_warm_lru(block_idx);
        }
        self.cold_blocks.retain(|&x| x != block_idx);
    }
}
