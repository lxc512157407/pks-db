//! PQ（Product Quantization）压缩相关功能
//!
//! 实现成熟度: [Full]
//!
//! 包含：
//! - enable_pq: 启用 PQ 压缩（训练码本并编码所有向量）
//! - encode_pq: 编码单个向量
//! - pq_distance: PQ 近似距离计算（ADC — 非对称距离计算）
//! - reencode_all_pq: 重新编码所有节点
//! - search_with_rerank: PQ 加速搜索（粗筛用 PQ 距离 + 精排用原始向量）
//! - is_pq_enabled / pq_memory_savings: 查询方法

use super::types::{HnswIndex, NodeId, VectorId};

impl HnswIndex {
    /// 启用 PQ 压缩：训练码本并编码所有已有向量
    ///
    /// 内存优化：128维 f32 = 512B → m 字节（m=8 时 8B，压缩 64x）
    /// 搜索优化：粗筛用 PQ 距离（查表），精排用原始向量
    pub fn enable_pq(&mut self, pq_m: usize) {
        if pq_m == 0 || !self.config.dim.is_multiple_of(pq_m) {
            return;
        }
        self.config.pq_m = pq_m;

        let dim = self.config.dim;
        let sub_dim = dim / pq_m;

        // 收集所有存活向量用于训练码本
        let all_vecs: Vec<&[f32]> = self
            .nodes
            .iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| n.vector.as_slice())
            .collect();

        if all_vecs.len() < 256 || all_vecs.iter().any(|v| v.len() < dim) {
            return;
        }

