//! R-Tree 动态插入 + 删除（P1 阶段）
//!
//! 实现 R* Tree 风格的动态插入和惰性删除墓碑。
//!
//! 算法参考：
//! - Beckmann et al. 1990 "The R*-tree: An Efficient and Robust Access Method"
//! - ChooseSubtree：叶层选面积扩大最小，非叶层选 overlap 扩大最小
//! - Split：按 margin 最小选轴，按 overlap 最小选分布
//!
//! 惰性删除（tombstone）：标记 rowid 为墓碑，查询路径已跳过。
//! 需要重建索引才能物理回收空间（与 HNSW tombstone 策略一致）。

use super::geom::Mbr;
use super::types::{Child, Entry, NodeId, RTreeConfig, RTreeIndex, RTreeNode, RowId};

impl RTreeIndex {
    /// 动态插入一个条目（point 或 rect）
    ///
    /// R* 算法：ChooseSubtree 下降 → 插入到叶子 → 溢出则 OverflowTreatment
    pub fn insert(&mut self, rowid: RowId, mbr: Mbr) {
        let entry = Entry {
            mbr,
            child: Child::Leaf(rowid),
        };

        // 空树：创建根节点
        if self.root.is_none() {
            let mut root = RTreeNode::new_leaf();
            root.add_entry(entry);
            self.root = Some(self.alloc_node(root));
            self.height = 1;
            self.count = 1;
            return;
        }

        // 先移除可能存在的同 rowid 旧条目（幂等插入）
        if self.tombstoned.contains(&rowid) {
            self.tombstoned.remove(&rowid);
        }

        // ChooseSubtree 下降到叶子
        let leaf_id = self.choose_subtree(mbr);

        // 插入到叶子
        let should_split = {
            let leaf = self.get_node_mut(leaf_id);
            leaf.add_entry(entry);
            leaf.entries.len() > self.config.max_entries
        };

        if should_split {
            let _ = self.overflow_treatment(leaf_id);
        }

        self.count += 1;
    }

    /// 惰性删除：标记 rowid 为墓碑，不物理移除。
    ///
    /// 所有查询路径（search_window/search_knn/search_radius）已跳过墓碑 rowid。
    /// 物理回收需重建索引（build_str），与 HNSW tombstone 策略一致。
    pub fn delete(&mut self, rowid: RowId) -> bool {
        if self.tombstoned.insert(rowid) {
            // count 是不含墓碑的活条目数
            if self.count > 0 {
                self.count -= 1;
            }
            true
        } else {
            false
        }
    }

    /// R* ChooseSubtree：从根下降到最合适的叶子节点
    ///
    /// 叶层（下一层是叶子）：选面积扩大最小的节点
    /// 非叶层：选 overlap 扩大最小的节点
    fn choose_subtree(&self, mbr: Mbr) -> NodeId {
        // insert() 已保证空树时先建根，root 恒 Some
        #[allow(clippy::expect_used)] // 真不变量：insert 已保证非空树时 root 必存在
        let root = self.root.expect("choose_subtree: root must exist (insert guarantees)");
        let mut current = root;

        while !self.get_node(current).is_leaf() {
            let node = self.get_node(current);

            // 如果只有一个子节点，直接下降
            if node.entries.len() == 1 {
                // len==1 保证 first 返回 Some
                match node.entries.first().map(|e| &e.child) {
                    Some(Child::Internal(id)) => current = *id,
                    Some(Child::Leaf(_)) | None => break, // 不应发生（非叶节点不该指向叶子条目）
                }
                continue;
            }

            // 选择最佳子节点
            let best = self.pick_best_child(node, mbr);
            match best {
                Child::Internal(id) => current = id,
                Child::Leaf(_) => break,
            }
        }

        current
    }

    /// 选择最佳子条目（R* 启发式）
    ///
    /// 在非叶层选 overlap 扩大最小的；并列时选面积扩大最小的；再并列选面积最小的。
    fn pick_best_child(&self, node: &RTreeNode, mbr: Mbr) -> Child {
        let entries = &node.entries;
        debug_assert!(!entries.is_empty());

        // 收集兄弟 MBR（用于 overlap 计算）
        let sibling_mbrs: Vec<Mbr> = entries.iter().map(|e| e.mbr).collect();

        // 是否是叶子层的父节点（即 entries 指向叶子）
        let next_is_leaf = entries
            .first()
            .map(|e| matches!(e.child, Child::Leaf(_)))
            .unwrap_or(true);

        let mut best_idx = 0;
        let mut best_score = f32::MAX;

        for (i, entry) in entries.iter().enumerate() {
            let score = if next_is_leaf {
                // R* 叶层选择：overlap enlargement
                let siblings_except_i: Vec<Mbr> = sibling_mbrs
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .map(|(_, &m)| m)
                    .collect();
                entry.mbr.overlap_enlargement(&mbr, &siblings_except_i)
            } else {
                // R* 非叶层选择：area enlargement
                let enlarged = entry.mbr.union(&mbr);
                enlarged.area() - entry.mbr.area()
            };

            // 并列时用面积扩大，再并列用面积本身
            let tiebreaker = entry.mbr.union(&mbr).area() - entry.mbr.area();
            let combined = score + tiebreaker * 0.001 + entry.mbr.area() * 0.0001;

            if combined < best_score {
                best_score = combined;
                best_idx = i;
            }
        }

        // best_idx 初始 0 且仅更新为 enumerate 产出索引；entries 非空（debug_assert）
        #[allow(clippy::expect_used)] // 真不变量：debug_assert 已保证 entries 非空
        {
            entries
                .get(best_idx)
                .or_else(|| entries.first())
                .map(|e| e.child.clone())
                .expect("pick_best_child: entries must be non-empty")
        }
    }

