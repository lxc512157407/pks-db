/// v3.10 三层内存分层存储 (Tiered Memory Store)
///
/// 创意来源：CPU L1/L2/L3 缓存 + 数据库 Buffer Pool
///
/// 三层架构：
///   Hot  (L1) — 原始 PaxBlock，零延迟访问
///   Warm (L2) — LZ4 压缩的字节，访问需解压（~4GB/s）
///   Cold (L3) — 磁盘 .pax 文件，访问需 I/O
///
/// 淘汰策略：
///   Hot 满 → LRU 降级到 Warm（LZ4 压缩）
///   Warm 满 → LRU 淘汰到 Cold（写磁盘）
///   Cold 块被访问 → 提升到 Hot
///
/// 收益：
///   - 同样内存预算下，Warm 层可存 3-10x 更多块
///   - 热点数据永远在 Hot 层，冷数据自动降级
///   - 适合嵌入式场景（内存紧张但数据量大）
use crate::storage::columnar_store::{ColumnBlock, ColumnValue, BLOCK_SIZE};
use crate::storage::pax_compress::{self, CompressConfig, CompressedColumn};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::time::Instant;

// ========================================================================
// 块的估算大小
// ========================================================================

/// 估算一个 ColumnBlock 的内存占用（字节）
fn estimate_column_size(col: &ColumnBlock) -> usize {
    let mut size = 0;
    for cv in &col.data {
        size += match cv {
            ColumnValue::Null => 1,
            ColumnValue::Int64(_) => 9,   // tag + 8 bytes
            ColumnValue::Float64(_) => 9,
            ColumnValue::Bool(_) => 2,
            ColumnValue::String(s) => 3 + s.len(), // tag + len + data
        };
    }
    size += col.null_bitmap.len(); // 1 byte per row
    size += 64; // zone_map + overhead
    size
}

/// 估算一组列的总内存占用
pub fn estimate_blocks_size(columns: &[ColumnBlock]) -> usize {
    columns.iter().map(estimate_column_size).sum()
}

// ========================================================================
// Warm 块 — LZ4 压缩的列数据
// ========================================================================

/// Warm 层存储单元：每列一个 LZ4 压缩包
#[derive(Clone)]
pub struct WarmBlock {
    /// 块索引（在 PaxTable.blocks 中的位置）
    pub block_idx: usize,
    /// 每列的压缩数据
    pub compressed_columns: Vec<Option<CompressedColumn>>,
    /// 未压缩列的原始数据（压缩比不够的列保留原始数据）
    pub raw_columns: Vec<Option<Vec<ColumnValue>>>,
    /// 主键（保留在内存，用于索引查找）
    pub keys: Vec<i64>,
    /// 删除标记
    pub deleted: Vec<bool>,
    /// 行数
    pub row_count: usize,
    /// 原始大小（字节）
    pub original_size: usize,
    /// 压缩后大小（字节）
    pub compressed_size: usize,
    /// 最后访问时间
    pub last_access: Instant,
}

impl WarmBlock {
    /// 从列数据创建 Warm 块
    pub fn from_columns(
        block_idx: usize,
        keys: Vec<i64>,
        deleted: Vec<bool>,
        row_count: usize,
        columns: &[ColumnBlock],
        config: &CompressConfig,
    ) -> Self {
        let mut compressed_columns = Vec::with_capacity(columns.len());
        let mut raw_columns = Vec::with_capacity(columns.len());
        let mut original_size = 0usize;
        let mut compressed_size = 0usize;

        for col in columns {
            original_size += estimate_column_size(col);
            if let Some(cc) = pax_compress::compress_column(col, config) {
                compressed_size += cc.compressed_size;
                compressed_columns.push(Some(cc));
                raw_columns.push(None);
            } else {
                // 压缩比不够，保留原始数据
                let raw: Vec<ColumnValue> = col.data.clone();
                compressed_size += raw.len() * 12; // 粗估
                compressed_columns.push(None);
                raw_columns.push(Some(raw));
            }
        }

        WarmBlock {
            block_idx,
            compressed_columns,
            raw_columns,
            keys,
            deleted,
            row_count,
            original_size,
            compressed_size,
            last_access: Instant::now(),
        }
    }

