//! R-Tree 查询算法
//!
//! 实现：
//! - 窗口查询（DFS，仅深入相交子树）
//! - 包含查询（点落入哪个叶子 MBR）
//! - KNN（best-first 优先队列，MINDIST 剪枝，Roussopoulos 1995）
//! - 半径查询
//!
//! 查询语义：
//! - 窗口查询返回 MBR 与查询框相交的所有叶子条目（粗筛，需精确谓词兜底）
//! - KNN 返回精确距离排序的 Top-K（点的 MBR 就是点本身，MINDIST = 精确距离）

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use super::geom::Mbr;
use super::types::{Child, NodeId, RTreeIndex, RowId};

/// 可比较的 f32（用 total_cmp 实现 Ord）
#[derive(Clone, Copy, Debug)]
struct OrdF32(f32);

impl PartialEq for OrdF32 {
    fn eq(&self, other: &Self) -> bool {
        self.0.total_cmp(&other.0) == Ordering::Equal
    }
}

impl Eq for OrdF32 {}

impl PartialOrd for OrdF32 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrdF32 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// 优先队列元素
#[derive(Clone, Debug)]
struct HeapItem {
    dist: OrdF32,
    kind: HeapKind,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.dist == other.dist
    }
}

impl Eq for HeapItem {}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap 是 max-heap，我们想要 min-heap（最小距离优先）
        // 所以反转比较
        other.dist.cmp(&self.dist)
    }
}

#[derive(Clone, Debug)]
enum HeapKind {
    /// 内部节点，需要展开
    Node(NodeId),
    /// 叶子条目（精确距离已确定）
    Leaf(RowId),
}

impl RTreeIndex {
    /// 窗口查询：返回 MBR 与 query 相交的所有叶子条目 rowid
    ///
    /// 对应 geom && bbox / ST_Intersects 粗筛
    pub fn search_window(&self, query: &Mbr) -> Vec<RowId> {
        let root = match self.root {
            Some(id) => id,
            None => return Vec::new(),
        };

        let mut result = Vec::new();
        let mut stack = vec![root];

        while let Some(node_id) = stack.pop() {
            let node = self.get_node(node_id);
            for entry in &node.entries {
                if !entry.mbr.intersects(query) {
                    continue;
                }
                match &entry.child {
                    Child::Leaf(row_id) => {
                        if !self.tombstoned.contains(row_id) {
                            result.push(*row_id);
                        }
                    }
                    Child::Internal(child_id) => {
                        stack.push(*child_id);
                    }
                }
            }
        }

        result
    }

    /// 包含查询：返回 MBR 包含给定点的所有叶子条目 rowid
    ///
    /// 对应 ST_Contains 粗筛（注意：这是 MBR 包含，非精确几何包含）
    pub fn search_contains(&self, p: [f32; 2]) -> Vec<RowId> {
        let root = match self.root {
            Some(id) => id,
            None => return Vec::new(),
        };

        let mut result = Vec::new();
        let mut stack = vec![root];

        while let Some(node_id) = stack.pop() {
            let node = self.get_node(node_id);
            for entry in &node.entries {
                if !entry.mbr.contains_point(p) {
                    continue;
                }
                match &entry.child {
                    Child::Leaf(row_id) => {
                        if !self.tombstoned.contains(row_id) {
                            result.push(*row_id);
                        }
                    }
                    Child::Internal(child_id) => {
                        stack.push(*child_id);
                    }
                }
            }
        }

        result
    }

    /// KNN：返回离查询点最近的 k 个条目（精确，best-first）
    ///
    /// 算法：Roussopoulos et al. "Nearest Neighbor Queries", SIGMOD 1995
    /// 使用 MINDIST 剪枝的 best-first 搜索
    ///
    /// 对应 ORDER BY geom <-> point LIMIT k
    pub fn search_knn(&self, p: [f32; 2], k: usize) -> Vec<(RowId, f64)> {
        if k == 0 {
            return Vec::new();
        }
        let root = match self.root {
            Some(id) => id,
            None => return Vec::new(),
        };

        let mut heap = BinaryHeap::new();
        heap.push(HeapItem {
            dist: OrdF32(0.0),
            kind: HeapKind::Node(root),
        });

        let mut result: Vec<(RowId, f64)> = Vec::with_capacity(k);

        while result.len() < k {
            let item = match heap.pop() {
                Some(it) => it,
                None => break, // 堆空，没有更多结果
            };

            match item.kind {
                HeapKind::Node(node_id) => {
                    let node = self.get_node(node_id);
                    for entry in &node.entries {
                        let dist = entry.mbr.mindist_sq(p);
                        match &entry.child {
                            Child::Leaf(row_id) => {
                                if !self.tombstoned.contains(row_id) {
                                    heap.push(HeapItem {
                                        dist: OrdF32(dist),
                                        kind: HeapKind::Leaf(*row_id),
                                    });
                                }
                            }
                            Child::Internal(child_id) => {
                                heap.push(HeapItem {
                                    dist: OrdF32(dist),
                                    kind: HeapKind::Node(*child_id),
                                });
                            }
                        }
                    }
                }
                HeapKind::Leaf(row_id) => {
                    // 叶子到达，精确距离已确定（点的 MINDIST = 点到 MBR 的距离）
                    // 对于点数据，MBR 就是点本身，MINDIST = 0（点在 MBR 内）
                    // 对于矩形数据，MINDIST 是到 MBR 边界的最短距离
                    result.push((row_id, item.dist.0 as f64));
                }
            }
        }

        result
    }

