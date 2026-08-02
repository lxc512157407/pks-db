/// PaxTable TieredStore 集成方法
///
/// 三层内存管理：Hot/Warm/Cold 的晋升、降级和预算控制
impl super::PaxTable {
    /// 估算单个块的内存大小
    /// M2: 优先使用 register 时缓存的 estimated_size，避免每次全列扫描
    pub fn estimate_block_size(&self, block_idx: usize) -> usize {
        if let Some(block) = self.blocks.get(block_idx) {
            if block.estimated_size > 0 {
                return block.estimated_size;
            }
            // fallback：首次未缓存时（如反序列化加载的 block）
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

        // Fast path: warm -> hot promotion
        let promoted = self.tiered.promote_block(block_idx);

        // If promotion failed and block is in cold tier, try cold recovery
        if promoted.is_none() && self.tiered.is_cold(block_idx) {
            if let Some(ref persistence) = self.persistence {
                if let Some(lsn) = persistence.lsn_for(block_idx) {
                    let handle = lsn.to_le_bytes().to_vec();
                    if let Some(warm) = persistence
                        .read_block(block_idx, &handle)
                        .unwrap_or(None)
                    {
                        // Add back to warm store, then retry promotion
                        self.tiered.add_warm(block_idx, warm);
                        let retry = self.tiered.promote_block(block_idx);
                        if let Some((columns, keys, deleted, row_count)) = retry {
                            if let Some(block) = self.blocks.get_mut(block_idx) {
                                block.columns = columns;
                                block.keys = keys;
                                block.deleted = deleted;
                                block.row_count = row_count;
                                block.evicted = false;
                            }
                            // Clean up cold persistence index
                            let _ = persistence.delete_block(block_idx, &handle);
                            return;
                        }
                    }
                }
            }
        }

        if let Some((columns, keys, deleted, row_count)) = promoted
            && let Some(block) = self.blocks.get_mut(block_idx)
        {
            block.columns = columns;
            block.keys = keys;
            block.deleted = deleted;
            block.row_count = row_count;
            block.evicted = false;
        }
    }

    /// 自动整理
    pub fn maybe_rebalance(&mut self) {
        let to_demote = self.tiered.needs_demotion();
        for block_idx in to_demote {
            // M1: mem::take 替代 clone——demote 后原 block 数据不再需要
            // 避免 keys.clone() + deleted.clone() + columns.clone() 三次深拷贝
            let Some(block) = self.blocks.get_mut(block_idx) else {
                continue;
            };
            if block.evicted {
                continue;
            }

            let keys = std::mem::take(&mut block.keys);
            let deleted = std::mem::take(&mut block.deleted);
            let row_count = block.row_count;
            let columns = std::mem::take(&mut block.columns);

            self.tiered
                .demote_block(block_idx, keys, deleted, row_count, &columns);

            // columns 已 take，只需标记 evicted（demote_block 内部已 clone 了 columns 的引用）
            block.evicted = true;
            // 把 columns 放回（demote_block 需要 &columns，但 block 仍需持有空壳）
            block.columns = columns;
            block.columns.clear();
        }

        let evicted = self.tiered.evict_over_budget();
        if let Some(ref persistence) = self.persistence {
            for warm in evicted {
                if let Err(e) = persistence.write_block(warm.block_idx, &warm) {
                    tracing::warn!(block = warm.block_idx, error = %e, "persist cold block failed");
                }
            }
        }
    }

    /// 获取分层存储统计
    pub fn tiered_stats(&self) -> crate::storage::tiered_store::TieredStats {
        self.tiered.stats()
    }
}
