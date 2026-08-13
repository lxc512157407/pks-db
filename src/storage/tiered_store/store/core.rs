use super::super::BlockHandle;
/// TieredStore 结构定义和基础操作
///
/// 论文支撑: O'Neil, E. J. et al. (1993). "The LRU-K Page Replacement Algorithm".
/// 以及 Megiddo, N. & Modha, D. S. (2003). "ARC: A Self-Tuning, Low Overhead
/// Replacement Cache". FAST 2003.
use super::super::config::{Tier, TieredConfig, TieredStats};
use super::super::warm_block::WarmBlock;
use std::collections::HashMap;

/// 索引双向链表节点（用于 O(1) LRU）
#[derive(Debug, Clone, Default)]
struct LruNode {
    prev: Option<usize>,
    next: Option<usize>,
}

/// O(1) LRU 链表
///
/// B53 修复：使用索引双向链表替代 VecDeque，实现 O(1) touch/remove。
#[derive(Debug, Clone, Default)]
pub(crate) struct IndexLru {
    /// 节点映射：block_idx → (prev, next)
    nodes: HashMap<usize, LruNode>,
    /// 头部（最近最少使用）
    head: Option<usize>,
    /// 尾部（最近最多使用）
    tail: Option<usize>,
}

impl IndexLru {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.nodes.len()
    }

    /// 将块添加到 LRU 尾部（最近最多使用）
    pub(crate) fn push_back(&mut self, block_idx: usize) {
        if self.nodes.contains_key(&block_idx) {
            return;
        }
        let node = LruNode {
            prev: self.tail,
            next: None,
        };
        self.nodes.insert(block_idx, node);
        if let Some(tail_node) = self.tail.and_then(|tail| self.nodes.get_mut(&tail)) {
            tail_node.next = Some(block_idx);
        }
        self.tail = Some(block_idx);
        if self.head.is_none() {
            self.head = Some(block_idx);
        }
    }

    /// 将块移动到 LRU 尾部（O(1)）
    ///
    /// BATCH6-🔴-1.2 审计（误报）：touch() 调用 detach() 摘除节点后，
    /// 手动构造新 LruNode{prev: self.tail, next: None} 并 insert 覆盖旧条目。
    /// detach() 虽然不清除被摘除节点的 prev/next，但 touch() 的 insert 会用全新
    /// LruNode 覆盖 nodes[block_idx]，因此不存在"悬空引用"问题。
    pub(crate) fn touch(&mut self, block_idx: usize) {
        if !self.nodes.contains_key(&block_idx) {
            return;
        }
        // 如果已经是尾部，无需移动
        if self.tail == Some(block_idx) {
            return;
        }
        // 从当前位置摘除（detach 保留 nodes 条目，仅断开链表连接）。
        self.detach(block_idx);
        // 重新链接到尾部。修复：不能用 push_back —— 它会因 contains_key(block_idx)
        // 为 true 而提前返回，导致 detach 后节点从链表孤立（to_vec 迭代不到），
        // 使被 touch 的块在 LRU 顺序中"消失"，破坏淘汰正确性。必须手动重链。
        let node = LruNode {
            prev: self.tail,
            next: None,
        };
        if let Some(tail_idx) = self.tail
            && let Some(tail_node) = self.nodes.get_mut(&tail_idx)
        {
            tail_node.next = Some(block_idx);
        }
        self.nodes.insert(block_idx, node);
        self.tail = Some(block_idx);
        if self.head.is_none() {
            self.head = Some(block_idx);
        }
    }

    /// 移除并返回头部（最近最少使用）
    pub(crate) fn pop_front(&mut self) -> Option<usize> {
        let head = self.head?;
        self.remove(head);
        Some(head)
    }

    /// 移除指定块（O(1)）
    pub(crate) fn remove(&mut self, block_idx: usize) {
        if !self.nodes.contains_key(&block_idx) {
            return;
        }
        self.detach(block_idx);
        self.nodes.remove(&block_idx);
    }

    /// 从链表中摘除节点（不删除节点数据）
    ///
    /// BATCH6-🟡-3.2 审计（确认，低风险）：detach() 用 self.nodes[&block_idx] 直接索引，
    /// 若 block_idx 不在 nodes 中会 panic。所有当前调用方（remove/touch）都在调用前
    /// 检查了 contains_key，但 detach() 自身无防御。建议加 debug_assert 以便调试时
    /// 捕捉误用。
    #[allow(dead_code)] // used via #[cfg(test)] path in some builds; lint suppressed for consistency
    fn detach(&mut self, block_idx: usize) {
        debug_assert!(
            self.nodes.contains_key(&block_idx),
            "detach: block_idx {} not in LRU",
            block_idx
        );
        let node = self.nodes[&block_idx].clone();
        // 更新前驱节点的 next
        if let Some(prev) = node.prev {
            if let Some(prev_node) = self.nodes.get_mut(&prev) {
                prev_node.next = node.next;
            }
        } else {
            // 是头部
            self.head = node.next;
        }
        // 更新后继节点的 prev
        if let Some(next) = node.next {
            if let Some(next_node) = self.nodes.get_mut(&next) {
                next_node.prev = node.prev;
            }
        } else {
            // 是尾部
            self.tail = node.prev;
        }
    }

    /// 获取所有块（按 LRU 顺序，从头部到尾部）
    #[allow(dead_code)]
    pub(crate) fn to_vec(&self) -> Vec<usize> {
        let mut result = Vec::with_capacity(self.nodes.len());
        let mut current = self.head;
        while let Some(idx) = current {
            result.push(idx);
            current = self.nodes[&idx].next;
        }
        result
    }

    /// 返回迭代器（按 LRU 顺序，从头部到尾部）
    pub(crate) fn iter(&self) -> IndexLruIter<'_> {
        IndexLruIter {
            lru: self,
            current: self.head,
        }
    }
}

