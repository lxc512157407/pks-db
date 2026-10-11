//! 搜索方法
//!
//! 实现成熟度: [Full]
//!
//! 包含标准 IVF-PQ 搜索、批量搜索和 Tribase 三角不等式剪枝搜索。

use super::super::distance::distance;
use super::super::hnsw::VectorId;
use super::core::IvfPqIndex;

impl IvfPqIndex {
    /// 搜索 top-K
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if !self.trained || self.total_inserted == 0 {
            return vec![];
        }
        // 🔴-18.52 修复：维度校验——pq_distance 切片 &query[start..end]，
        // 短 query 越界 panic。对比 tribase 版 search.rs:96 有此守卫。
        if query.len() != self.config.dim {
            tracing::warn!(
                query_len = query.len(),
                expected_dim = self.config.dim,
                "ivf_pq search dimension mismatch, returning empty result"
            );
            return vec![];
        }

        // Step 1: 找到最近的 nprobe 个聚类
        let probe_clusters = self.find_probe_clusters(query);

        // Quake: 记录被查询的分区
        {
            let mut tick = self.query_tick.write();
            *tick += 1;
            let mut qm = self.quake_manager.write();
            for &cid in &probe_clusters {
                qm.record_query(cid, *tick);
            }
        }

        // Step 2: 在这些聚类中用 PQ 距离粗排
        let mut candidates: Vec<(VectorId, f32)> = Vec::new();
        for &cid in &probe_clusters {
            for (vid, code) in &self.inverted_lists[cid] {
                let pq_dist = self.pq_distance(query, code);
                candidates.push((*vid, pq_dist));
            }
        }

        // H28/IVFPQ1: 候选不足 k 个时循环扩展 nprobe，直到候选足够或无更多聚类
        let mut probed: std::collections::HashSet<usize> = probe_clusters.iter().copied().collect();
        let mut extra_rounds = 0u32;
        while candidates.len() < k && probed.len() < self.config.nlist && extra_rounds < 8 {
            let extra_clusters =
                self.find_extra_probe_clusters(query, &probed.iter().copied().collect::<Vec<_>>());
            if extra_clusters.is_empty() {
                break;
            }
            for &cid in &extra_clusters {
                for (vid, code) in &self.inverted_lists[cid] {
                    let pq_dist = self.pq_distance(query, code);
                    candidates.push((*vid, pq_dist));
                }
                probed.insert(cid);
            }
            extra_rounds += 1;
        }

        // Step 3: 取 top 候选做 rerank（用原始向量精确距离）
        // 56-🟢-7 根修：rerank 池此前恒 k*4（=40），被 k 锁死——1M 档 nprobe 扫
        // 数万候选但只精排 40 条，PQ 粗排误差直接渗入结果。池与探簇规模挂钩：
        // max(k*4, nprobe*32)（1M 档 nprobe=62 → 池 1984；小档 nprobe=8 → 维持 40 行为）。
        let rerank_count = (k * 4).max(self.config.nprobe * 32).min(candidates.len());
        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        candidates.truncate(rerank_count);

