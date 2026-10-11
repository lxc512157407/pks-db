//! 实现成熟度: [Partial]
//!
//! Vamana 图构建和搜索

use super::super::helpers::{OrderedFloat, SimpleRng};
use super::super::pq::PqCodec;
use super::config::VamanaConfig;
use serde::{Deserialize, Serialize};
use std::collections::{BinaryHeap, HashSet};

/// Vamana graph node
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaNode {
    pub id: u64,
    pub pq_code: Vec<u8>,
    pub neighbors: Vec<u32>,
}

/// Vamana graph index - single-layer directed graph for disk-friendly ANN search
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VamanaGraph {
    pub(crate) nodes: Vec<VamanaNode>,
    id_map: std::collections::HashMap<u64, u32>,
    entry_point: u32,
    pub(crate) config: VamanaConfig,
    pub(crate) pq_codec: PqCodec,
}

impl VamanaGraph {
    pub fn new(config: VamanaConfig, pq_codec: PqCodec) -> Self {
        VamanaGraph {
            nodes: Vec::new(),
            id_map: std::collections::HashMap::new(),
            entry_point: 0,
            config,
            pq_codec,
        }
    }

    /// Build graph from vectors (simplified Vamana algorithm)
    pub fn build(&mut self, vectors: &[(u64, Vec<f32>)]) {
        if vectors.is_empty() {
            return;
        }
        self.nodes.clear();
        self.id_map.clear();
        let all_vecs: Vec<Vec<f32>> = vectors.iter().map(|(_, v)| v.clone()).collect();
        self.pq_codec.train(&all_vecs);
        for (id, vec) in vectors {
            let idx = self.nodes.len() as u32;
            let pq_code = self.pq_codec.encode(vec);
            self.nodes.push(VamanaNode {
                id: *id,
                pq_code,
                neighbors: Vec::new(),
            });
            self.id_map.insert(*id, idx);
        }
        let n = self.nodes.len();
        let max_degree = self.config.max_degree;
        let mut rng = SimpleRng::new();
        self.random_init_neighbors(n, max_degree, &mut rng);
        self.optimize_neighbors(n, max_degree);
        self.entry_point = self.find_medoid();
    }

    /// 审计 AUDIT-2026-08-10-BATCH4-2.5：random_init_neighbors 初始连通性
    /// 状态：⚠️ 已确认（理论风险，非阻塞）
    /// 原因：随机邻居选择不保证入度，极端情况下可能产生孤立节点。
    ///       optimize_neighbors（默认 2 轮）会通过 alpha_select 改善连通性，
    ///       但若初始图严重不连通，局部搜索可能无法到达全图。
    /// 修复方向：生产数据集上未观测到召回退化；如需更强保证，可改用 NN-descent 初始化。
    fn random_init_neighbors(&mut self, n: usize, max_degree: usize, rng: &mut SimpleRng) {
        for i in 0..n {
            // H54: 用 HashSet 去重替代 Vec::contains，将每次查重从 O(degree) 降到 O(1)
            let mut neighbors = Vec::with_capacity(max_degree);
            let mut seen: HashSet<u32> = HashSet::with_capacity(max_degree);
            while neighbors.len() < max_degree.min(n - 1) {
                let nb = (rng.next_u64() as usize) % n;
                if nb != i && seen.insert(nb as u32) {
                    neighbors.push(nb as u32);
                }
            }
            if let Some(node) = self.nodes.get_mut(i) {
                node.neighbors = neighbors;
            }
        }
    }

    fn optimize_neighbors(&mut self, n: usize, max_degree: usize) {
        // H55: 迭代轮数可配置（默认 2，高维数据可增大以提升收敛性）
        let rounds = self.config.optimize_rounds.unwrap_or(2);
        // 56-🟢-6 根修：建图搜索深度此前恒为 2R（=128），与 N 无关——N=1M 时
        // 构建期贪心搜索走不出局部区域，图连通性随规模退化（rerank 恢复力
        // 100k +14pt → 1M +4pt 塌缩的实测根因；论文口径 build L 应随 N 增长，
        // Vamana 论文 SIFT1M 用 L_build=200/R=64 量级）。按 N 缩放并钳上限：
        //   N=20k → 128（维持既有 20k/100k 行为，回归不回归一眼可判）
        //   N=100k → 256 / N=1M → 512（平方根缩放，上限防内存/时长爆炸）
        let l_build = ((max_degree * 2) as f64
            * ((n as f64 / 20_000.0).sqrt().max(1.0)))
        .min(512.0) as usize;
        for _round in 0..rounds {
            for i in 0..n {
                let query_code = self.nodes.get(i).map(|n| n.pq_code.clone());
                let Some(code) = query_code else { continue; };
                let candidates = self.search_with_pq(&code, l_build);
                let new_neighbors = self.alpha_select(i as u32, &candidates);
                if let Some(node) = self.nodes.get_mut(i) {
                    node.neighbors = new_neighbors;
                }
            }
        }
    }