        // 训练 PQ 码本：每个子空间独立 k-means
        let mut codebooks = Vec::with_capacity(pq_m);
        for sub in 0..pq_m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_vecs: Vec<Vec<f32>> = all_vecs.iter().map(|v| v[start..end].to_vec()).collect();
            let codebook = crate::vector::ivf_pq::kmeans_public(&sub_vecs, 256, 50);
            codebooks.push(codebook);
        }
        self.pq_codebooks = Some(codebooks);

        // 编码所有已有向量
        self.reencode_all_pq();
    }

    /// PQ 编码单个向量（如果码本已训练）
    pub(crate) fn encode_pq(&self, vector: &[f32]) -> Option<Vec<u8>> {
        let codebooks = self.pq_codebooks.as_ref()?;
        let pq_m = self.config.pq_m;
        if pq_m == 0 || vector.len() < self.config.dim || codebooks.len() < pq_m {
            return None;
        }
        let sub_dim = self.config.dim / pq_m;

        let mut code = Vec::with_capacity(pq_m);
        for (sub, codebook) in codebooks.iter().enumerate().take(pq_m) {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_vec = &vector[start..end];
            let best = codebook
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    let da: f32 = sub_vec
                        .iter()
                        .zip(a.iter())
                        .map(|(x, y)| (x - y) * (x - y))
                        .sum();
                    let db: f32 = sub_vec
                        .iter()
                        .zip(b.iter())
                        .map(|(x, y)| (x - y) * (x - y))
                        .sum();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            code.push(best as u8);
        }
        Some(code)
    }

    /// PQ 近似距离（ADC — 非对称距离计算）
    pub(crate) fn pq_distance(&self, query: &[f32], code: &[u8]) -> Option<f32> {
        let codebooks = self.pq_codebooks.as_ref()?;
        let pq_m = self.config.pq_m;
        if pq_m == 0 || query.len() < self.config.dim || code.len() < pq_m || codebooks.len() < pq_m
        {
            return None;
        }
        let sub_dim = self.config.dim / pq_m;

        let mut dist = 0.0f32;
        for sub in 0..pq_m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_query = &query[start..end];
            // B14: guard against corrupted PQ code out of bounds
            let code_val = code[sub] as usize;
            if code_val >= codebooks[sub].len() {
                continue;
            }
            let centroid = &codebooks[sub][code_val];
            let d: f32 = sub_query
                .iter()
                .zip(centroid.iter())
                .map(|(x, y)| (x - y) * (x - y))
                .sum();
            dist += d;
        }
        Some(dist)
    }

    /// 重新编码所有节点的 PQ 码
    pub(crate) fn reencode_all_pq(&mut self) {
        if self.pq_codebooks.is_none() {
            return;
        }
        let codes: Vec<Option<Vec<u8>>> = self
            .nodes
            .iter()
            .map(|opt| opt.as_ref().and_then(|n| self.encode_pq(&n.vector)))
            .collect();
        for (i, opt_node) in self.nodes.iter_mut().enumerate() {
            if let Some(node) = opt_node {
                node.pq_code = codes[i].clone();
            }
        }
    }

    /// 构建 PQ 查找表：每段质心到子查询向量的距离平方
    fn build_pq_query_tables(
        &self,
        query: &[f32],
        codebooks: &[Vec<Vec<f32>>],
        pq_m: usize,
    ) -> Vec<Vec<f32>> {
        if pq_m == 0 || query.len() < self.config.dim || codebooks.len() < pq_m {
            return Vec::new();
        }
        let sub_dim = self.config.dim / pq_m;
        (0..pq_m)
            .map(|sub| {
                let start = sub * sub_dim;
                let sub_query = &query[start..start + sub_dim];
                codebooks[sub]
                    .iter()
                    .map(|centroid| {
                        sub_query
                            .iter()
                            .zip(centroid.iter())
                            .map(|(x, y)| (x - y) * (x - y))
                            .sum()
                    })
                    .collect()
            })
            .collect()
    }

    /// 计算节点距离：有 PQ 码则查表，无则回退精确距离
    fn pq_or_exact_dist(
        &self,
        node_id: NodeId,
        query: &[f32],
        pq_dist: &impl Fn(&[u8]) -> f32,
    ) -> Option<f32> {
        let node = self.nodes.get(node_id as usize)?.as_ref()?;
        Some(match node.pq_code.as_ref() {
            Some(code) => pq_dist(code),
            None => super::super::distance::distance(query, &node.vector, self.config.metric),
        })
    }

    /// 扫描邻居并入队候选集/结果集（beam search 内层循环）
    // HNSW 图遍历需独立操作候选堆/结果堆/访问位集/距离函数，参数为算法本质需求
    #[allow(clippy::too_many_arguments)]
    fn pq_scan_neighbors(
        &self,
        neighbors: &[NodeId],
        query: &[f32],
        pq_dist: &impl Fn(&[u8]) -> f32,
        visited: &mut crate::vector::hnsw_ops::BitSet,
        candidates: &mut std::collections::BinaryHeap<super::super::distance::DistNodeMin>,
        result: &mut std::collections::BinaryHeap<super::super::distance::DistNode>,
        ef: usize,
    ) {
        for &nb in neighbors {
            if visited.set(nb) {
                continue;
            }
            // 节点不存在时跳过（B14 防御损坏的 PQ 码）
            let Some(dist) = self.pq_or_exact_dist(nb, query, pq_dist) else {
                continue;
            };
            let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if result.len() < ef || dist < furthest {
                candidates.push(super::super::distance::DistNodeMin { dist, node_id: nb });
                result.push(super::super::distance::DistNode { dist, node_id: nb });
                if result.len() > ef {
                    result.pop();
                }
            }
        }
    }

    /// 第 0 层 beam search（PQ 近似距离版）：返回 ef 大小的结果堆
    fn pq_beam_search_layer0(
        &self,
        query: &[f32],
        query_tables: &[Vec<f32>],
        pq_m: usize,
        curr_ep: NodeId,
        ef: usize,
    ) -> Option<std::collections::BinaryHeap<super::super::distance::DistNode>> {
        use super::super::distance::{DistNode, DistNodeMin};
        use crate::vector::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;

        // PQ 距离函数：从查找表快速计算（B14: 防御损坏的 PQ 码越界）
        let pq_dist = |code: &[u8]| -> f32 {
            if code.len() < pq_m {
                return f32::MAX;
            }
            code.iter()
                .take(pq_m)
                .enumerate()
                .filter_map(|(sub, &code_val)| {
                    let idx = code_val as usize;
                    query_tables.get(sub).and_then(|t| t.get(idx)).copied()
                })
                .sum()
        };

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let ep_dist = self.pq_or_exact_dist(curr_ep, query, &pq_dist)?;

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(curr_ep);
        candidates.push(DistNodeMin {
            dist: ep_dist,
            node_id: curr_ep,
        });
        result.push(DistNode {
            dist: ep_dist,
            node_id: curr_ep,
        });

        while let Some(cand) = candidates.pop() {
            let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if cand.dist > furthest && result.len() >= ef {
                break;
            }

            let Some(neighbors) = self.get_neighbors_layer(cand.node_id, 0) else {
                continue;
            };
            if neighbors.is_empty() {
                continue;
            }

            self.pq_scan_neighbors(
                &neighbors,
                query,
                &pq_dist,
                &mut visited,
                &mut candidates,
                &mut result,
                ef,
            );
        }
        Some(result)
    }

    /// 精排：对 beam search 候选用原始向量精确 rerank，返回 top-K
    fn rerank_candidates(
        &self,
        candidates: &std::collections::BinaryHeap<super::super::distance::DistNode>,
        query: &[f32],
        k: usize,
    ) -> Vec<(VectorId, f32)> {
        let mut result: Vec<(VectorId, f32)> = candidates
            .iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                let exact_dist =
                    super::super::distance::distance(query, &node.vector, self.config.metric);
                Some((node.id, exact_dist))
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }

    /// PQ 加速搜索：PQ 近似距离做图遍历 + 精确距离精排（Flash, SIGMOD 2025）
    ///
    /// 两阶段流程：
    /// 1. 粗筛：用 PQ 查表距离做图遍历（每步只需 m 次查表，而非 dim 次乘法）
    /// 2. 精排：对候选集用原始向量精确距离，返回 top-K
    pub fn search_with_rerank(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        // 如果未启用 PQ，降级到普通搜索
        if self.pq_codebooks.is_none() || self.config.pq_m == 0 {
            return self.search(query, k);
        }

        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // SAFETY: 上面已检查 pq_codebooks.is_none()，这里一定有值
        let codebooks = match self.pq_codebooks.as_ref() {
            Some(cb) => cb,
            None => return self.search(query, k),
        };
        let pq_m = self.config.pq_m;
        let ef = super::effective_ef_search(self.config.ef_search).max(k);

        // 预计算 query 的 PQ 查找表
        let query_tables = self.build_pq_query_tables(query, codebooks, pq_m);
        if query_tables.len() < pq_m {
            // BATCH16-🔴-3: 审计报告指出 PQ 码本损坏/维度不匹配时返回空结果。
            // 经源码核验：原代码 `return vec![];` 确实导致用户得到空搜索结果。
            // 修复：降级到精确 HNSW 搜索（search），保证可用性。
            return self.search(query, k);
        }

        // 从顶层贪心下降到第 0 层入口点
        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 第 0 层 beam search（PQ 距离）
        let candidates = match self.pq_beam_search_layer0(query, &query_tables, pq_m, curr_ep, ef) {
            Some(r) => r,
            None => return vec![],
        };

        // 第二阶段：对候选用原始向量精确 rerank
        self.rerank_candidates(&candidates, query, k)
    }

    /// 返回 PQ 压缩是否已启用
    pub fn is_pq_enabled(&self) -> bool {
        self.pq_codebooks.is_some() && self.config.pq_m > 0
    }

    /// 返回内存节省估算（字节）
    pub fn pq_memory_savings(&self) -> usize {
        if !self.is_pq_enabled() {
            return 0;
        }
        let count = self.id_map.len();
        let pq_m = self.config.pq_m;
        let dim = self.config.dim;
        count * (dim * 4 - pq_m)
    }
}

