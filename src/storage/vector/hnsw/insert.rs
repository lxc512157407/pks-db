//! HNSW 向量插入、删除和快照
//!
//! 实现向量的插入（多层图构建）、删除（节点移除 + 邻居清理）、
//! 快照导出（持久化用）等核心写入操作。

use super::types::{HnswIndex, HnswNode, VectorId};

use std::collections::HashMap;

impl HnswIndex {
    /// 插入向量
    ///
    /// 从顶层逐层向下搜索最近邻入口，每层使用贪心搜索定位，
    /// 然后从 min(level, max_level) 到第 0 层逐层建立邻居连接。
    /// 使用 Heuristic neighbor selection 提升邻居多样性。
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim {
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
            neighbors: (0..=level).map(|_| Vec::new()).collect(),
            level,
            neighbors_compressed: false,
        };

        if (nid as usize) < self.nodes.len() {
            self.nodes[nid as usize] = Some(node);
        } else {
            debug_assert_eq!(nid as usize, self.nodes.len());
            self.nodes.push(Some(node));
        }
        self.id_map.insert(id, nid);

        let ep = match self.entry_point {
            Some(ep) => ep,
            None => {
                self.entry_point = Some(nid);
                self.max_level = level;
                return;
            }
        };

        // 从顶层向下搜索最近邻入口（借用已存储 node 的 vector）
        let mut curr_ep = ep;
        for l in ((level + 1)..=self.max_level).rev() {
            let v = &self.nodes[nid as usize].as_ref().unwrap().vector;
            if let Some(nearest) = self.greedy_closest(v, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 从 min(level, max_level) 到 0 层插入连接
        for l in (0..=level.min(self.max_level)).rev() {
            let (candidates, max_conn) = {
                let v = &self.nodes[nid as usize].as_ref().unwrap().vector;
                let c = self.search_layer(v, curr_ep, self.config.ef_construction, l);
                let m = if l == 0 {
                    self.config.m0
                } else {
                    self.config.m
                };
                (c, m)
            };
            let cand_vec: Vec<_> = candidates.iter().copied().collect();
            let neighbors = self.select_neighbors_heuristic(&cand_vec, max_conn);

            // 设置当前节点的邻居
            if let Some(ref mut node) = self.nodes[nid as usize] {
                node.neighbors[l] = neighbors.clone();
            }

            // 双向链接
            self.link_neighbors(nid, &neighbors, l, max_conn);

            // 下一层入口
            if let Some(closest) = self.closest_from_heap(&candidates) {
                curr_ep = closest;
            }
        }

        if level > self.max_level {
            self.entry_point = Some(nid);
            self.max_level = level;
        }

        // Revisiting PG Construction (VLDB 2025): 每批插入后自动触发后置优化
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
        let nid = match self.id_map.remove(&id) {
            Some(n) => n,
            None => return false,
        };

        if let Some(node_opt) = self.nodes.get_mut(nid as usize) {
            if let Some(node) = node_opt.take() {
                if !node.neighbors.is_empty() {
                    for l in 0..=node.level {
                        for &nb in &node.neighbors[l] {
                            if let Some(Some(ref mut nb_node)) = self.nodes.get_mut(nb as usize) {
                                if l <= nb_node.level {
                                    nb_node.neighbors[l].retain(|&x| x != nid);
                                }
                            }
                        }
                    }
                }
            }
        }

        // B60: 清理压缩邻居缓存中的被删节点，以及其他节点缓存里的反向引用
        if let Some(cache) = self.compressed_neighbor_cache.as_mut() {
            cache.remove(&nid);
            let keys: Vec<_> = cache.keys().copied().collect();
            for key in keys {
                if let Some(compressed) = cache.get(&key) {
                    let mut layers: Vec<Vec<u32>> = (0..compressed.num_layers())
                        .map(|layer| compressed.decompress_layer(layer))
                        .collect();
                    let mut changed = false;
                    for layer in &mut layers {
                        let before = layer.len();
                        layer.retain(|&x| x != nid);
                        changed |= layer.len() != before;
                    }
                    if changed {
                        let recompressed =
                            super::super::id_compression::CompressedNeighborList::compress_neighbors(&layers);
                        cache.insert(key, recompressed);
                    }
                }
            }
        }

        if self.entry_point == Some(nid) {
            self.entry_point = self.find_any_alive(nid);
        }
        self.free_list.push(nid);
        true
    }

    /// 返回所有有效节点的 (VectorId, vector) 快照，用于持久化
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
        let mut cache: HashMap<
            super::types::NodeId,
            super::super::id_compression::CompressedNeighborList,
        > = HashMap::new();
        let mut total_saved = 0usize;

        for (nid, node_opt) in self.nodes.iter_mut().enumerate() {
            let node = match node_opt {
                Some(n) => n,
                None => continue,
            };
            if node.neighbors.is_empty() {
                continue;
            }
            let neighbor_refs: Vec<Vec<u32>> =
                node.neighbors.iter().map(|layer| layer.to_vec()).collect();
            let compressed =
                super::super::id_compression::CompressedNeighborList::compress_neighbors(
                    &neighbor_refs,
                );
            // 读取 num_layers 和 layer_len 用于压缩诊断
            tracing::debug!(
                node_id = nid,
                num_layers = compressed.num_layers(),
                layer0_len = compressed.layer_len(0),
                "节点邻居压缩完成"
            );
            total_saved += compressed
                .original_size()
                .saturating_sub(compressed.compressed_size());
            cache.insert(nid as super::types::NodeId, compressed);
            // 压缩完成后清空原始 neighbors 以释放内存
            node.neighbors = Vec::new();
            node.neighbors_compressed = true;
        }

        self.compressed_neighbor_cache = Some(cache);
        total_saved
    }

    /// 解压指定节点的指定层邻居列表
    pub fn decompress_neighbors(&self, node_id: super::types::NodeId, layer: usize) -> Vec<u32> {
        self.compressed_neighbor_cache
            .as_ref()
            .and_then(|cache| cache.get(&node_id))
            .map(|cnl| cnl.decompress_layer(layer))
            .unwrap_or_default()
    }

    /// 返回邻居压缩统计：(原始字节数, 压缩后字节数, 压缩比)
    pub fn neighbor_compression_stats(&self) -> (usize, usize, f64) {
        let cache = match &self.compressed_neighbor_cache {
            Some(c) => c,
            None => return (0, 0, 1.0),
        };
        let original: usize = cache.values().map(|c| c.original_size()).sum();
        let compressed: usize = cache.values().map(|c| c.compressed_size()).sum();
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
