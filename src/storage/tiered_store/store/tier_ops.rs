use super::super::warm_block::WarmBlock;
/// TieredStore 降级/淘汰/晋升操作
use super::core::TieredStore;
use crate::storage::columnar_store::ColumnBlock;

/// Warm → Hot 晋升结果：(列块, 主键, 删除标记, 行数)
type PromotedBlock = (Vec<ColumnBlock>, Vec<i64>, Vec<bool>, usize);

impl TieredStore {
    /// 降级一个 Hot 块到 Warm（仅簿记）
    pub fn demote_one(&mut self) -> Option<usize> {
        let block_idx = self.hot_lru.pop_front()?;
        let size = self.hot_blocks.remove(&block_idx)?;
        self.hot_memory -= size;
        Some(block_idx)
    }

    /// 将 Hot 块降级到 Warm（带列数据压缩）
    pub fn demote_block(
        &mut self,
        block_idx: usize,
        keys: Vec<i64>,
        deleted: Vec<bool>,
        row_count: usize,
        columns: &[ColumnBlock],
    ) {
        let warm = WarmBlock::from_columns(
            block_idx,
            keys,
            deleted,
            row_count,
            columns,
            &self.config.compress_config,
        );
        let warm_size = warm.memory_usage();
        self.stats.memory_saved += warm.original_size.saturating_sub(warm_size);
        self.remove_from_hot(block_idx);
        self.add_to_warm(block_idx, warm, warm_size);
        self.stats.demotions += 1;
    }

    fn remove_from_hot(&mut self, block_idx: usize) {
        if let Some(size) = self.hot_blocks.remove(&block_idx) {
            self.hot_memory -= size;
            if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
                self.hot_lru.remove(pos);
            }
        }
    }

    fn add_to_warm(&mut self, block_idx: usize, warm: WarmBlock, warm_size: usize) {
        self.warm_blocks.insert(block_idx, warm);
        self.warm_lru.push_back(block_idx);
        self.warm_memory += warm_size;
    }

    /// 淘汰一个 Warm 块到 Cold
    pub fn evict_one(&mut self) -> Option<WarmBlock> {
        let block_idx = self.warm_lru.pop_front()?;
        let warm = self.warm_blocks.remove(&block_idx)?;
        self.warm_memory -= warm.memory_usage();
        self.cold_blocks.push(block_idx);
        self.stats.evictions += 1;
        Some(warm)
    }

    /// 晋升一个 Warm 块到 Hot
    pub fn promote_block(&mut self, block_idx: usize) -> Option<PromotedBlock> {
        let warm = self.warm_blocks.remove(&block_idx)?;
        self.warm_memory -= warm.memory_usage();
        self.remove_from_warm_lru(block_idx);
        let keys = warm.keys.clone();
        let deleted = warm.deleted.clone();
        let row_count = warm.row_count;
        let estimated_size = warm.original_size;
        let columns = warm.decompress().ok()?;
        self.hot_blocks.insert(block_idx, estimated_size);
        self.hot_lru.push_back(block_idx);
        self.hot_memory += estimated_size;
        self.stats.promotions += 1;
        Some((columns, keys, deleted, row_count))
    }

    pub(super) fn remove_from_warm_lru(&mut self, block_idx: usize) {
        if let Some(pos) = self.warm_lru.iter().position(|&x| x == block_idx) {
            self.warm_lru.remove(pos);
        }
    }

    /// 返回需要降级的 Hot 块索引列表
    pub fn needs_demotion(&self) -> Vec<usize> {
        if !self.hot_over_budget() {
            return Vec::new();
        }
        let excess = self.hot_memory.saturating_sub(self.config.hot_budget);
        let mut to_demote = Vec::new();
        let mut freed = 0usize;
        for &idx in &self.hot_lru {
            if let Some(&size) = self.hot_blocks.get(&idx) {
                to_demote.push(idx);
                freed += size;
                if freed >= excess {
                    break;
                }
            }
        }
        to_demote
    }

    /// 淘汰 Warm 层超预算的块
    pub fn evict_over_budget(&mut self) -> Vec<WarmBlock> {
        if !self.warm_over_budget() {
            return Vec::new();
        }
        let excess = self.warm_memory.saturating_sub(self.config.warm_budget);
        let mut evicted = Vec::new();
        let mut freed = 0usize;
        while freed < excess {
            match self.evict_one() {
                Some(warm) => {
                    freed += warm.memory_usage();
                    evicted.push(warm);
                }
                None => break,
            }
        }
        evicted
    }
}