    /// 解压回 ColumnBlock 列表
    pub fn decompress(&self) -> io::Result<Vec<ColumnBlock>> {
        let mut columns = Vec::with_capacity(self.compressed_columns.len());
        for i in 0..self.compressed_columns.len() {
            if let Some(ref cc) = self.compressed_columns[i] {
                let data = pax_compress::decompress_column(cc)?;
                let mut col = ColumnBlock::new();
                col.data = data;
                col.row_count = self.row_count;
                col.null_bitmap = col.data.iter().map(|v| v.is_null()).collect();
                // 重建 zone_map
                col.zone_map = Some(crate::storage::pax_backend::compute_zone_map(&col.data));
                columns.push(col);
            } else if let Some(ref raw) = self.raw_columns[i] {
                let mut col = ColumnBlock::new();
                col.data = raw.clone();
                col.row_count = self.row_count;
                col.null_bitmap = col.data.iter().map(|v| v.is_null()).collect();
                col.zone_map = Some(crate::storage::pax_backend::compute_zone_map(&col.data));
                columns.push(col);
            } else {
                columns.push(ColumnBlock::new());
            }
        }
        Ok(columns)
    }

    /// 实际占用内存
    pub fn memory_usage(&self) -> usize {
        self.compressed_size + self.keys.len() * 8 + self.deleted.len()
    }
}

// ========================================================================
// 分层存储管理器
// ========================================================================

/// 分层存储配置
#[derive(Clone)]
pub struct TieredConfig {
    /// Hot 层最大内存（字节），超出后降级到 Warm
    pub hot_budget: usize,
    /// Warm 层最大内存（字节），超出后淘汰
    pub warm_budget: usize,
    /// 压缩配置
    pub compress_config: CompressConfig,
}

impl Default for TieredConfig {
    fn default() -> Self {
        TieredConfig {
            hot_budget: 64 * 1024 * 1024,   // 64 MB
            warm_budget: 256 * 1024 * 1024,  // 256 MB
            compress_config: CompressConfig::default(),
        }
    }
}

impl TieredConfig {
    /// 嵌入式设备：更小的预算
    pub fn embedded() -> Self {
        TieredConfig {
            hot_budget: 8 * 1024 * 1024,     // 8 MB
            warm_budget: 32 * 1024 * 1024,   // 32 MB
            compress_config: CompressConfig::embedded(),
        }
    }

    /// 服务器：更大的预算
    pub fn server() -> Self {
        TieredConfig {
            hot_budget: 512 * 1024 * 1024,   // 512 MB
            warm_budget: 2 * 1024 * 1024 * 1024, // 2 GB
            compress_config: CompressConfig::default(),
        }
    }
}

/// 块在哪个层
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tier {
    /// Hot 层 — 原始数据在内存
    Hot,
    /// Warm 层 — LZ4 压缩在内存
    Warm,
    /// Cold 层 — 在磁盘
    Cold,
}

/// 分层存储统计
#[derive(Debug, Clone, Default)]
pub struct TieredStats {
    /// Hot 层块数
    pub hot_blocks: usize,
    /// Warm 层块数
    pub warm_blocks: usize,
    /// Cold 层块数（磁盘上的）
    pub cold_blocks: usize,
    /// Hot 层内存占用
    pub hot_memory: usize,
    /// Warm 层内存占用
    pub warm_memory: usize,
    /// 累计 Hot→Warm 降级次数
    pub demotions: u64,
    /// 累计 Warm→Hot 晋升次数
    pub promotions: u64,
    /// 累计 Warm→Cold 淘汰次数
    pub evictions: u64,
    /// 累计节省的内存（字节）
    pub memory_saved: usize,
}

/// 分层存储管理器
///
/// 管理 PaxBlock 的三层生命周期：
///   - 写入时直接进 Hot
///   - Hot 超预算时，LRU 块降级到 Warm（LZ4 压缩）
///   - Warm 超预算时，LRU 块淘汰（释放内存，数据仍在磁盘 .pax 文件中）
///   - 访问 Warm 块时，解压晋升到 Hot
pub struct TieredStore {
    /// 配置
    config: TieredConfig,
    /// Hot 层：block_idx → 内存大小
    hot_blocks: HashMap<usize, usize>,
    /// Hot 层 LRU 队列（最老的在前）
    hot_lru: VecDeque<usize>,
    /// Hot 层总内存
    hot_memory: usize,
    /// Warm 层：block_idx → WarmBlock
    warm_blocks: HashMap<usize, WarmBlock>,
    /// Warm 层 LRU 队列
    warm_lru: VecDeque<usize>,
    /// Warm 层总内存
    warm_memory: usize,
    /// Cold 层块索引集合
    cold_blocks: Vec<usize>,
    /// 统计
    stats: TieredStats,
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