    /// 半径查询：返回离查询点 radius 范围内的所有条目
    ///
    /// 对应 ST_DWithin
    pub fn search_radius(&self, p: [f32; 2], radius: f64) -> Vec<(RowId, f64)> {
        let root = match self.root {
            Some(id) => id,
            None => return Vec::new(),
        };

        let radius_sq = (radius * radius) as f32;
        let mut result = Vec::new();
        let mut stack = vec![root];

        while let Some(node_id) = stack.pop() {
            let node = self.get_node(node_id);
            for entry in &node.entries {
                let dist_sq = entry.mbr.mindist_sq(p);
                if dist_sq > radius_sq {
                    continue;
                }
                match &entry.child {
                    Child::Leaf(row_id) => {
                        if !self.tombstoned.contains(row_id) {
                            result.push((*row_id, dist_sq as f64));
                        }
                    }
                    Child::Internal(child_id) => {
                        stack.push(*child_id);
                    }
                }
            }
        }

        result
    }

    /// 统计：所有叶子条目总数（不含墓碑）
    ///
    /// 审计21 🟠-3 修复：原 `self.count - self.tombstoned.len()` 是双减——`count`
    /// 本身已不含墓碑（见 types.rs:147 注释「条目总数（不含墓碑）」），再减一次
    /// 会在 tombstoned 非空时得到错误结果（debug 下 usize 下溢 panic / release wrap）。
    /// 当前无插入墓碑的路径（tombstoned 恒空），故 latent；改为直接返回 count。
    pub fn count_alive(&self) -> usize {
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtree::types::RTreeConfig;

    fn build_test_tree() -> RTreeIndex {
        // 构建一个 100 个点的树，分布在 10×10 网格上
        let mut points = Vec::new();
        for i in 0..10u32 {
            for j in 0..10u32 {
                points.push([i as f64, j as f64]);
            }
        }
        let row_ids: Vec<RowId> = (0..100).collect();
        RTreeIndex::build_from_points(&points, &row_ids, RTreeConfig::default())
    }

    #[test]
    fn test_search_window_basic() {
        let tree = build_test_tree();
        let query = Mbr::from_rect_f32([2.0, 2.0, 4.0, 4.0]);

        let hits = tree.search_window(&query);
        // 应该包含 (2,2) 到 (4,4) 范围内的点
        // 实际 9 个点：(2,2)(2,3)(2,4)(3,2)(3,3)(3,4)(4,2)(4,3)(4,4)
        assert_eq!(hits.len(), 9);
    }

    #[test]
    fn test_search_window_full() {
        let tree = build_test_tree();
        let query = Mbr::from_rect_f32([0.0, 0.0, 9.0, 9.0]);

        let hits = tree.search_window(&query);
        assert_eq!(hits.len(), 100);
    }

    #[test]
    fn test_search_window_empty() {
        let tree = build_test_tree();
        let query = Mbr::from_rect_f32([100.0, 100.0, 200.0, 200.0]);

        let hits = tree.search_window(&query);
        assert_eq!(hits.len(), 0);
    }

    #[test]
    fn test_search_window_point() {
        let tree = build_test_tree();
        let query = Mbr::from_point_f32([5.0, 5.0]);

        let hits = tree.search_window(&query);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn test_search_contains_point() {
        let tree = build_test_tree();
        let hits = tree.search_contains([3.0, 7.0]);
        // 点 (3,7) 应被点 MBR 精确包含
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn test_search_knn_basic() {
        let tree = build_test_tree();
        let hits = tree.search_knn([5.5, 5.5], 3);

        assert_eq!(hits.len(), 3);
        // 最近 3 个点应该是 (5,5)(5,6)(6,5) 距离均为 0.5
        // 或 (6,6) 距离 0.707...
        let _nearest = hits[0].0;
        // row_id 对应 point: row_id = y * 10 + x? 不对，row_id = i*10+j
        // points = [0,0][0,1]...[0,9][1,0]... → row_id = i*10+j
        // (5,5) → row_id=55, 距离 0.5
        // (5,6) → row_id=56, 距离 0.5
        // (6,5) → row_id=65, 距离 0.5
        // (6,6) → row_id=66, 距离 0.707
        assert!(hits[0].1 <= hits[1].1); // 升序
        assert!(hits[1].1 <= hits[2].1);
    }

    #[test]
    fn test_search_knn_k_zero() {
        let tree = build_test_tree();
        let hits = tree.search_knn([5.0, 5.0], 0);
        assert!(hits.is_empty());
    }

    #[test]
    fn test_search_knn_more_than_exist() {
        let points = vec![[0.0, 0.0], [1.0, 1.0]];
        let row_ids: Vec<RowId> = vec![0, 1];
        let tree = RTreeIndex::build_from_points(&points, &row_ids, RTreeConfig::default());

        let hits = tree.search_knn([5.0, 5.0], 10);
        assert_eq!(hits.len(), 2); // 只有 2 个点
    }

    #[test]
    fn test_search_radius() {
        let tree = build_test_tree();
        // 搜索 (5,5) 半径 1.5 范围内的点
        let hits = tree.search_radius([5.0, 5.0], 1.5);
        // (5,5) 距离 0, (4,5)(5,4)(6,5)(5,6) 距离 1
        // (4,4)(4,6)(6,4)(6,6) 距离 1.414
        assert!(hits.len() >= 5); // 至少 5 个
    }

    #[test]
    fn test_search_empty_tree() {
        let tree = RTreeIndex::new(RTreeConfig::default());
        assert!(
            tree.search_window(&Mbr::from_rect_f32([0.0, 0.0, 1.0, 1.0]))
                .is_empty()
        );
        assert!(tree.search_knn([0.0, 0.0], 5).is_empty());
        assert!(tree.search_radius([0.0, 0.0], 10.0).is_empty());
        assert!(tree.search_contains([0.0, 0.0]).is_empty());
    }

    #[test]
    fn test_search_window_recall() {
        // 验证零假阴性：R-Tree 窗口查询应找到所有相交的 MBR
        let n = 1000;
        let mut points = Vec::new();
        let mut x = 12345u64;
        for _i in 0..n {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let lng = ((x >> 33) as f64 / (1u64 << 31) as f64) * 100.0;
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let lat = ((x >> 33) as f64 / (1u64 << 31) as f64) * 100.0;
            points.push([lng, lat]);
        }
        let row_ids: Vec<RowId> = (0..n as u64).collect();
        let tree = RTreeIndex::build_from_points(&points, &row_ids, RTreeConfig::default());

        let query = Mbr::from_rect_f32([20.0, 20.0, 40.0, 40.0]);
        let hits = tree.search_window(&query);

        // 暴力扫描对比
        let brute: Vec<RowId> = points
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                p[0] as f32 >= query.min[0]
                    && p[0] as f32 <= query.max[0]
                    && p[1] as f32 >= query.min[1]
                    && p[1] as f32 <= query.max[1]
            })
            .map(|(i, _)| i as RowId)
            .collect();

        // R-Tree 结果应包含暴力扫描的所有结果（零假阴性）
        let hit_set: std::collections::HashSet<RowId> = hits.into_iter().collect();
        for id in &brute {
            assert!(
                hit_set.contains(id),
                "假阴性：rowid {} 在暴力扫描中但不在 R-Tree 结果中",
                id
            );
        }
    }

    /// count_alive：初始计数 = 插入数，删除后递减。
    ///
    /// delete 是惰性墓碑语义：**任何** rowid 首次删除都返回 true 并递减 count
    /// （不校验存在性——R-Tree O(1) 惰性删除的设计权衡，search 侧靠墓碑过滤）。
    /// 重复删同一 rowid 才返回 false。本测试把该契约固化。
    #[test]
    fn test_count_alive_tracks_delete() {
        let mut tree = build_test_tree();
        let initial = tree.count_alive();
        assert!(initial > 0, "预置树应有存活条目");

        // 删一条已存在的 → 计数递减
        assert!(tree.delete(0));
        assert_eq!(tree.count_alive(), initial - 1, "删除后 count_alive 应递减");

        // 重复删同一 rowid → false（墓碑已存在），计数不再变
        assert!(!tree.delete(0));
        assert_eq!(tree.count_alive(), initial - 1, "重复删除不应二次递减");

        // 首次删"从未存在"的 rowid → true 且计数递减（宽松墓碑语义）
        assert!(tree.delete(9999), "首次删除任意 rowid 均成功（墓碑语义）");
        assert_eq!(tree.count_alive(), initial - 2, "墓碑语义下计数仍递减");
    }

    /// 空树 count_alive = 0
    #[test]
    fn test_count_alive_empty_tree() {
        let tree = RTreeIndex::new(RTreeConfig::default());
        assert_eq!(tree.count_alive(), 0);
    }
}