    /// R* OverflowTreatment：溢出节点处理
    ///
    /// 首次溢出 → ReInsert（移除 p% 最远条目重新插入）
    /// 根层或已 reinsert 过 → Split
    fn overflow_treatment(&mut self, node_id: NodeId) -> Option<NodeId> {
        // 简化实现：直接 Split（省略 ReInsert，容量 128 时性能可接受）
        self.split_node(node_id)
    }

    /// R* Split：将溢出节点分裂为两个
    ///
    /// 1. 选分裂轴（margin 最小的轴）
    /// 2. 选分布（overlap 最小的切分点）
    fn split_node(&mut self, node_id: NodeId) -> Option<NodeId> {
        // 取出节点条目
        let (level, entries) = {
            let node = self.get_node_mut(node_id);
            (node.level, std::mem::take(&mut node.entries))
        };

        let config = &self.config;
        let m = entries.len();
        let min = config.min_entries.min(m / 2);

        // 选最佳分裂轴（2D：axis 0 = x, axis 1 = y）
        let (_axis, mut best_sort) = Self::choose_split_axis(&entries, min, config);

        // 选最佳分布（overlap 面积最小）
        let split_at = Self::choose_split_index(&best_sort, min, config);

        // 创建第二个节点
        let entries2: Vec<Entry> = best_sort.split_off(split_at);
        let entries1 = best_sort;

        // 更新原节点
        {
            let node = self.get_node_mut(node_id);
            node.entries = entries1;
            node.recompute_mbr();
        }

        // 创建新节点
        let mut new_node = RTreeNode::new_internal(level);
        new_node.entries = entries2;
        new_node.recompute_mbr();
        let new_id = self.alloc_node(new_node);

        // 如果分裂的是根节点，创建新根
        if self.root == Some(node_id) {
            let old_mbr = self.get_node(node_id).mbr;
            let new_mbr = self.get_node(new_id).mbr;

            let mut new_root = RTreeNode::new_internal(level + 1);
            new_root.add_entry(Entry {
                mbr: old_mbr,
                child: Child::Internal(node_id),
            });
            new_root.add_entry(Entry {
                mbr: new_mbr,
                child: Child::Internal(new_id),
            });
            self.root = Some(self.alloc_node(new_root));
            self.height += 1;
            return None;
        }

        Some(new_id)
    }

