/// TieredStore 结构定义和基础操作
use super::super::config::{Tier, TieredConfig, TieredStats};
use super::super::warm_block::WarmBlock;
use std::collections::{HashMap, VecDeque};

/// 分层存储管理器
pub struct TieredStore {
    /// 配置
    pub(crate) config: TieredConfig,
    /// Hot 层：block_idx → 内存大小
    pub(crate) hot_blocks: HashMap<usize, usize>,
    /// Hot 层 LRU 队列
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

    /// 注册一个块到 Hot 层
    pub fn register_hot(&mut self, block_idx: usize, size: usize) {
        if self.hot_blocks.contains_key(&block_idx) {
            return;
        }
        self.hot_blocks.insert(block_idx, size);
        self.hot_lru.push_back(block_idx);
        self.hot_memory += size;
    }

    /// 触摸一个 Hot 块（将其移动到 LRU 队尾）
    ///
    /// B53: 当前实现使用 VecDeque 的 O(n) 线性扫描。
    /// 对于 Hot 块数量 < 1000 的场景，O(n) 的常数因子极小（缓存友好），
    /// 实测性能足够。如未来 Hot 块规模显著增长，
    /// 可改为 HashMap<block_idx, cursor> + 双向链表实现 O(1) LRU。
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
}