#[cfg(test)]
mod pq_coverage_tests {
    //! plan41 批 21：hnsw/pq.rs 首覆盖——PQ 压缩启用门/编码/ADC 距离/重排。

    use super::super::types::{HnswConfig, HnswIndex};

    /// 256+ 个可聚类向量（4 簇，PQ 训练需要 ≥256 样本）
    fn big_index() -> HnswIndex {
        let config = HnswConfig { dim: 8, ..Default::default() };
        let mut index = HnswIndex::new(config);
        let mut id = 0u64;
        for cluster in 0..4u32 {
            for i in 0..70 {
                let base = cluster as f32 * 10.0;
                let v: Vec<f32> = (0..8).map(|d| base + (i % 7) as f32 * 0.1 + d as f32 * 0.01).collect();
                index.insert(id, v);
                id += 1;
            }
        }
        index
    }

    #[test]
    fn enable_pq_gates() {
        // pq_m=0 → 不启用
        let mut idx = big_index();
        idx.enable_pq(0);
        assert!(!idx.is_pq_enabled(), "m=0 拒绝");

        // dim 不整除 m → 不启用
        let mut idx = big_index();
        idx.enable_pq(3); // dim=8 不整除 3
        assert!(!idx.is_pq_enabled(), "不整除拒绝");

        // 正常启用
        let mut idx = big_index();
        idx.enable_pq(4); // dim=8 / m=4 = sub_dim 2
        assert!(idx.is_pq_enabled(), "整除且样本足 → 启用");
    }

