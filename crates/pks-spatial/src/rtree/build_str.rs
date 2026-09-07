//! STR (Sort-Tile-Recursive) 批量加载
//!
//! 论文：Leutenegger, Lopez, Edgington. "STR: A Simple and Efficient Algorithm
//! for R-Tree Packing." 1997.
//!
//! 算法 O(N log N)：
//! 1. 按 center.x 排序所有条目
//! 2. 切成 S = ceil(sqrt(N / M)) 个垂直条带
//! 3. 每条带内按 center.y 排序
//! 4. 每 M 个条目打包成一个叶子节点
//! 5. 对叶子的 MBR 递归打包上层，直到只剩 1 个根
//!
//! 优势：节点重叠最小化，查询性能最优。
//! DuckDB / Boost.Geometry / PostGIS 批量导入均用此算法。

use super::geom::Mbr;
use super::types::{Child, Entry, NodeId, RTreeConfig, RTreeIndex, RTreeNode, RowId};

/// 带 rowid 的 MBR 条目（STR 排序用）
pub type Item = (RowId, Mbr);

impl RTreeIndex {
    /// STR 批量加载（列存首选，O(N log N)）
    ///
    /// 输入：(rowid, mbr) 列表
    /// 输出：构建完成的 R-Tree
    pub fn build_str(items: &[Item], config: RTreeConfig) -> Self {
        if items.is_empty() {
            return Self::new(config);
        }
        let mut tree = Self::new(config);
        let m = tree.config.max_entries;

        // 第一步：STR 排序 + 打包叶子节点（底部向上，先分配叶子）
        let leaf_nodes = str_pack_leaves(items, m);
        let mut current: Vec<(NodeId, Mbr)> = Vec::with_capacity(leaf_nodes.len());
        for node in leaf_nodes {
            let mbr = node.mbr;
            let id = tree.alloc_node(node);
            current.push((id, mbr));
        }

        // 第二步：递归打包上层，直到只剩 1 个根
        let mut level: u32 = 0;
        while current.len() > 1 {
            level += 1;
            let mut next: Vec<(NodeId, Mbr)> = Vec::new();
            for chunk in current.chunks(m) {
                let mut node = RTreeNode::new_internal(level);
                for (child_id, child_mbr) in chunk {
                    node.add_entry(Entry {
                        mbr: *child_mbr,
                        child: Child::Internal(*child_id),
                    });
                }
                let mbr = node.mbr;
                let id = tree.alloc_node(node);
                next.push((id, mbr));
            }
            current = next;
        }

        // while 循环保证 current.len() == 1，first 恒 Some
        tree.root = current.first().map(|&(id, _)| id);
        tree.count = items.len();
        tree.height = (level + 1) as usize;
        tree
    }

    /// 从 TypedColumn::Point 提取 MBR 并构建
    pub fn build_from_points(points: &[[f64; 2]], row_ids: &[RowId], config: RTreeConfig) -> Self {
        debug_assert_eq!(points.len(), row_ids.len(), "points and row_ids length mismatch");
        let items: Vec<Item> = points
            .iter()
            .zip(row_ids.iter())
            .map(|(p, id)| (*id, Mbr::from_point(*p)))
            .collect();
        Self::build_str(&items, config)
    }

    /// 从 TypedColumn::Rect 提取 MBR 并构建
    pub fn build_from_rects(rects: &[[f64; 4]], row_ids: &[RowId], config: RTreeConfig) -> Self {
        debug_assert_eq!(rects.len(), row_ids.len(), "rects and row_ids length mismatch");
        let items: Vec<Item> = rects
            .iter()
            .zip(row_ids.iter())
            .map(|(r, id)| (*id, Mbr::from_rect(*r)))
            .collect();
        Self::build_str(&items, config)
    }
}

