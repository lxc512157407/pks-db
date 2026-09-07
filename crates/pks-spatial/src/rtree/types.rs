//! R-Tree 核心数据结构
//!
//! 定义 R-Tree 的配置、节点、索引主体。
//!
//! 设计参考：HNSW types.rs（PLMutex/free_list 范式）、DuckDB R-Tree、SQLite R*-Tree
//!
//! 存储策略：
//! - 节点用 Vec<Option<RTreeNode>> 存储，free_list 复用空位（仿 HNSW）
//! - 叶子节点存 (MBR, rowid)，精确几何仍在主列存 TypedColumn::Point/Rect
//! - 节点容量 max_entries=128（DuckDB 默认），min=0.4×max

use std::collections::HashSet;

use super::geom::Mbr;

/// 外部行 ID（对应主列存的 rowid）
pub type RowId = u64;
/// 内部节点 ID（在 nodes Vec 中的索引）
pub(crate) type NodeId = u32;

/// Split 策略
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SplitStrategy {
    /// R* 算法：overlap 启发式 + 强制 reinsert + axis-choose（P1 阶段实现）
    RStar,
    /// STR 批量打包（仅用于 build，不支持动态插入）
    Str,
}

/// R-Tree 配置
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RTreeConfig {
    /// 每节点最大条目数
    pub max_entries: usize,
    /// 每节点最小条目数
    pub min_entries: usize,
    /// 强制 reinsert 比例（R* 默认 0.3，P1 阶段使用）
    pub reinsert_p: f32,
    /// Split 策略
    pub strategy: SplitStrategy,
    /// 维度（当前固定 2）
    pub dims: u8,
}

impl Default for RTreeConfig {
    fn default() -> Self {
        Self {
            max_entries: 128,
            min_entries: 51, // ceil(0.4 * 128) = 52, 取 51
            reinsert_p: 0.3,
            strategy: SplitStrategy::Str, // MVP 默认 STR（只读）
            dims: 2,
        }
    }
}

/// 节点条目：一个 MBR + 指向子节点或叶子的指针
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub mbr: Mbr,
    pub child: Child,
}

/// 条目的子指针
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Child {
    /// 叶子：指向主列存行
    Leaf(RowId),
    /// 内部：指向子节点 ID
    Internal(NodeId),
}

/// R-Tree 节点
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RTreeNode {
    /// 0 = 叶子层，>0 = 内部层
    pub level: u32,
    /// 条目数组，容量 [min_entries, max_entries]
    pub entries: Vec<Entry>,
    /// 节点自身的 MBR（所有条目 MBR 的外并，缓存以加速查询）
    pub mbr: Mbr,
}

impl RTreeNode {
    /// 创建空叶子节点（level=0）
    pub fn new_leaf() -> Self {
        Self {
            level: 0,
            entries: Vec::new(),
            mbr: Mbr::empty(),
        }
    }

    /// 创建空内部节点
    pub fn new_internal(level: u32) -> Self {
        Self {
            level,
            entries: Vec::new(),
            mbr: Mbr::empty(),
        }
    }

    /// 是否为叶子节点
    pub fn is_leaf(&self) -> bool {
        self.level == 0
    }

    /// 重新计算节点 MBR（所有条目 MBR 的外并）
    pub fn recompute_mbr(&mut self) {
        if self.entries.is_empty() {
            self.mbr = Mbr::empty();
            return;
        }
        // entries 非空保证 first 返回 Some，用 get + unwrap_or_else 满足 clippy
        let Some(first) = self.entries.first() else {
            unreachable!("entries just checked non-empty");
        };
        let mut mbr = first.mbr;
        for e in self.entries.iter().skip(1) {
            mbr = mbr.union(&e.mbr);
        }
        self.mbr = mbr;
    }

    /// 添加条目并更新 MBR
    pub fn add_entry(&mut self, entry: Entry) {
        if self.entries.is_empty() {
            self.mbr = entry.mbr;
        } else {
            self.mbr = self.mbr.union(&entry.mbr);
        }
        self.entries.push(entry);
    }
}

/// R-Tree 索引主体
#[derive(Debug)]
pub struct RTreeIndex {
    /// 所有节点（free_list 复用空位）
    pub(crate) nodes: Vec<Option<RTreeNode>>,
    /// 根节点 ID
    pub(crate) root: Option<NodeId>,
    /// 配置
    pub(crate) config: RTreeConfig,
    /// 空节点回收列表
    pub(crate) free_list: Vec<NodeId>,
    /// 惰性删除墓碑
    pub(crate) tombstoned: HashSet<RowId>,
    /// 树高（叶子层 = 0）
    pub(crate) height: usize,
    /// 条目总数（不含墓碑）
    pub(crate) count: usize,
}