    /// 降级一个 Hot 块到 Warm
    ///
    /// 返回被降级的 block_idx（调用方需要用 columns 参数压缩数据）
    /// 返回 None 如果没有需要降级的块
    pub fn demote_one(&mut self) -> Option<usize> {
        // 从 LRU 头部取最老的块
        let block_idx = self.hot_lru.pop_front()?;
        let size = self.hot_blocks.remove(&block_idx)?;
        self.hot_memory -= size;

        // 调用方需要在外部提供列数据并创建 WarmBlock
        // 这里只做簿记，实际压缩在 demote_block() 中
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
            block_idx,
            keys,
            deleted,
            row_count,
            columns,
            &self.config.compress_config,
        );

        let warm_size = warm.memory_usage();
        self.stats.memory_saved += warm.original_size.saturating_sub(warm_size);

        // 从 Hot 层移除
        if let Some(size) = self.hot_blocks.remove(&block_idx) {
            self.hot_memory -= size;
            if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
                self.hot_lru.remove(pos);
            }
        }

        // 加入 Warm 层
        self.warm_blocks.insert(block_idx, warm);
        self.warm_lru.push_back(block_idx);
        self.warm_memory += warm_size;
        self.stats.demotions += 1;
    }

    // ----------------------------------------------------------------
    // 淘汰: Warm → Cold
    // ----------------------------------------------------------------

    /// 淘汰一个 Warm 块到 Cold
    ///
    /// 返回被淘汰的 WarmBlock（调用方可选写磁盘）
    /// 返回 None 如果 Warm 层为空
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

        // 从 warm LRU 中移除
        if let Some(pos) = self.warm_lru.iter().position(|&x| x == block_idx) {
            self.warm_lru.remove(pos);
        }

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

    // ----------------------------------------------------------------
    // 自动整理（定期调用）
    // ----------------------------------------------------------------

    /// 整理内存：降级 Hot 超预算的块，淘汰 Warm 超预算的块
    ///
    /// 返回需要降级的 Hot 块索引列表（调用方需要提供列数据）
    pub fn needs_demotion(&self) -> Vec<usize> {
        if !self.hot_over_budget() {
            return Vec::new();
        }
        // 计算需要释放多少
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
    ///
    /// 返回被淘汰的 WarmBlock 列表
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
    // 统计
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

    /// 重置（不删除数据，只清空统计）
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
            if let Some(pos) = self.warm_lru.iter().position(|&x| x == block_idx) {
                self.warm_lru.remove(pos);
            }
        }
        self.cold_blocks.retain(|&x| x != block_idx);
    }
}

