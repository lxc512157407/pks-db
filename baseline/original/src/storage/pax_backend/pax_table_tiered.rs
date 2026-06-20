/// PaxTable TieredStore 集成方法
///
/// 三层内存管理：Hot/Warm/Cold 的晋升、降级和预算控制
impl super::PaxTable {
    /// 估算单个块的内存大小
    pub fn estimate_block_size(&self, block_idx: usize) -> usize {
        if let Some(block) = self.blocks.get(block_idx) {
            let col_size: usize = block
                .columns
                .iter()
                .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
                .sum();
            col_size + block.keys.len() * 8 + block.deleted.len()
        } else {
            0
        }
    }

    /// 确保块在 Hot 层
    pub fn ensure_block_hot(&mut self, block_idx: usize) {
        if self.blocks.get(block_idx).is_some_and(|b| !b.evicted) {
            self.tiered.touch_hot(block_idx);
            return;
        }

        if let Some((columns, keys, deleted, row_count)) = self.tiered.promote_block(block_idx) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                block.columns = columns;
                block.keys = keys;
                block.deleted = deleted;
                block.row_count = row_count;
                block.evicted = false;
            }
        }
    }

    /// 自动整理
    pub fn maybe_rebalance(&mut self) {
        let to_demote = self.tiered.needs_demotion();
        for block_idx in to_demote {
            if let Some(block) = self.blocks.get(block_idx) {
                if block.evicted {
                    continue;
                }
                let keys = block.keys.clone();
                let deleted = block.deleted.clone();
                let row_count = block.row_count;
                let columns = block.columns.clone();

                self.tiered
                    .demote_block(block_idx, keys, deleted, row_count, &columns);

                if let Some(block) = self.blocks.get_mut(block_idx) {
                    block.columns.clear();
                    block.evicted = true;
                }
            }
        }

        let _evicted = self.tiered.evict_over_budget();
    }

    /// 获取分层存储统计
    pub fn tiered_stats(&self) -> crate::storage::tiered_store::TieredStats {
        self.tiered.stats()
    }
}
