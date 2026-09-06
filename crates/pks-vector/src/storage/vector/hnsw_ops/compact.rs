//! HNSW 索引压缩与批量搜索
//!
//! 碎片压缩（重建连续内存布局）和 GPU 加速批量距离计算。

use super::super::hnsw::{HnswIndex, VectorId};

impl HnswIndex {
    /// 压缩索引：清除碎片，重建连续内存布局
    ///
    /// 长期运行中反复 insert/remove 后，nodes 数组中会出现大量空槽位（None）。
    /// compact() 从所有存活向量重建全新索引，消除碎片。
    ///
    /// # 返回
    /// - 碎片化率（compact 前的空槽位比例）
    ///
    /// BATCH16-🟡-5 排除备注：`compact` 仅清空 `nodes/id_map/free_list` 等结构，
    /// 但 `pq_codebooks`、`config.pq_m` 均保留。
    /// 重建时 `insert` 会调用 `encode_pq` 重新编码每个节点的 PQ 码，
    /// 因此 PQ 压缩状态在 compact 后保持不变。
    /// 🟠-18.63 修正：`compressed_neighbor_cache` 确实被清除（= None），
    /// 原注释称"均保留"是注释谎言。compact 后搜索走 raw-neighbor fallback，
    /// 该路径已由 🔴-18.53 修复（fallback 也 retain 过滤墓碑节点）。
    pub fn compact(&mut self) -> f64 {
        let live: Vec<_> = self.snapshot();
        let old_capacity = self.nodes.len();
        let old_live = live.len();

        if old_live == 0 {
            self.nodes.clear();
            self.id_map.clear();
            self.free_list.clear();
            self.entry_point = None;
            self.max_level = 0;
            self.compressed_neighbor_cache = None;
            self.tombstoned_nodes.clear();
            self.insert_count_since_optimize = 0;
            return 0.0;
        }

        let fragment_rate = if old_capacity > 0 {
            (old_capacity - old_live) as f64 / old_capacity as f64
        } else {
            0.0
        };

        let config = self.config.clone();
        self.nodes.clear();
        self.nodes.reserve(old_live);
        self.id_map.clear();
        self.free_list.clear();
        self.entry_point = None;
        self.max_level = 0;
        self.config = config;
        self.compressed_neighbor_cache = None;
        self.tombstoned_nodes.clear();
        self.insert_count_since_optimize = 0;

        for (id, vector) in live {
            self.insert(id, vector);
        }

        fragment_rate
    }

    /// 批量搜索：同时处理多个查询向量
    ///
    /// 当 batch_size 超过阈值时，使用 GPU 批量计算距离
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        if queries.is_empty() {
            return vec![];
        }

        if queries.len() < 32 {
            return queries.iter().map(|q| self.search(q, k)).collect();
        }

        let all_vectors = self.collect_all_vectors();
        if all_vectors.is_empty() {
            return queries.iter().map(|_| vec![]).collect();
        }

        let n = all_vectors.len();
        let dim = self.config.dim;
        let mut data_flat: Vec<f32> = Vec::with_capacity(n * dim);
        for (_, v) in &all_vectors {
            data_flat.extend_from_slice(v);
        }

        let mut results = Vec::with_capacity(queries.len());
        for query in queries {
            #[cfg(feature = "gpu")]
            let dists = pks_gpu::gpu::batch_distance(query, &data_flat, dim);
            #[cfg(not(feature = "gpu"))]
            let dists: Vec<f32> = data_flat
                .chunks(dim)
                .map(|v| crate::storage::vector::distance::distance(
                    query,
                    v,
                    crate::storage::vector::distance::DistanceMetric::L2,
                ))
                .collect();
            let mut pairs: Vec<(VectorId, f32)> = all_vectors
                .iter()
                .zip(dists.iter())
                .map(|((id, _), &d)| (*id, d))
                .collect();
            pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            pairs.truncate(k);
            results.push(pairs);
        }
        results
    }

    /// 收集所有存活向量的 (id, vec) 对
    fn collect_all_vectors(&self) -> Vec<(VectorId, &[f32])> {
        self.nodes
            .iter()
            .filter_map(|opt| opt.as_ref().map(|n| (n.id, n.vector.as_slice())))
            .collect()
    }
}