// ========================================================================
// 测试
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_column(values: Vec<ColumnValue>) -> ColumnBlock {
        let mut col = ColumnBlock::new();
        col.data = values;
        col.row_count = col.data.len();
        col.null_bitmap = col.data.iter().map(|v| v.is_null()).collect();
        col
    }

    #[test]
    fn test_estimate_column_size() {
        let col = make_column(vec![
            ColumnValue::Int64(42),
            ColumnValue::Int64(100),
            ColumnValue::Null,
        ]);
        let size = estimate_column_size(&col);
        assert!(size > 0);
        // 2 * 9 (Int64) + 1 (Null) + 3 (null_bitmap) + 64 (overhead) = 86
        assert_eq!(size, 86);
    }

    #[test]
    fn test_warm_block_roundtrip() {
        let columns = vec![
            make_column(vec![
                ColumnValue::Int64(1),
                ColumnValue::Int64(2),
                ColumnValue::Int64(3),
            ]),
            make_column(vec![
                ColumnValue::String("hello".into()),
                ColumnValue::String("world".into()),
                ColumnValue::Null,
            ]),
        ];

        let warm = WarmBlock::from_columns(
            0,
            vec![1, 2, 3],
            vec![false, false, false],
            3,
            &columns,
            &CompressConfig::default(),
        );

        assert!(warm.original_size > 0);
        assert!(warm.compressed_size > 0);

        // 解压回来
        let decompressed = warm.decompress().unwrap();
        assert_eq!(decompressed.len(), 2);

        // 第一列：Int64
        assert_eq!(decompressed[0].data.len(), 3);
        assert!(matches!(decompressed[0].data[0], ColumnValue::Int64(1)));

        // 第二列：String
        assert_eq!(decompressed[1].data.len(), 3);
        assert!(matches!(decompressed[1].data[0], ColumnValue::String(_)));
    }

    #[test]
    fn test_tiered_store_basic() {
        let config = TieredConfig {
            hot_budget: 1000, // 很小的预算
            warm_budget: 2000,
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        // 注册 3 个 Hot 块
        store.register_hot(0, 400);
        store.register_hot(1, 400);
        store.register_hot(2, 400); // 总共 1200 > 1000

        assert!(store.hot_over_budget());
        assert_eq!(store.hot_blocks.len(), 3);

        let stats = store.stats();
        assert_eq!(stats.hot_blocks, 3);
    }

    #[test]
    fn test_tiered_store_demote() {
        let config = TieredConfig {
            hot_budget: 500,
            warm_budget: 5000,
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, 300);
        store.register_hot(1, 300); // 600 > 500

        // 需要降级
        let needs = store.needs_demotion();
        assert!(!needs.is_empty());
        assert_eq!(needs[0], 0); // 最老的先降级

        // 执行降级
        let columns = vec![
            make_column(vec![ColumnValue::Int64(1), ColumnValue::Int64(2)]),
        ];
        store.demote_block(0, vec![1, 2], vec![false, false], 2, &columns);

        assert_eq!(store.tier_of(0), Tier::Warm);
        assert_eq!(store.tier_of(1), Tier::Hot);

        let stats = store.stats();
        assert_eq!(stats.demotions, 1);
    }

    #[test]
    fn test_tiered_store_promote() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        // 直接创建 Warm 块
        let columns = vec![
            make_column(vec![ColumnValue::Int64(42), ColumnValue::Int64(99)]),
        ];
        store.demote_block(5, vec![1, 2], vec![false, false], 2, &columns);

        assert_eq!(store.tier_of(5), Tier::Warm);

        // 晋升回 Hot
        let (decompressed, keys, deleted, row_count) = store.promote_block(5).unwrap();
        assert_eq!(store.tier_of(5), Tier::Hot);
        assert_eq!(keys, vec![1, 2]);
        assert_eq!(row_count, 2);
        assert_eq!(decompressed.len(), 1);

        let stats = store.stats();
        assert_eq!(stats.promotions, 1);
    }

    #[test]
    fn test_tiered_store_evict() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 1, // 极小的 Warm 预算，确保超预算
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        let columns = vec![
            make_column(vec![ColumnValue::Int64(1), ColumnValue::Int64(2)]),
        ];
        store.demote_block(0, vec![1, 2], vec![false, false], 2, &columns);
        store.demote_block(1, vec![3, 4], vec![false, false], 2, &columns);

        // Warm 肯定超预算（budget=1）
        assert!(store.warm_over_budget());

        // 淘汰超预算的
        let evicted = store.evict_over_budget();
        assert!(!evicted.is_empty());

        // 被淘汰的应该在 Cold
        assert_eq!(store.tier_of(evicted[0].block_idx), Tier::Cold);
    }

    #[test]
    fn test_tiered_store_touch_lru() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, 100);
        store.register_hot(1, 100);
        store.register_hot(2, 100);

        // Touch 块 0，使其变为最新
        store.touch_hot(0);

        // LRU 尾部应该是最新的
        assert_eq!(*store.hot_lru.back().unwrap(), 0);

        // 需要降级时，块 1 应该先被选中（最老未 touch 的）
        let needs = store.needs_demotion();
        if !needs.is_empty() {
            assert_eq!(needs[0], 1);
        }
    }

    #[test]
    fn test_tiered_store_stats_summary() {
        let store = TieredStore::new(TieredConfig::default());
        let summary = store.stats_summary();
        assert!(summary.contains("Hot(0 blocks"));
        assert!(summary.contains("Warm(0 blocks"));
    }

    #[test]
    fn test_tiered_store_remove() {
        let config = TieredConfig::default();
        let mut store = TieredStore::new(config);

        store.register_hot(0, 100);
        store.register_hot(1, 200);

        store.remove_block(0);
        assert_eq!(store.tier_of(0), Tier::Cold); // 不在任何层
        assert_eq!(store.tier_of(1), Tier::Hot);
        assert_eq!(store.stats().hot_blocks, 1);
    }

    #[test]
    fn test_warm_block_memory_usage() {
        let columns = vec![
            make_column(vec![ColumnValue::Int64(1), ColumnValue::Int64(2), ColumnValue::Int64(3)]),
        ];
        let warm = WarmBlock::from_columns(
            0,
            vec![1, 2, 3],
            vec![false, false, false],
            3,
            &columns,
            &CompressConfig::default(),
        );

        let usage = warm.memory_usage();
        assert!(usage > 0);
        assert!(usage < warm.original_size); // 压缩后应该更小
    }

    #[test]
    fn test_config_presets() {
        let default = TieredConfig::default();
        assert_eq!(default.hot_budget, 64 * 1024 * 1024);

        let embedded = TieredConfig::embedded();
        assert_eq!(embedded.hot_budget, 8 * 1024 * 1024);

        let server = TieredConfig::server();
        assert_eq!(server.hot_budget, 512 * 1024 * 1024);
    }
}
