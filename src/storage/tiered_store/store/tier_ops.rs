use super::super::BlockHandle;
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
            self.hot_lru.remove(block_idx);
        }
    }

    fn add_to_warm(&mut self, block_idx: usize, warm: WarmBlock, warm_size: usize) {
        self.warm_blocks.insert(block_idx, warm);
        self.warm_lru.push_back(block_idx);
        self.warm_memory += warm_size;
    }

    /// 淘汰一个 Warm 块到 Cold
    ///
    /// BATCH6-🔴-3.4 审计（已确认误报）：evict_one 通过 warm_lru.pop_front() 摘除
    /// 头部节点（内部调 remove → detach + nodes.remove）。之后只从 warm_blocks
    /// 取 WarmBlock、插入 cold_blocks 占位，不再次操作 warm_lru。
    /// promote_block() 调用的 remove_from_warm_lru() 是独立路径，不经过 evict_one。
    /// 结论：无重复摘除，无数据丢失风险。
    pub fn evict_one(&mut self) -> Option<WarmBlock> {
        let block_idx = self.warm_lru.pop_front()?;
        let warm = self.warm_blocks.remove(&block_idx)?;
        self.warm_memory -= warm.memory_usage();
        // 占位空 handle；真实 handle 由 record_cold_handle 在 write_block 成功后补填。
        // 若 write_block 失败走 add_warm 回滚，会从这里移除占位项。
        self.cold_blocks.insert(block_idx, (Vec::new(), 0));
        self.stats.evictions += 1;
        Some(warm)
    }

    /// 晋升一个 Warm 块到 Hot（size-aware：超预算大块拒绝晋升）
    ///
    /// 读路径的完整性回提（promote_warm_blocks）必须改用 `promote_block_force`：
    /// 被拒的块会永久滞留 evicted 空壳态（row_count 保留、数据被 take），
    /// 读路径丢行/panic——正确性优先，预算只是性能启发式。
    pub fn promote_block(&mut self, block_idx: usize) -> Option<PromotedBlock> {
        self.promote_block_opts(block_idx, false)
    }

    /// force 版晋升：绕过 size-aware 门槛（扫描前完整性回提专用）
    pub fn promote_block_force(&mut self, block_idx: usize) -> Option<PromotedBlock> {
        self.promote_block_opts(block_idx, true)
    }

    fn promote_block_opts(&mut self, block_idx: usize, force: bool) -> Option<PromotedBlock> {
        // A-68 修复：先 get 验证解压成功，再 remove，避免解压失败导致数据永久丢失
        let warm = self.warm_blocks.get(&block_idx)?;
        let size_bytes = warm.original_size;
        if !force && !self.size_aware_promote_allowed(size_bytes) {
            self.warm_lru.touch(block_idx);
            return None;
        }
        let columns = warm.decompress().ok()?;
        let keys = warm.keys.clone();
        let deleted = warm.deleted.clone();
        let row_count = warm.row_count;
        let estimated_size = size_bytes;

        // 所有数据准备就绪后才移除 warm 块
        let warm = self.warm_blocks.remove(&block_idx)?;
        self.warm_memory -= warm.memory_usage();
        self.remove_from_warm_lru(block_idx);

        self.hot_blocks.insert(block_idx, estimated_size);
        self.hot_lru.push_back(block_idx);
        self.hot_memory += estimated_size;
        self.stats.promotions += 1;
        Some((columns, keys, deleted, row_count))
    }

    pub(super) fn remove_from_warm_lru(&mut self, block_idx: usize) {
        self.warm_lru.remove(block_idx);
    }

    /// 返回需要降级的 Hot 块索引列表
    pub fn needs_demotion(&self) -> Vec<usize> {
        if !self.hot_over_budget() {
            return Vec::new();
        }
        let excess = self.hot_memory.saturating_sub(self.config.hot_budget);
        let mut to_demote = Vec::new();
        let mut freed = 0usize;
        for idx in &self.hot_lru {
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

    /// 判断块是否在 Cold 层
    pub fn is_cold(&self, block_idx: usize) -> bool {
        self.cold_blocks.contains_key(&block_idx)
    }

    /// 记录 cold 块的持久化 handle（write_block 成功后调用）。
    ///
    /// evict_one 先插入空 Vec 占位；本方法在 PaxTable 层 write_block 成功后
    /// 把真实 handle 补填进去，使后续 ensure_block_hot 的 cold recovery 能用
    /// 真实 handle 调 read_block 恢复块。
    pub fn record_cold_handle(&mut self, block_idx: usize, handle: BlockHandle, now_secs: u64) {
        self.cold_blocks.insert(block_idx, (handle, now_secs));
    }

    /// 读取 cold 块的持久化 handle（ensure_block_hot cold recovery 用）。
    pub fn get_cold_handle(&self, block_idx: usize) -> Option<&(BlockHandle, u64)> {
        self.cold_blocks.get(&block_idx)
    }

    /// 将一个 WarmBlock 添加回 Warm 层（从冷分层恢复时使用）
    ///
    /// 如果块原本在 Cold 层，会先从 cold_blocks 移除。
    pub fn add_warm(&mut self, block_idx: usize, warm: WarmBlock) {
        self.cold_blocks.remove(&block_idx);
        let warm_size = warm.memory_usage();
        self.warm_blocks.insert(block_idx, warm);
        self.warm_lru.push_back(block_idx);
        self.warm_memory += warm_size;
    }
}