impl RTreeIndex {
    /// 创建空索引
    pub fn new(config: RTreeConfig) -> Self {
        Self {
            nodes: Vec::new(),
            root: None,
            config,
            free_list: Vec::new(),
            tombstoned: HashSet::new(),
            height: 0,
            count: 0,
        }
    }

    /// 条目总数（不含墓碑）
    pub fn len(&self) -> usize {
        self.count
    }

    /// 是否为空
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// 树高
    pub fn height(&self) -> usize {
        self.height
    }

    /// 节点总数
    pub fn node_count(&self) -> usize {
        self.nodes.iter().filter(|n| n.is_some()).count()
    }

    /// 分配新节点，返回 NodeId
    pub(crate) fn alloc_node(&mut self, node: RTreeNode) -> NodeId {
        if let Some(id) = self.free_list.pop() {
            // free_list 中的 id 均来自释放的合法节点位，恒在界内；get_mut 兜底
            if let Some(slot) = self.nodes.get_mut(id as usize) {
                *slot = Some(node);
            }
            id
        } else {
            let id = self.nodes.len() as NodeId;
            self.nodes.push(Some(node));
            id
        }
    }

    /// 获取节点引用（只读）
    ///
    /// # Panics
    /// 节点 ID 不存在或已释放时 panic（内部不变量违约，仅代码 Bug 可触发）。
    #[inline]
    pub(crate) fn get_node(&self, id: NodeId) -> &RTreeNode {
        // id 由 alloc_node 发放且随节点生命周期回收（free_list），恒在界内
        #[allow(clippy::expect_used)] // 真不变量：id 由 alloc_node 发放，恒存在
        {
            self.nodes
                .get(id as usize)
                .and_then(|n| n.as_ref())
                .expect("RTreeIndex: node ID does not exist or already released")
        }
    }

    /// 获取节点可变引用
    ///
    /// # Panics
    /// 节点 ID 不存在或已释放时 panic（内部不变量违约，仅代码 Bug 可触发）。
    #[inline]
    pub(crate) fn get_node_mut(&mut self, id: NodeId) -> &mut RTreeNode {
        #[allow(clippy::expect_used)] // 真不变量：id 由 alloc_node 发放，恒存在
        {
            self.nodes
                .get_mut(id as usize)
                .and_then(|n| n.as_mut())
                .expect("RTreeIndex: node ID does not exist or already released")
        }
    }

    /// 根节点 MBR（整棵树的外包矩形）
    pub fn root_mbr(&self) -> Option<Mbr> {
        self.root.map(|id| self.get_node(id).mbr)
    }
}

impl Default for RTreeIndex {
    fn default() -> Self {
        Self::new(RTreeConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_default() {
        let c = RTreeConfig::default();
        assert_eq!(c.max_entries, 128);
        assert_eq!(c.min_entries, 51);
        assert_eq!(c.dims, 2);
        assert_eq!(c.strategy, SplitStrategy::Str);
    }

    #[test]
    fn test_node_leaf_vs_internal() {
        let leaf = RTreeNode::new_leaf();
        assert!(leaf.is_leaf());
        assert_eq!(leaf.level, 0);

        let internal = RTreeNode::new_internal(1);
        assert!(!internal.is_leaf());
        assert_eq!(internal.level, 1);
    }

    #[test]
    fn test_node_add_entry_updates_mbr() {
        let mut node = RTreeNode::new_leaf();
        assert!(node.mbr.is_empty());

        let e1 = Entry {
            mbr: Mbr::from_rect_f32([0.0, 0.0, 1.0, 1.0]),
            child: Child::Leaf(0),
        };
        node.add_entry(e1);
        assert_eq!(node.mbr, Mbr::from_rect_f32([0.0, 0.0, 1.0, 1.0]));

        let e2 = Entry {
            mbr: Mbr::from_rect_f32([2.0, 2.0, 3.0, 3.0]),
            child: Child::Leaf(1),
        };
        node.add_entry(e2);
        assert_eq!(node.mbr, Mbr::from_rect_f32([0.0, 0.0, 3.0, 3.0]));
    }

    #[test]
    fn test_index_empty() {
        let tree = RTreeIndex::new(RTreeConfig::default());
        assert!(tree.is_empty());
        assert_eq!(tree.len(), 0);
        assert_eq!(tree.height(), 0);
        assert_eq!(tree.root_mbr(), None);
    }

    #[test]
    fn test_alloc_and_get_node() {
        let mut tree = RTreeIndex::new(RTreeConfig::default());
        let node = RTreeNode::new_leaf();
        let id = tree.alloc_node(node);
        assert_eq!(id, 0);
        assert!(tree.get_node(id).is_leaf());

        // 第二个节点
        let node2 = RTreeNode::new_internal(1);
        let id2 = tree.alloc_node(node2);
        assert_eq!(id2, 1);
        assert!(!tree.get_node(id2).is_leaf());
    }
}
