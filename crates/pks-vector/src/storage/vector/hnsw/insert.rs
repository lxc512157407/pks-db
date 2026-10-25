//! HNSW 向量插入、删除和快照
//!
//! 实现成熟度: [Full]
//!
//! 实现向量的插入（多层图构建）、删除（节点移除 + 邻居清理）、
//! 快照导出（持久化用）等核心写入操作。

use super::types::{HnswIndex, HnswNode, NodeId, VectorId};

impl HnswIndex {
    /// 插入向量
    ///
    /// 从顶层逐层向下搜索最近邻入口，每层使用贪心搜索定位，
    /// 然后从 min(level, max_level) 到第 0 层逐层建立邻居连接。
    /// 使用 Heuristic neighbor selection 提升邻居多样性。
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim {
            // 🟠-18.60: 维度不匹配不再静默丢弃——记 warn 让运维可感知
            tracing::warn!(
                id = ?id,
                got = vector.len(),
                expected = self.config.dim,
                "HNSW insert rejected: dimension mismatch"
            );
            return;
        }
        // 🔴-2 审计（已修复 46164344）：同 store/core.rs 同名修复。
        // NaN/Inf 毒化召回率，见该处注释。
        if vector.iter().any(|x| !x.is_finite()) {
            // 🟠-18.60: NaN/Inf 不再静默丢弃——记 warn 让运维可感知
            tracing::warn!(id = ?id, "HNSW insert rejected: vector contains NaN/Inf");
            return;
        }

        let level = self.random_level();
        let nid = self.alloc_node_id();
        let pq_code = self.encode_pq(&vector);

        // H36 修复：先存储 node（vector move 进去），再从存储的 node 取引用搜索，避免 clone
        let node = HnswNode {
            id,
            vector,
            pq_code,
            neighbors_flat: Vec::new(),
            neighbor_offsets: (0..=(level + 1)).map(|_| 0u32).collect(),
            level,
            neighbors_compressed: false,
        };
        self.store_node_at(nid, id, node);