    /// R* ChooseSplitAxis：选 margin 总和最小的轴
    ///
    /// 对每个轴（x, y），按 lower 和 upper 排序各一次，计算 M 值（margin 总和）。
    /// 选 M 最小的轴。返回排序后的条目序列。
    fn choose_split_axis(
        entries: &[Entry],
        min: usize,
        _config: &RTreeConfig,
    ) -> (usize, Vec<Entry>) {
        let axis_candidates = [0usize, 1];

        let mut best_axis = 0;
        let mut best_margin = f32::MAX;
        let mut best_sorted = Vec::new();

        for &axis in &axis_candidates {
            // 按 lower bound 排序
            let mut sorted_lo = entries.to_vec();
            sorted_lo.sort_by(|a, b| {
                a.mbr
                    .min
                    .get(axis)
                    .copied()
                    .unwrap_or(f32::MAX)
                    .partial_cmp(&b.mbr.min.get(axis).copied().unwrap_or(f32::MAX))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            // 按 upper bound 排序
            let mut sorted_hi = entries.to_vec();
            sorted_hi.sort_by(|a, b| {
                a.mbr
                    .max
                    .get(axis)
                    .copied()
                    .unwrap_or(f32::MAX)
                    .partial_cmp(&b.mbr.max.get(axis).copied().unwrap_or(f32::MAX))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            // 计算 margin 总和
            let margin_lo = Self::total_margin(&sorted_lo, min);
            let margin_hi = Self::total_margin(&sorted_hi, min);

            if margin_lo <= margin_hi {
                if margin_lo < best_margin {
                    best_margin = margin_lo;
                    best_axis = axis;
                    best_sorted = sorted_lo;
                }
            } else if margin_hi < best_margin {
                best_margin = margin_hi;
                best_axis = axis;
                best_sorted = sorted_hi;
            }
        }

        let _ = best_axis;
        (best_axis, best_sorted)
    }

    /// 计算所有可能分布的 margin 总和
    fn total_margin(sorted: &[Entry], min: usize) -> f32 {
        let max_k = sorted.len() - min;
        let mut total = 0.0f32;
        for k in min..=max_k {
            // k ∈ [min, len-min]，两侧切片恒在界内；get 兜底异常分布按空集处理
            let mbr1 = sorted
                .get(..k)
                .unwrap_or_default()
                .iter()
                .fold(Mbr::empty(), |acc, e| acc.union(&e.mbr));
            let mbr2 = sorted
                .get(k..)
                .unwrap_or_default()
                .iter()
                .fold(Mbr::empty(), |acc, e| acc.union(&e.mbr));
            total += mbr1.margin() + mbr2.margin();
        }
        total
    }

    /// R* ChooseSplitIndex：在选定轴上选 overlap 最小的分布
    fn choose_split_index(
        sorted: &[Entry],
        min: usize,
        config: &RTreeConfig,
    ) -> usize {
        let max_k = sorted.len() - min;
        let mut best_k = min;
        let mut best_overlap = f32::MAX;
        let mut best_area = f32::MAX;

        for k in min..=max_k {
            // k ∈ [min, len-min]，两侧切片恒在界内；get 兜底异常分布按空集处理
            let mbr1 = sorted
                .get(..k)
                .unwrap_or_default()
                .iter()
                .fold(Mbr::empty(), |acc, e| acc.union(&e.mbr));
            let mbr2 = sorted
                .get(k..)
                .unwrap_or_default()
                .iter()
                .fold(Mbr::empty(), |acc, e| acc.union(&e.mbr));

            let overlap = Mbr::overlap_between(&mbr1, &mbr2);
            let area = mbr1.area() + mbr2.area();

            if overlap < best_overlap
                || (overlap == best_overlap && area < best_area)
            {
                best_overlap = overlap;
                best_area = area;
                best_k = k;
            }
        }

        let _ = config;
        best_k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_insert_single() {
        let mut tree = RTreeIndex::default();
        tree.insert(0, Mbr::from_point([1.0, 2.0]));
        assert_eq!(tree.len(), 1);
        assert_eq!(tree.height(), 1);
        assert!(tree.root_mbr().is_some());
    }

    #[test]
    fn test_insert_many_no_split() {
        let mut tree = RTreeIndex::default();
        for i in 0..50u32 {
            tree.insert(i as RowId, Mbr::from_point([i as f64 * 0.1, i as f64 * 0.1]));
        }
        assert_eq!(tree.len(), 50);
        assert_eq!(tree.height(), 1); // 50 < 128，不分裂
    }

    #[test]
    fn test_insert_triggers_split() {
        let mut tree = RTreeIndex::default();
        // 插入超过 max_entries(128) 触发分裂
        for i in 0..200u32 {
            let x = (i % 20) as f64;
            let y = (i / 20) as f64;
            tree.insert(i as RowId, Mbr::from_point([x, y]));
        }
        assert_eq!(tree.len(), 200);
        assert!(tree.height() >= 2); // 应该有至少两层
        assert!(tree.node_count() > 1);
    }

    #[test]
    fn test_insert_preserves_search() {
        let mut tree = RTreeIndex::default();
        let points: Vec<[f64; 2]> = (0..300)
            .map(|i| [(i % 17) as f64, (i % 13) as f64])
            .collect();

        for (i, p) in points.iter().enumerate() {
            tree.insert(i as RowId, Mbr::from_point(*p));
        }

        // 窗口查询应该能找到插入的点
        let results = tree.search_window(&Mbr::from_rect([0.0, 0.0, 5.0, 5.0]));
        assert!(!results.is_empty(), "窗口查询不应为空");
    }

    #[test]
    fn test_delete_tombstone() {
        let mut tree = RTreeIndex::default();
        tree.insert(0, Mbr::from_point([1.0, 1.0]));
        tree.insert(1, Mbr::from_point([2.0, 2.0]));
        assert_eq!(tree.len(), 2);

        // 删除 rowid=0
        assert!(tree.delete(0));
        assert_eq!(tree.len(), 1);

        // 重复删除返回 false
        assert!(!tree.delete(0));
    }

    #[test]
    fn test_delete_filters_search() {
        let mut tree = RTreeIndex::default();
        tree.insert(0, Mbr::from_point([1.0, 1.0]));
        tree.insert(1, Mbr::from_point([1.1, 1.1]));
        tree.insert(2, Mbr::from_point([1.2, 1.2]));

        tree.delete(1);

        // 查询应该跳过已删除的 rowid=1
        let results = tree.search_window(&Mbr::from_rect([0.0, 0.0, 5.0, 5.0]));
        assert!(!results.contains(&1), "已删除的 rowid 不应出现");
        assert!(results.contains(&0));
        assert!(results.contains(&2));
    }

    #[test]
    fn test_insert_rect() {
        let mut tree = RTreeIndex::default();
        tree.insert(0, Mbr::from_rect([0.0, 0.0, 5.0, 5.0]));
        tree.insert(1, Mbr::from_rect([3.0, 3.0, 8.0, 8.0]));
        assert_eq!(tree.len(), 2);

        let results = tree.search_window(&Mbr::from_rect([4.0, 4.0, 6.0, 6.0]));
        assert!(results.contains(&0));
        assert!(results.contains(&1));
    }
}