/// IndexLru 迭代器
pub(crate) struct IndexLruIter<'a> {
    lru: &'a IndexLru,
    current: Option<usize>,
}

impl<'a> Iterator for IndexLruIter<'a> {
    type Item = usize;

    fn next(&mut self) -> Option<Self::Item> {
        let idx = self.current?;
        self.current = self.lru.nodes[&idx].next;
        Some(idx)
    }
}

/// 实现 IntoIterator for &IndexLru，支持 `for &idx in &lru` 语法
impl<'a> IntoIterator for &'a IndexLru {
    type Item = usize;
    type IntoIter = IndexLruIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// 分层存储管理器
pub struct TieredStore {
    /// 配置
    pub(crate) config: TieredConfig,
    /// Hot 层：block_idx → 内存大小
    pub(crate) hot_blocks: HashMap<usize, usize>,
    /// Hot 层 LRU 链表（O(1) 操作）
    /// B53: 使用索引双向链表替代 VecDeque，实现 O(1) touch/remove。
    pub(crate) hot_lru: IndexLru,
    /// Hot 层总内存
    pub(crate) hot_memory: usize,
    /// Warm 层：block_idx → WarmBlock
    pub(crate) warm_blocks: HashMap<usize, WarmBlock>,
    /// Warm 层 LRU 链表（O(1) 操作）
    pub(crate) warm_lru: IndexLru,
    /// Warm 层总内存
    pub(crate) warm_memory: usize,
    /// Cold 层块索引 → (持久化 handle, 最后访问时间 unix_secs)。
    ///
    /// H59 原用 HashSet<usize>（O(1) 删除）；升级为 HashMap 以携带 handle，
    /// 使 ensure_block_hot 的 cold recovery 能用真实 handle 调 read_block
    /// 恢复块（LocalFile/ObjectStore 后端不认 lsn_for，只认 handle）。
    /// evict_one 先插入空 Vec 占位，record_cold_handle 随后填真实 handle。
    pub(crate) cold_blocks: HashMap<usize, (BlockHandle, u64)>,
    /// 统计
    pub(crate) stats: TieredStats,
}

impl TieredStore {
    pub fn new(config: TieredConfig) -> Self {
        TieredStore {
            config,
            hot_blocks: HashMap::new(),
            hot_lru: IndexLru::new(),
            hot_memory: 0,
            warm_blocks: HashMap::new(),
            warm_lru: IndexLru::new(),
            warm_memory: 0,
            cold_blocks: HashMap::new(),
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

    /// 触摸一个 Hot 块（将其移动到 LRU 队尾，O(1)）
    ///
    /// B53 修复：使用索引双向链表实现 O(1) touch，替代原 VecDeque O(n) 线性扫描。
    pub fn touch_hot(&mut self, block_idx: usize) {
        self.hot_lru.touch(block_idx);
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

    /// Size-aware 晋升保护：单块不得超过可用 Hot 空间的一半
    pub(crate) fn size_aware_promote_allowed(&self, size_bytes: usize) -> bool {
        // BugHunt-R2 FIX (BUG-19): available 可能为 0 时除零 panic
        let available = self.config.hot_budget.saturating_sub(self.hot_memory);
        if available == 0 {
            return false; // 无可用空间，禁止升级
        }
        size_bytes <= available / 2
    }

    /// 获取分层存储配置（只读）
    pub fn config(&self) -> &TieredConfig {
        &self.config
    }

    // ========================================================================
    // Cold block lifecycle（GC / expiration）
    // ========================================================================

    /// 记录 cold 块的写入时间（evict 成功后调用）。
    pub fn record_cold(&mut self, block_idx: usize, handle: BlockHandle, now_secs: u64) {
        self.cold_blocks.insert(block_idx, (handle, now_secs));
    }

    /// 更新 cold 块的访问时间（cold recovery / promote 成功后调用）。
    pub fn touch_cold(&mut self, block_idx: usize, now_secs: u64) {
        if let Some(entry) = self.cold_blocks.get_mut(&block_idx) {
            entry.1 = now_secs;
        }
    }

    /// 扫描并返回超过保留期的 cold block（不删除，由调用方删除持久化）。
    pub fn evict_cold_expired(&self, retention_secs: u64) -> Vec<(usize, BlockHandle)> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.cold_blocks
            .iter()
            .filter_map(|(&idx, (handle, ts))| {
                if now.saturating_sub(*ts) >= retention_secs {
                    Some((idx, handle.clone()))
                } else {
                    None
                }
            })
            .collect()
    }

    /// 从 cold_blocks 移除一个块（删除成功后调用）。
    pub fn remove_cold(&mut self, block_idx: usize) {
        self.cold_blocks.remove(&block_idx);
    }
}

#[cfg(test)]
#[path = "core_tests.rs"]
mod tests;
