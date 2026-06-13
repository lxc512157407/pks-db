//! HNSW 向量插入、删除和快照
//!
//! 实现向量的插入（多层图构建）、删除（节点移除 + 邻居清理）、
//! 快照导出（持久化用）等核心写入操作。

use super::types::{HnswConfig, HnswIndex, HnswNode, NodeId, VectorId};

impl HnswIndex {
    /// 插入向量
    ///
    /// 从顶层逐层向下搜索最近邻入口，每层使用贪心搜索定位，
    /// 然后从 min(level, max_level) 到第 0 层逐层建立邻居连接。
    /// 使用 Heuristic neighbor selection 提升邻居多样性。
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim { return; }

        let level = self.random_level();
        let nid = self.alloc_node_id();
        let pq_code = self.encode_pq(&vector);
        let node = HnswNode {
            id,
            vector: vector.clone(),
            pq_code,
            neighbors: (0..=level).map(|_| Vec::new()).collect(),
            level,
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

        // 从顶层向下搜索最近邻入口
        let mut curr_ep = ep;
        for l in ((level + 1)..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(&vector, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 从 min(level, max_level) 到 0 层插入连接
        for l in (0..=level.min(self.max_level)).rev() {
            let candidates = self.search_layer(&vector, curr_ep, self.config.ef_construction, l);
            let max_conn = if l == 0 { self.config.m0 } else { self.config.m };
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

        if self.entry_point == Some(nid) {
            self.entry_point = self.find_any_alive(nid);
        }
        self.free_list.push(nid);
        true
    }

    /// 返回所有有效节点的 (VectorId, vector) 快照，用于持久化
    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.nodes.iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| (n.id, n.vector.clone()))
            .collect()
    }
}