/// STR 排序 + 打包叶子节点
///
/// 返回未分配的叶子节点列表（调用方负责 alloc_node）
fn str_pack_leaves(items: &[Item], m: usize) -> Vec<RTreeNode> {
    let n = items.len();
    if n == 0 {
        return Vec::new();
    }

    // 计算中心点用于排序
    let mut indexed: Vec<(Item, [f32; 2])> = items
        .iter()
        .map(|item| {
            let c = item.1.center();
            (*item, c)
        })
        .collect();

    // S = ceil(sqrt(N / M))：垂直条带数
    let s = ((n as f64) / (m as f64)).sqrt().ceil() as usize;
    let s = s.max(1);

    // 按 center.x 排序
    indexed.sort_by(|a, b| {
        a.1[0]
            .partial_cmp(&b.1[0])
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut nodes: Vec<RTreeNode> = Vec::new();
    let slice_size = n.div_ceil(s);

    for chunk in indexed.chunks(slice_size) {
        // 条带内按 center.y 排序
        let mut slice = chunk.to_vec();
        slice.sort_by(|a, b| {
            a.1[1]
                .partial_cmp(&b.1[1])
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // 每 M 个打包成叶子节点
        for leaf_chunk in slice.chunks(m) {
            let mut node = RTreeNode::new_leaf();
            for (item, _) in leaf_chunk {
                node.add_entry(Entry {
                    mbr: item.1,
                    child: Child::Leaf(item.0),
                });
            }
            nodes.push(node);
        }
    }

    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gen_points(n: usize, seed: u64) -> Vec<[f64; 2]> {
        let mut x = seed;
        let mut points = Vec::with_capacity(n);
        for _ in 0..n {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let lng = ((x >> 33) as f64 / (1u64 << 31) as f64) * 360.0 - 180.0;
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let lat = ((x >> 33) as f64 / (1u64 << 31) as f64) * 180.0 - 90.0;
            points.push([lng, lat]);
        }
        points
    }

    #[test]
    fn test_build_str_empty() {
        let tree = RTreeIndex::build_str(&[], RTreeConfig::default());
        assert!(tree.is_empty());
        assert_eq!(tree.root, None);
    }

    #[test]
    fn test_build_str_single_leaf() {
        let points = vec![[0.0, 0.0], [1.0, 1.0], [2.0, 2.0]];
        let row_ids: Vec<RowId> = vec![0, 1, 2];
        let tree = RTreeIndex::build_from_points(&points, &row_ids, RTreeConfig::default());
        assert_eq!(tree.len(), 3);
        assert!(tree.root.is_some());
        // 3 个点应放进 1 个叶子节点
        assert_eq!(tree.height(), 1);
    }

    #[test]
    fn test_build_str_multi_level() {
        let config = RTreeConfig {
            max_entries: 4,
            min_entries: 2,
            ..RTreeConfig::default()
        };

        // 10 个点，M=4 → 至少 3 个叶子 → 需要 1 个上层
        let points: Vec<[f64; 2]> = (0..10u32)
            .map(|i| [i as f64 * 10.0, i as f64 * 5.0])
            .collect();
        let row_ids: Vec<RowId> = (0..10).collect();
        let tree = RTreeIndex::build_from_points(&points, &row_ids, config);
        assert_eq!(tree.len(), 10);
        assert!(tree.height() >= 2);
    }

    #[test]
    fn test_build_str_large() {
        let n = 10_000;
        let points = gen_points(n, 42);
        let row_ids: Vec<RowId> = (0..n as u64).collect();
        let tree = RTreeIndex::build_from_points(&points, &row_ids, RTreeConfig::default());

        assert_eq!(tree.len(), n);
        assert!(tree.root.is_some());

        // 根 MBR 应覆盖所有点
        let root_mbr = tree.root_mbr().unwrap();
        let min_x = points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
        let max_x = points
            .iter()
            .map(|p| p[0])
            .fold(f64::NEG_INFINITY, f64::max);
        assert!(root_mbr.min[0] as f64 <= min_x + 0.01);
        assert!(root_mbr.max[0] as f64 >= max_x - 0.01);
    }

    #[test]
    fn test_build_from_rects() {
        let rects = vec![
            [0.0, 0.0, 1.0, 1.0],
            [2.0, 2.0, 3.0, 3.0],
            [4.0, 0.0, 5.0, 1.0],
        ];
        let row_ids: Vec<RowId> = vec![10, 20, 30];
        let tree = RTreeIndex::build_from_rects(&rects, &row_ids, RTreeConfig::default());
        assert_eq!(tree.len(), 3);
    }
}