    #[test]
    fn insufficient_samples_no_enable() {
        // <256 向量 → 码本不训练（静默不启用）
        let config = HnswConfig { dim: 8, ..Default::default() };
        let mut idx = HnswIndex::new(config);
        for i in 0..100u64 {
            let v: Vec<f32> = (0..8).map(|d| i as f32 + d as f32 * 0.1).collect();
            idx.insert(i, v);
        }
        idx.enable_pq(2);
        assert!(!idx.is_pq_enabled(), "样本 <256 不训练");
    }

    #[test]
    fn pq_encode_and_distance_consistency() {
        let mut idx = big_index();
        idx.enable_pq(4);
        assert!(idx.is_pq_enabled());

        // 编码长度 = pq_m
        let some_vec: Vec<f32> = (0..8).map(|d| 5.0 + d as f32 * 0.1).collect();
        let code = idx.encode_pq(&some_vec).expect("码本已训练可编码");
        assert_eq!(code.len(), 4, "编码长度 = m");

        // ADC 距离有限非负
        let d = idx.pq_distance(&some_vec, &code).expect("ADC 可算");
        assert!(d.is_finite() && d >= 0.0, "ADC 距离有限非负：{d}");

        // 自身编码距离应为最小之一（量化误差下与全零码比较更小）
        let zero_code = vec![0u8; 4];
        let d_zero = idx.pq_distance(&some_vec, &zero_code);
        if let Some(dz) = d_zero {
            assert!(d <= dz, "自身编码距离 ≤ 任意其他码：{d} vs {dz}");
        }
    }

    #[test]
    fn pq_distance_rejects_bad_inputs() {
        let mut idx = big_index();
        idx.enable_pq(4);
        // 错误维度 query
        assert!(idx.pq_distance(&[1.0, 2.0], &[0, 0, 0, 0]).is_none(), "短 query 拒绝");
        // 短 code
        let some_vec: Vec<f32> = vec![1.0; 8];
        assert!(idx.pq_distance(&some_vec, &[0, 0]).is_none(), "短 code 拒绝");
    }

    #[test]
    fn pq_memory_savings_positive() {
        let mut idx = big_index();
        idx.enable_pq(4);
        // 280 向量 × 8 维 × 4B = 8960B 原始 → 280×4B = 1120B 压缩
        let saved = idx.pq_memory_savings();
        assert!(saved > 0, "内存节省 > 0：{saved}");
    }

    #[test]
    fn search_with_rerank_returns_topk() {
        let mut idx = big_index();
        idx.enable_pq(4);
        let q: Vec<f32> = vec![0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7];
        let hits = idx.search_with_rerank(&q, 5);
        assert_eq!(hits.len(), 5, "重排搜索返回 top-5");
        // 距离升序
        for w in hits.windows(2) {
            assert!(w[0].1 <= w[1].1, "结果按距离升序");
        }
    }
}
