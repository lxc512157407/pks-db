/// 分层存储管理器
///
/// 管理 PaxBlock 的三层生命周期：
///   - 写入时直接进 Hot
///   - Hot 超预算时，LRU 块降级到 Warm（LZ4 压缩）
///   - Warm 超预算时，LRU 块淘汰（释放内存，数据仍在磁盘 .pax 文件中）
///   - 访问 Warm 块时，解压晋升到 Hot
use super::config::{TieredConfig, TieredStats, Tier};
use super::warm_block::WarmBlock;
use crate::storage::columnar_store::ColumnBlock;
use std::collections::{HashMap, VecDeque};

/// 分层存储管理器
pub struct TieredStore {
    /// 配置
    pub(crate) config: TieredConfig,
    /// Hot 层：block_idx → 内存大小
    pub(crate) hot_blocks: HashMap<usize, usize>,
    /// Hot 层 LRU 队列（最老的在前）
    pub(crate) hot_lru: VecDeque<usize>,
    /// Hot 层总内存
    pub(crate) hot_memory: usize,
    /// Warm 层：block_idx → WarmBlock
    pub(crate) warm_blocks: HashMap<usize, WarmBlock>,
    /// Warm 层 LRU 队列
    pub(crate) warm_lru: VecDeque<usize>,
    /// Warm 层总内存
    pub(crate) warm_memory: usize,
    /// Cold 层块索引集合
    pub(crate) cold_blocks: Vec<usize>,
    /// 统计
    pub(crate) stats: TieredStats,
}

impl TieredStore {
    pub fn new(config: TieredConfig) -> Self {
        TieredStore {
            config,
            hot_blocks: HashMap::new(),
            hot_lru: VecDeque::new(),
            hot_memory: 0,
            warm_blocks: HashMap::new(),
            warm_lru: VecDeque::new(),
            warm_memory: 0,
            cold_blocks: Vec::new(),
            stats: TieredStats::default(),
        }
    }

    /// 使用默认配置创建
    pub fn with_default() -> Self {
        Self::new(TieredConfig::default())
    }

    // ----------------------------------------------------------------
    // Hot 层操作
    // ----------------------------------------------------------------

    /// 注册一个块到 Hot 层（写入后调用）
    pub fn register_hot(&mut self, block_idx: usize, size: usize) {
        if self.hot_blocks.contains_key(&block_idx) {
            return; // 已存在
        }
        self.hot_blocks.insert(block_idx, size);
        self.hot_lru.push_back(block_idx);
        self.hot_memory += size;
    }