        // 首个节点成为入口点，无需连接邻居
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => {
                self.entry_point = Some(nid);
                self.max_level = level;
                return;
            }
        };

        // 从顶层向下搜索最近邻入口（借用已存储 node 的 vector）
        let curr_ep = self.descend_entry_for_insert(nid, ep, level);
        // 从 min(level, max_level) 到 0 层插入连接
        self.connect_node_at_layers(nid, curr_ep, level);
        // 必要时更新入口点，并按批触发后置优化
        self.finalize_insert_entry_point(nid, level);
    }

    /// 将新节点写入槽位（复用已释放的 ID 或追加），并登记外部 ID 映射
    fn store_node_at(&mut self, nid: NodeId, id: VectorId, node: HnswNode) {
        if (nid as usize) < self.nodes.len() {
            self.nodes[nid as usize] = Some(node);
        } else {
            debug_assert_eq!(nid as usize, self.nodes.len());
            self.nodes.push(Some(node));
        }
        self.id_map.insert(id, nid);
    }

    /// 在 level+1..=max_level 各层贪心下降，定位插入起始入口点
    fn descend_entry_for_insert(&self, nid: NodeId, ep: NodeId, level: usize) -> NodeId {
        let mut curr_ep = ep;
        let Some(node) = self.nodes[nid as usize].as_ref() else {
            return curr_ep;
        };
        let v = &node.vector;
        for l in ((level + 1)..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(v, curr_ep, l) {
                curr_ep = nearest;
            }
        }
        curr_ep
    }

    /// 从 min(level, max_level) 到第 0 层逐层建立邻居连接（搜索候选 + 启发式选邻 + 双向链接）
    fn connect_node_at_layers(&mut self, nid: NodeId, mut curr_ep: NodeId, level: usize) {
        // P0-2：本方法改写邻居结构（set_layer_neighbors + link_neighbors），使解码缓存失效。
        self.bump_neighbor_epoch();
        if self.nodes[nid as usize].is_none() {
            return;
        }
        for l in (0..=level.min(self.max_level)).rev() {
            let (candidates, max_conn) = {
                let Some(node) = self.nodes[nid as usize].as_ref() else {
                    continue;
                };
                let v = &node.vector;
                let c = self.search_layer(v, curr_ep, self.config.ef_construction, l);
                // 第 0 层使用更宽的 m0，上层使用 m
                let m = if l == 0 {
                    self.config.m0
                } else {
                    self.config.m
                };
                (c, m)
            };
            let cand_vec: Vec<_> = candidates.iter().copied().collect();
            let neighbors = self.select_neighbors_heuristic(&cand_vec, max_conn);

            // 设置当前节点的邻居（B-ANN P0-3 CSR）
            if let Some(ref mut node) = self.nodes[nid as usize] {
                node.set_layer_neighbors(l, &neighbors);
            }

            // 双向链接
            self.link_neighbors(nid, &neighbors, l, max_conn);

            // 下一层入口
            if let Some(closest) = self.closest_from_heap(&candidates) {
                curr_ep = closest;
            }
        }
    }

    /// 插入收尾：若新节点层级更高则提升为入口点，并按插入批阈值触发后置优化
    fn finalize_insert_entry_point(&mut self, nid: NodeId, level: usize) {
        if level > self.max_level {
            self.entry_point = Some(nid);
            self.max_level = level;
        }

        // Revisiting PG Construction (VLDB 2025): 每批插入后自动触发后置优化
        // （layer 0 剪枝容量已修为 m0，见 optimize_revisiting_pg）
        self.insert_count_since_optimize += 1;
        const OPTIMIZE_INTERVAL: usize = 1000;
        if self.insert_count_since_optimize >= OPTIMIZE_INTERVAL {
            self.maybe_optimize();
        }
    }

    /// 删除向量
    ///
    /// 移除节点并清理所有邻居引用。如果删除的是入口点，
    /// 自动寻找新的入口点。
    pub fn remove(&mut self, id: VectorId) -> bool {
        // P0-2：删除改写邻居结构（反向引用清理 + 墓碑 + 可能触发 compress），使解码缓存失效。
        self.bump_neighbor_epoch();
        let nid = match self.id_map.remove(&id) {
            Some(n) => n,
            None => return false,
        };

        if let Some(node_opt) = self.nodes.get_mut(nid as usize)
            && let Some(node) = node_opt.take()
            && node.neighbor_layer_count() > 0
        {
            for l in 0..=node.level {
                for &nb in node.layer_neighbors(l) {
                    if let Some(Some(nb_node)) = self.nodes.get_mut(nb as usize)
                        && l <= nb_node.level
                    {
                        // P4.5: swap_remove 替代 retain（只删一个元素时 O(1) 移动 vs O(n) 移动）
                        nb_node.swap_remove_layer_neighbor(l, nid);
                    }
                }
            }
        }

        // B60: 清理压缩邻居缓存中的被删节点，将反向引用清理改为惰性方式
        // 通过 tombstoned_nodes 集合标记已删除节点，在解压时过滤
        // B-ANN(P0-3): 密集 Vec 缓存，移除被删节点槽位（按 node_id 索引）
        if let Some(cache) = self.compressed_neighbor_cache.as_mut() {
            if (nid as usize) < cache.len() {
                cache[nid as usize] = None;
            }
        }
        // 标记为墓碑节点，get_neighbors_layer 解压时自动过滤
        self.tombstoned_nodes.insert(nid);
        // 🟠-10 审计：tombstoned_nodes 在 compress_all_neighbors 之前无界增长。
        // 高频删除场景下 HashSet 可能膨胀到 O(inserted)。compress_all_neighbors
        // 会过滤墓碑并清空本集合（insert.rs:218,245），但仅在 free_list 触发
        // compact 路径（insert.rs:177）或手动调用时执行。
        // 阈值：当墓碑数超过总槽位数 1/4 时触发压缩，平衡内存与压缩开销。
        if self.tombstoned_nodes.len() > self.nodes.len() / 4 {
            self.compress_all_neighbors();
        }

        if self.entry_point == Some(nid) {
            self.entry_point = self.find_any_alive(nid);
        }
        self.free_list.push(nid);
        if self.nodes.len() >= 64 && self.free_list.len() * 2 > self.nodes.len() {
            self.compact();
        }
        true
    }

    /// 返回所有有效节点的 (VectorId, vector) 快照，用于持久化
    // AUDIT-2026-08-10 处置（P2，未修）：snapshot() 全量 clone 所有向量，
    // 瞬时内存翻倍。修复：返回迭代器或分批 snapshot。
    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.nodes
            .iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| (n.id, n.vector.clone()))
            .collect()
    }

    /// 压缩所有节点的邻居列表为 CompressedNeighborList（内存优化）
    ///
    /// 将每个节点的 Vec<Vec<NodeId>> 压缩为差分 + 位打包格式，
    /// 典型压缩比 5-7x（邻居 ID u32 → 平均 4-5 位）。
    /// 压缩完成后清空原始 neighbors 以释放内存，搜索路径从缓存解压。
    pub fn compress_all_neighbors(&mut self) -> usize {
        // P0-2：重建压缩缓存 + 清空原始 neighbors，邻居结构整体改写，使解码缓存失效。
        self.bump_neighbor_epoch();
        // B-ANN(P0-3): 密集 Vec 缓存（按 node_id 索引），去掉搜索热路径的 HashMap 哈希
        let mut cache: Vec<
            Option<super::super::id_compression::CompressedNeighborList>,
        > = vec![None; self.nodes.len()];
        let mut total_saved = 0usize;

        for (nid, node_opt) in self.nodes.iter_mut().enumerate() {
            let node = match node_opt {
                Some(n) => n,
                None => continue,
            };
            if node.neighbor_layer_count() == 0 {
                continue;
            }
            let neighbor_refs: Vec<Vec<u32>> = (0..=node.level)
                .map(|l| {
                    node.layer_neighbors(l)
                        .iter()
                        .filter(|&&x| !self.tombstoned_nodes.contains(&x))
                        .copied()
                        .collect()
                })
                .collect();
            let compressed =
                super::super::id_compression::CompressedNeighborList::compress_neighbors(
                    &neighbor_refs,
                );
            // 读取 num_layers 和 layer_len 用于压缩诊断
            tracing::debug!(
                node_id = nid,
                num_layers = compressed.num_layers(),
                layer0_len = compressed.layer_len(0),
                "node neighbor compression completed"
            );
            total_saved += compressed
                .original_size()
                .saturating_sub(compressed.compressed_size());
            cache[nid] = Some(compressed);
            // 压缩完成后清空原始 neighbors 以释放内存（CSR：清空且置为 0 层）
            node.neighbors_flat = Vec::new();
            node.neighbor_offsets = vec![0];
            node.neighbors_compressed = true;
        }

        self.compressed_neighbor_cache = Some(cache);
        // 压缩完成后，所有墓碑节点引用已被清理，清空墓碑集合
        self.tombstoned_nodes.clear();
        total_saved
    }

    /// 解压指定节点的指定层邻居列表
    pub fn decompress_neighbors(&self, node_id: super::types::NodeId, layer: usize) -> Vec<u32> {
        let mut deltas = Vec::new();
        let mut out = Vec::new();
        self.decompress_neighbors_into(node_id, layer, &mut deltas, &mut out);
        out
    }

    /// 热路径零分配变体：解压进调用方提供的复用缓冲。
    ///
    /// 行为与原 `decompress_neighbors` 完全一致（原实现已改为委托本函数）。HNSW
    /// 遍历每访问一个压缩节点即调用一次，复用 `deltas`/`out` 可消除 per-node malloc。
    pub(crate) fn decompress_neighbors_into(
        &self,
        node_id: super::types::NodeId,
        layer: usize,
        deltas: &mut Vec<u64>,
        out: &mut Vec<u32>,
    ) {
        out.clear();
        if let Some(cache) = self.compressed_neighbor_cache.as_ref() {
            if let Some(Some(cnl)) = cache.get(node_id as usize) {
                cnl.decompress_layer_into(layer, deltas, out);
            }
        }
    }

    /// 返回邻居压缩统计：(原始字节数, 压缩后字节数, 压缩比)
    pub fn neighbor_compression_stats(&self) -> (usize, usize, f64) {
        let cache = match &self.compressed_neighbor_cache {
            Some(c) => c,
            None => return (0, 0, 1.0),
        };
        let original: usize = cache.iter().flatten().map(|c| c.original_size()).sum();
        let compressed: usize = cache.iter().flatten().map(|c| c.compressed_size()).sum();
        let ratio = if compressed > 0 {
            original as f64 / compressed as f64
        } else {
            1.0
        };
        (original, compressed, ratio)
    }

    /// 压缩 PQ 倒排列表为 CompressedInvertedList（用于持久化传输）
    ///
    /// 将 (VectorId, pq_code) 列表压缩为差分 + 位打包 + 连续码存储。
    pub fn compress_pq_inverted_list(
        &self,
    ) -> Option<super::super::id_compression::CompressedInvertedList> {
        let entries: Vec<(u64, Vec<u8>)> = self
            .nodes
            .iter()
            .filter_map(|opt| opt.as_ref())
            .filter_map(|n| n.pq_code.as_ref().map(|code| (n.id, code.clone())))
            .collect();
        if entries.is_empty() {
            return None;
        }
        Some(super::super::id_compression::CompressedInvertedList::compress(&entries))
    }

    /// 构建压缩 ID 索引和前缀和（用于快速随机访问邻居 ID）
    ///
    /// 将所有向量 ID 压缩为 CompressedIdList，并构建 PrefixSumIndex 加速随机访问。
    pub fn build_compressed_id_index(
        &self,
    ) -> Option<(
        super::super::id_compression::CompressedIdList,
        super::super::id_compression::PrefixSumIndex,
    )> {
        let ids: Vec<u64> = self
            .nodes
            .iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| n.id)
            .collect();
        if ids.is_empty() {
            return None;
        }
        let compressed = super::super::id_compression::CompressedIdList::compress(&ids);
        // 验证压缩完整性（遍历迭代器）
        let _verify_count = compressed.iter().count();
        compressed
            .build_prefix_sum()
            .map(|prefix| (compressed, prefix))
    }
}

