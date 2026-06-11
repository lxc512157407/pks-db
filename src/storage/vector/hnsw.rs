/// HNSW (Hierarchical Navigable Small World) 向量索引核心
///
/// 用于 AI Agent 的语义搜索和相似度检索。纯 Rust 自研实现。
///
/// 核心算法（参考 Malkov & Yashunin, TPAMI 2018）：
/// - 多层图结构，上层稀疏下层密集
/// - 插入时从顶层逐层向下找最近邻，每层贪心搜索
/// - 查询时同理，从入口点逐层下降，底层做 beam search
/// - Heuristic neighbor selection（Algorithm 4）提升多样性
use std::collections::HashMap;

use super::distance::DistanceMetric;

/// 外部向量 ID
pub type VectorId = u64;
/// 内部节点 ID
pub(crate) type NodeId = u32;

/// HNSW 图中的一个节点
#[derive(Debug, Clone)]
pub(crate) struct HnswNode {
    pub(crate) id: VectorId,
    pub(crate) vector: Vec<f32>,
    /// 每层邻居: neighbors[layer] = Vec<NodeId>
    pub(crate) neighbors: Vec<Vec<NodeId>>,
    pub(crate) level: usize,
}

/// HNSW 配置
#[derive(Debug, Clone)]
pub struct HnswConfig {
    pub m: usize,
    pub m0: usize,
    pub ef_construction: usize,
    pub ef_search: usize,
    pub level_mult: f64,
    pub metric: DistanceMetric,
    pub dim: usize,
}

impl Default for HnswConfig {
    fn default() -> Self {
        Self {
            m: 16, m0: 32,
            ef_construction: 200, ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),
            metric: DistanceMetric::Cosine,
            dim: 128,
        }
    }
}

/// HNSW 向量索引
pub struct HnswIndex {
    pub(crate) nodes: Vec<Option<HnswNode>>,
    pub(crate) id_map: HashMap<VectorId, NodeId>,
    pub(crate) entry_point: Option<NodeId>,
    pub(crate) max_level: usize,
    pub(crate) config: HnswConfig,
    pub(crate) free_list: Vec<NodeId>,
}

impl HnswIndex {
    pub fn new(config: HnswConfig) -> Self {
        Self {
            nodes: Vec::new(),
            id_map: HashMap::new(),
            entry_point: None,
            max_level: 0,
            config,
            free_list: Vec::new(),
        }
    }

    /// 插入向量
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim { return; }

        let level = self.random_level();
        let nid = self.alloc_node_id();
        let node = HnswNode {
            id,
            vector: vector.clone(),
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

    /// 查询 top-K
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        let candidates = self.search_layer(query, curr_ep, self.config.ef_search.max(k), 0);
        let mut result: Vec<(VectorId, f32)> = candidates.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }

    /// 删除向量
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

    pub fn len(&self) -> usize { self.id_map.len() }
    pub fn is_empty(&self) -> bool { self.id_map.is_empty() }

    /// 返回所有有效节点的 (VectorId, vector) 快照，用于持久化
    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.nodes.iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| (n.id, n.vector.clone()))
            .collect()
    }

    /// 返回当前索引的配置副本
    pub fn config(&self) -> &HnswConfig {
        &self.config
    }
}