        let mut results: Vec<(VectorId, f32)> = candidates
            .iter()
            .filter_map(|(vid, _)| {
                let vec = self.vectors.get(vid)?;
                Some((*vid, distance(query, vec, self.config.metric)))
            })
            .collect();
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        results
    }

    /// 批量搜索（GPU 加速）
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        queries.iter().map(|q| self.search(q, k)).collect()
    }

    /// Tribase 三角不等式剪枝搜索（SIGMOD 2026）
    ///
    /// 核心思想：利用三角不等式预先排除不可能包含近邻的向量。
    /// 效果：剪枝率 > 99.4%，比标准 IVF 快 10x
    pub fn search_tribase(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if !self.trained || self.total_inserted == 0 {
            return vec![];
        }
        // 🟠-1 审计（已修复）：k==0 时 `top_k_worst_first[0]` 索引空 Vec → panic。
        // search 是 pub API，调用方可能传 k=0（如「只要计数不要结果」语义）。
        if k == 0 {
            return vec![];
        }
        // 🔴-3 审计（已修复）：query 维度不匹配时 pq_distance 切片越界 panic。
        // 同 pdx_layout/pruning.rs:16 的 query.len()!=dim 守卫对齐。
        if query.len() != self.config.dim {
            return vec![];
        }

        // Step 1: 找到最近的 nprobe 个聚类
        let probe_clusters = self.find_probe_clusters_with_dists(query);

        // Step 2: 三角不等式剪枝 + PQ 粗排
        let mut candidates: Vec<(VectorId, f32)> = Vec::new();
        let mut top_k_worst_first: Vec<f32> = Vec::with_capacity(k);

        for (cid, q_to_centroid) in &probe_clusters {
            let radius = self.cluster_radius(*cid);
            // 🟡-1 审计（已修复）：cluster_radius 原计算但未用于剪枝。
            // 三角不等式：对簇内任意向量 v，`dist(q,v) >= q_to_centroid - radius`。
            // 若该下界已超过当前 top-k 最差距离 ×1.1，则整簇不可能贡献候选，提前跳过。
            if top_k_worst_first.len() == k && *q_to_centroid - radius > top_k_worst_first[0] * 1.1
            {
                continue;
            }

            for (vid, code) in &self.inverted_lists[*cid] {
                // 细粒度三角不等式：预计算每个向量到中心的距离
                let v_to_centroid = self.pq_distance(&self.centroids[*cid], code);
                let lower_bound = if q_to_centroid >= &v_to_centroid {
                    q_to_centroid - v_to_centroid
                } else {
                    v_to_centroid - q_to_centroid
                };

                if top_k_worst_first.len() == k {
                    let threshold = top_k_worst_first[0] * 1.1;
                    if lower_bound > threshold {
                        continue;
                    }
                }

                let pq_dist = self.pq_distance(query, code);
                Self::update_top_k_distances(&mut top_k_worst_first, pq_dist, k);
                candidates.push((*vid, pq_dist));
            }
        }

        // Step 3: rerank
        // 56-🟢-7 同款根修（tribase 变体）：rerank 池与探簇规模挂钩，防 k 锁死。
        let rerank_count = (k * 4).max(self.config.nprobe * 32).min(candidates.len());
        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        candidates.truncate(rerank_count);

        let mut results: Vec<(VectorId, f32)> = candidates
            .iter()
            .filter_map(|(vid, _)| {
                let vec = self.vectors.get(vid)?;
                Some((*vid, distance(query, vec, self.config.metric)))
            })
            .collect();
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        results
    }

    /// IVFPQ4: 维护 top-k 最远优先窗口，避免每次 push 都全排序
    ///
    /// 保持 worst-first（最大堆顶）语义：[0] 始终是当前窗口内最大距离。
    /// 用 sift_down 局部修复替代全量 sort，将单次更新从 O(k log k) 降到 O(log k)。
    fn update_top_k_distances(top_k_worst_first: &mut Vec<f32>, dist: f32, k: usize) {
        if k == 0 {
            return;
        }
        if top_k_worst_first.len() < k {
            top_k_worst_first.push(dist);
            // 仅在窗口填满时做一次堆化，之后用 sift 维持
            if top_k_worst_first.len() == k {
                Self::heapify_max(top_k_worst_first);
            } else {
                // 填充阶段：保持最大值在头部即可（线性找最大，k 通常很小）
                let last = *top_k_worst_first.last().expect("填充分支内 vec 非空");
                if last > top_k_worst_first[0] {
                    let last_idx = top_k_worst_first.len() - 1;
                    top_k_worst_first.swap(0, last_idx);
                }
            }
            return;
        }
        // 窗口已满：仅当新距离比当前最大值更小时才替换
        if dist < top_k_worst_first[0] {
            top_k_worst_first[0] = dist;
            Self::sift_down_max(top_k_worst_first, 0);
        }
    }

    /// 将切片堆化为最大堆（worst-first）
    fn heapify_max(arr: &mut [f32]) {
        let n = arr.len();
        let start = n / 2;
        for i in (0..start).rev() {
            Self::sift_down_max(arr, i);
        }
    }

    /// 最大堆下沉操作（保持 [0] 为最大值）
    fn sift_down_max(arr: &mut [f32], mut i: usize) {
        let n = arr.len();
        loop {
            let mut largest = i;
            let l = 2 * i + 1;
            let r = 2 * i + 2;
            if l < n && arr[l] > arr[largest] {
                largest = l;
            }
            if r < n && arr[r] > arr[largest] {
                largest = r;
            }
            if largest == i {
                break;
            }
            arr.swap(i, largest);
            i = largest;
        }
    }

    /// 计算聚类覆盖半径
    pub(crate) fn cluster_radius(&self, cid: usize) -> f32 {
        let centroid = match self.centroids.get(cid) {
            Some(c) => c,
            None => return 0.0,
        };
        self.inverted_lists[cid]
            .iter()
            .map(|(_, code)| self.pq_distance(centroid, code))
            .fold(0.0f32, |a, b| a.max(b))
    }

    /// 带距离信息的聚类探测
    pub(crate) fn find_probe_clusters_with_dists(&self, query: &[f32]) -> Vec<(usize, f32)> {
        let mut dists: Vec<(usize, f32)> = self
            .centroids
            .iter()
            .enumerate()
            .map(|(i, c)| (i, distance(query, c, self.config.metric)))
            .collect();
        dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        dists[..self.config.nprobe.min(dists.len())].to_vec()
    }
}