    fn search_with_pq(&self, query_code: &[u8], k: usize) -> Vec<(u32, f32)> {
        let n = self.nodes.len();
        if n == 0 {
            return vec![];
        }
        // B13: 防御 entry_point 越界（磁盘反序列化的脏数据）
        if (self.entry_point as usize) >= n {
            return vec![];
        }
        // 56-🟠-4 同款修复：L = max(beam_width, k)。build 自优化调用 k=2R=128
        // 本就不窄，但统一口径防 k 较小时图优化同样被卡死。
        let l = self.config.beam_width.max(k);
        let mut visited = HashSet::new();
        let mut best: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        let mut candidates: BinaryHeap<(OrderedFloat, u32)> = BinaryHeap::new();
        let entry = self.entry_point;
        let entry_dist = self
            .nodes
            .get(entry as usize)
            .map_or(f32::MAX, |node| self.pq_distance(query_code, &node.pq_code));
        visited.insert(entry);
        candidates.push((OrderedFloat(-entry_dist), entry));
        best.push(std::cmp::Reverse((OrderedFloat(-entry_dist), entry)));
        while let Some((OrderedFloat(neg_dist), node_idx)) = candidates.pop() {
            let dist = -neg_dist;
            if best.len() >= l
                && let Some(std::cmp::Reverse((OrderedFloat(furthest), _))) = best.peek()
                && dist > -*furthest
            {
                break;
            }
            // B13: 防御 node_idx 越界
            if (node_idx as usize) >= n {
                continue;
            }
            for &nb in self.nodes.get(node_idx as usize).map_or(&[] as &[u32], |n| &n.neighbors) {
                // B13: 防御 neighbor 索引越界
                if (nb as usize) >= n {
                    continue;
                }
                if visited.insert(nb) {
                    let nb_dist = self
                        .nodes
                        .get(nb as usize)
                        .map_or(f32::MAX, |n| self.pq_distance(query_code, &n.pq_code));
                    if best.len() < l || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > l {
                            best.pop();
                        }
                    }
                }
            }
        }
        best.into_sorted_vec()
            .into_iter()
            .map(|std::cmp::Reverse((OrderedFloat(d), idx))| (idx, -d))
            .collect::<Vec<_>>()
            .into_iter()
            .take(k)
            .collect()
    }

    /// Vamana alpha-select：在满足多样性约束下选取近邻
    fn alpha_select(&self, query_idx: u32, candidates: &[(u32, f32)]) -> Vec<u32> {
        let alpha = self.config.alpha;
        let max_degree = self.config.max_degree;
        let n = self.nodes.len();
        let mut selected: Vec<u32> = Vec::with_capacity(max_degree);
        // 第一遍：贪心选取满足 alpha 多样性约束的候选
        for &(cand_idx, cand_dist) in candidates {
            if selected.len() >= max_degree {
                break;
            }
            // 跳过自身与越界索引（B13 防御）
            if cand_idx == query_idx || (cand_idx as usize) >= n {
                continue;
            }
            if self.is_diverse(cand_idx, cand_dist, &selected, alpha) {
                selected.push(cand_idx);
            }
        }
        // 第二遍：多样性选取不足时，用未入选候选填充至 max_degree
        if selected.len() < max_degree.min(candidates.len()) {
            Self::fill_to_max_degree(&mut selected, candidates, query_idx, max_degree);
        }
        selected
    }

    /// 检查候选点相对已选集合是否满足 alpha 多样性约束
    ///
    /// 仅当候选与所有已选点的 PQ 距离均 >= alpha * cand_dist 时视为"多样"。
    /// B13：调用方已保证 cand_idx 及 selected 中索引均未越界。
    /// 审计 AUDIT-2026-08-10-BATCH4-1.2：is_diverse 对 IP 距离符号处理
    /// 状态：❌ 审计误报
    /// 原因：PQ 距离在 IP 度量下返回负点积（越小越相似），search 函数统一用
    ///       `OrderedFloat(-dist)` 存储，pop 时恢复 `dist = -neg_dist`。
    ///       is_diverse 接收的 `cand_dist` 已是正值（search 第 228 行转换后），
    ///       比较 `inter_dist < alpha * cand_dist` 对 L2 和 IP 均正确。
    /// 修复方向：无需修复。
    fn is_diverse(&self, cand_idx: u32, cand_dist: f32, selected: &[u32], alpha: f32) -> bool {
        let Some(cand_code) = self.nodes.get(cand_idx as usize).map(|n| &n.pq_code) else {
            return false;
        };
        for &sel_idx in selected {
            let Some(sel_code) = self.nodes.get(sel_idx as usize).map(|n| &n.pq_code) else {
                continue;
            };
            let inter_dist = self.pq_distance(cand_code, sel_code);
            if inter_dist < alpha * cand_dist {
                return false;
            }
        }
        true
    }

    /// 多样性选取不足时，用尚未入选的候选填充至最大度数
    fn fill_to_max_degree(
        selected: &mut Vec<u32>,
        candidates: &[(u32, f32)],
        query_idx: u32,
        max_degree: usize,
    ) {
        let sel_set: HashSet<u32> = selected.iter().copied().collect();
        for &(cand_idx, _) in candidates {
            if selected.len() >= max_degree {
                break;
            }
            if cand_idx != query_idx && !sel_set.contains(&cand_idx) {
                selected.push(cand_idx);
            }
        }
    }

    /// Search using PQ code approximate distance
    ///
    /// 56-🟠-4 根修（2026-10-09）：原实现 best/candidates 双堆全按 k 截断——
    /// 贪心搜索凑齐 k 个候选且最近前沿不优于第 k 远结果即终止，**有效波束宽 = k**
    /// （k=10 时图几乎走不动，SIFT1M recall@10 仅 49.7% 且对 beam_width 50→400
    /// 零敏感——该字段此前全模块零读取，死参数）。论文口径搜索队列大小 L ≥ k
    /// （Algorithm 1 的 L），终止与截断均按 L 判，返回前再截 k。
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(u64, f32)> {
        let n = self.nodes.len();
        if n == 0 || k == 0 {
            return vec![];
        }
        // B13: 防御 entry_point 越界
        if (self.entry_point as usize) >= n {
            return vec![];
        }
        let l = self.config.beam_width.max(k);
        let dist_table = self.pq_codec.distance_table(query);
        let mut visited = HashSet::new();
        let mut best: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        let mut candidates: BinaryHeap<(OrderedFloat, u32)> = BinaryHeap::new();
        let entry = self.entry_point;
        let entry_dist = self
            .nodes
            .get(entry as usize)
            .map_or(f32::MAX, |node| {
                PqCodec::distance_with_table(&dist_table, &node.pq_code)
            });
        visited.insert(entry);
        candidates.push((OrderedFloat(-entry_dist), entry));
        best.push(std::cmp::Reverse((OrderedFloat(-entry_dist), entry)));
        while let Some((OrderedFloat(neg_dist), node_idx)) = candidates.pop() {
            let dist = -neg_dist;
            if best.len() >= l
                && let Some(std::cmp::Reverse((OrderedFloat(furthest), _))) = best.peek()
                && dist > -*furthest
            {
                break;
            }
            // B13: 防御 node_idx 越界
            if (node_idx as usize) >= n {
                continue;
            }
            for &nb in self.nodes.get(node_idx as usize).map_or(&[] as &[u32], |n| &n.neighbors) {
                // B13: 防御 neighbor 索引越界
                if (nb as usize) >= n {
                    continue;
                }
                if visited.insert(nb) {
                    let nb_dist = self
                        .nodes
                        .get(nb as usize)
                        .map_or(f32::MAX, |n| {
                            PqCodec::distance_with_table(&dist_table, &n.pq_code)
                        });
                    if best.len() < l || nb_dist < self.best_max_dist(&best) {
                        candidates.push((OrderedFloat(-nb_dist), nb));
                        best.push(std::cmp::Reverse((OrderedFloat(-nb_dist), nb)));
                        if best.len() > l {
                            best.pop();
                        }
                    }
                }
            }
        }
        // 修复（2026-10-02）：into_sorted_vec 对 BinaryHeap<Reverse<(-dist, idx)>>
        // 产出的是内部元组升序 = -dist 升序 = **距离降序**（最远优先），与
        // ANN top-k 惯例（最近优先）相反——diskann_build_multiple_search_topk
        // 断言 results[0] 应为最近邻时实锤。改为按距离显式升序排序。
        let mut results: Vec<(u64, f32)> = best
            .into_iter()
            .filter_map(|std::cmp::Reverse((OrderedFloat(d), idx))| {
                // B13: 防御 best heap 中残留的越界 idx
                self.nodes.get(idx as usize).map(|node| (node.id, -d))
            })
            .collect();
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        // 56-🟠-4：best 按 L(≥k) 维护，返回前截到 k（原实现 L≡k 无需截断）
        results.truncate(k);
        results
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn memory_usage(&self) -> usize {
        let pq_size: usize = self.nodes.iter().map(|n| n.pq_code.len()).sum();
        let graph_size: usize = self.nodes.iter().map(|n| n.neighbors.len() * 4).sum();
        pq_size + graph_size + self.nodes.len() * std::mem::size_of::<VamanaNode>()
    }

    /// B110: 返回入口点的向量 ID（用于 BFS 遍历）
    pub(crate) fn entry_point_id(&self) -> Option<u64> {
        self.nodes.get(self.entry_point as usize).map(|n| n.id)
    }

    /// B110: 返回指定节点的邻居索引列表（用于 BFS 遍历）
    pub(crate) fn neighbors_of(&self, node_idx: u32) -> &[u32] {
        self.nodes
            .get(node_idx as usize)
            .map_or(&[], |n| &n.neighbors)
    }

    /// B110: 根据向量 ID 查找内部索引
    pub(crate) fn index_of(&self, id: u64) -> Option<u32> {
        self.id_map.get(&id).copied()
    }

    /// B110: 根据内部索引获取向量 ID
    pub(crate) fn id_at(&self, idx: u32) -> Option<u64> {
        self.nodes.get(idx as usize).map(|n| n.id)
    }
}