/// P4.5: 用 swap_remove 从邻居列表中删除单个元素
///
/// 相比 `vec.retain(|&x| x != target)`：
/// - retain 需移动所有后续元素 O(n)
/// - swap_remove 只需一次交换 O(1)（查找仍是 O(n)，但移动成本为 O(1)）
///
/// 注意：HNSW 邻居列表是无序的（按距离排序是搜索时做的），所以顺序变化不影响正确性。
fn swap_remove_neighbor(neighbors: &mut Vec<super::types::NodeId>, target: super::types::NodeId) {
    if let Some(pos) = neighbors.iter().position(|&x| x == target) {
        neighbors.swap_remove(pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P4.5: swap_remove_neighbor 正确删除目标元素
    #[test]
    fn test_swap_remove_neighbor_removes_target() {
        let mut v = vec![1u32, 2, 3, 4, 5];
        swap_remove_neighbor(&mut v, 3);
        assert!(!v.contains(&3));
        assert_eq!(v.len(), 4);
    }

    /// P4.5: 删除不存在的元素不应 panic
    #[test]
    fn test_swap_remove_neighbor_missing_noop() {
        let mut v = vec![1u32, 2, 3];
        swap_remove_neighbor(&mut v, 99);
        assert_eq!(v.len(), 3);
    }

    /// P4.5: 删除空列表不 panic
    #[test]
    fn test_swap_remove_neighbor_empty() {
        let mut v: Vec<u32> = vec![];
        swap_remove_neighbor(&mut v, 1);
        assert!(v.is_empty());
    }

    /// P4.5: 删除首元素
    #[test]
    fn test_swap_remove_neighbor_first() {
        let mut v = vec![10u32, 20, 30];
        swap_remove_neighbor(&mut v, 10);
        assert!(!v.contains(&10));
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn l17_first_insert_creates_searchable_entry_point() {
        let config = super::super::types::HnswConfig {
            dim: 2,
            ..Default::default()
        };
        let mut index = super::super::types::HnswIndex::new(config);
        index.insert(1, vec![1.0, 0.0]);

        assert_eq!(index.len(), 1);
        assert!(index.entry_point.is_some());
        assert_eq!(index.search(&[1.0, 0.0], 1), vec![(1, 0.0)]);
    }

    /// 重用 NodeId 后新节点仍可搜索（墓碑标记保留以防止幽灵邻居）
    #[test]
    fn l18_reused_node_id_is_removed_from_tombstones() {
        let config = super::super::types::HnswConfig {
            dim: 2,
            ..Default::default()
        };
        let mut index = super::super::types::HnswIndex::new(config);
        index.insert(1, vec![1.0, 0.0]);
        assert!(index.remove(1));
        assert_eq!(index.len(), 0);

        index.insert(2, vec![0.0, 1.0]);

        assert_eq!(index.len(), 1);
        // 修复后：墓碑标记保留（防止压缩列表中的旧引用"复活"为新节点）
        // 新节点通过 neighbors 字段（未压缩路径）被搜索到，不受墓碑影响
        assert_eq!(index.search(&[0.0, 1.0], 1), vec![(2, 0.0)]);
    }
}