    /// 触摸一个 Hot 块（访问时调用，提升到 LRU 尾部）
    pub fn touch_hot(&mut self, block_idx: usize) {
        if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
            self.hot_lru.remove(pos);
            self.hot_lru.push_back(block_idx);
        }
    }

    /// 获取块所在的层
    pub fn tier_of(&self, block_idx: usize) -> Tier {
        if self.hot_blocks.contains_key(&block_idx) {
            Tier::Hot
        } else if self.warm_blocks.contains_key(&block_idx) {
            Tier::Warm
        } else {
            Tier::Cold
        }
    }

    /// Hot 层是否超预算
    pub fn hot_over_budget(&self) -> bool {
        self.hot_memory > self.config.hot_budget
    }

    /// Warm 层是否超预算
    pub fn warm_over_budget(&self) -> bool {
        self.warm_memory > self.config.warm_budget
    }

    // ----------------------------------------------------------------
    // 降级: Hot → Warm
    // ----------------------------------------------------------------

    /// 降级一个 Hot 块到 Warm（仅簿记，不含压缩）
    ///
    /// 返回被降级的 block_idx，调用方需要在外部提供列数据并创建 WarmBlock
    pub fn demote_one(&mut self) -> Option<usize> {
        let block_idx = self.hot_lru.pop_front()?;
        let size = self.hot_blocks.remove(&block_idx)?;
        self.hot_memory -= size;
        Some(block_idx)
    }

    /// 将 Hot 块降级到 Warm（带列数据压缩）
    ///
    /// 调用方提供块的数据，TieredStore 负责压缩和存储
    pub fn demote_block(
        &mut self,
        block_idx: usize,
        keys: Vec<i64>,
        deleted: Vec<bool>,
        row_count: usize,
        columns: &[ColumnBlock],
    ) {
        let warm = WarmBlock::from_columns(
            block_idx, keys, deleted, row_count, columns,
            &self.config.compress_config,
        );
        let warm_size = warm.memory_usage();
        self.stats.memory_saved += warm.original_size.saturating_sub(warm_size);
        self.remove_from_hot(block_idx);
        self.add_to_warm(block_idx, warm, warm_size);
        self.stats.demotions += 1;
    }

    /// 从 Hot 层簿记中移除指定块
    fn remove_from_hot(&mut self, block_idx: usize) {
        if let Some(size) = self.hot_blocks.remove(&block_idx) {
            self.hot_memory -= size;
            if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
                self.hot_lru.remove(pos);
            }
        }
    }

    /// 将 WarmBlock 加入 Warm 层簿记
    fn add_to_warm(&mut self, block_idx: usize, warm: WarmBlock, warm_size: usize) {
        self.warm_blocks.insert(block_idx, warm);
        self.warm_lru.push_back(block_idx);
        self.warm_memory += warm_size;
    }

    // ----------------------------------------------------------------
    // 淘汰: Warm → Cold
    // ----------------------------------------------------------------

    /// 淘汰一个 Warm 块到 Cold
    ///
    /// 返回被淘汰的 WarmBlock（调用方可选写磁盘）
    pub fn evict_one(&mut self) -> Option<WarmBlock> {
        let block_idx = self.warm_lru.pop_front()?;
        let warm = self.warm_blocks.remove(&block_idx)?;
        self.warm_memory -= warm.memory_usage();
        self.cold_blocks.push(block_idx);
        self.stats.evictions += 1;
        Some(warm)
    }

    // ----------------------------------------------------------------
    // 晋升: Warm → Hot
    // ----------------------------------------------------------------

    /// 晋升一个 Warm 块到 Hot
    ///
    /// 返回解压后的列数据和块的元信息
    pub fn promote_block(&mut self, block_idx: usize) -> Option<(
        Vec<ColumnBlock>,
        Vec<i64>,
        Vec<bool>,
        usize, // row_count
    )> {
        let warm = self.warm_blocks.remove(&block_idx)?;
        self.warm_memory -= warm.memory_usage();
        self.remove_from_warm_lru(block_idx);

        let keys = warm.keys.clone();
        let deleted = warm.deleted.clone();
        let row_count = warm.row_count;
        let estimated_size = warm.original_size;

        // 解压
        let columns = warm.decompress().ok()?;

        // 加入 Hot 层
        self.hot_blocks.insert(block_idx, estimated_size);
        self.hot_lru.push_back(block_idx);
        self.hot_memory += estimated_size;
        self.stats.promotions += 1;

        Some((columns, keys, deleted, row_count))
    }

    /// 从 Warm LRU 队列中移除指定块
    fn remove_from_warm_lru(&mut self, block_idx: usize) {
        if let Some(pos) = self.warm_lru.iter().position(|&x| x == block_idx) {
            self.warm_lru.remove(pos);
        }
    }

    // ----------------------------------------------------------------
    // 自动整理（定期调用）
    // ----------------------------------------------------------------

    /// 返回需要降级的 Hot 块索引列表
    ///
    /// 计算 Hot 层超出预算的部分，从 LRU 头部开始选择需要降级的块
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

    /// 淘汰 Warm 层超预算的块，返回被淘汰的 WarmBlock 列表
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

    // ----------------------------------------------------------------
    // 统计与维护
    // ----------------------------------------------------------------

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
            s.hot_blocks,
            s.hot_memory as f64 / (1024.0 * 1024.0),
            s.warm_blocks,
            s.warm_memory as f64 / (1024.0 * 1024.0),
            s.cold_blocks,
            s.demotions,
            s.promotions,
            s.evictions,
            s.memory_saved as f64 / (1024.0 * 1024.0),
        )
    }

    /// 重置统计（不删除数据）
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
