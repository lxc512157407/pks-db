//! 实现成熟度: [Partial]
//!
//! PQ 编解码和距离计算实现

use super::config::PqCodec;
use super::kmeans::kmeans;

impl PqCodec {
    /// Train PQ codebooks via K-Means
    pub fn train(&mut self, vectors: &[Vec<f32>]) {
        if vectors.is_empty()
            || self.config.num_subspaces == 0
            || self.config.sub_dim() == 0
            || vectors.iter().any(|v| v.len() < self.config.dim)
        {
            self.trained = false;
            return;
        }
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let num_centroids = self.config.centroids_per_subspace;
        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_vectors: Vec<&[f32]> = vectors
                .iter()
                .map(|v| &v[offset..offset + sub_dim])
                .collect();
            let centroids = kmeans(&sub_vectors, sub_dim, num_centroids, 10);
            self.codebooks[s] = centroids;
        }
        self.trained = true;
    }

    /// Encode vector to PQ code (one uint8 per subspace)
    ///
    /// H56 修复：根据 metric_code 选择距离函数。
    /// - L2 (metric_code=0/1)：选择 L2 距离最小的质心
    /// - Inner Product (metric_code=2)：选择点积最大的质心（与 asymmetric_distance_ip 对齐）
    ///
    /// 审计 AUDIT-2026-08-10-BATCH4-3.2：encode 向量长度检查
    ///
    /// - 状态：❌ 审计误报
    /// - 原因：第 40 行 `vector.len() < self.config.dim` 已覆盖两种越界——
    ///   小于 dim 返回空 Vec；大于 dim 时 `&vector[offset..offset + sub_dim]`
    ///   正常切片（不读取超出 dim 的部分）。精确相等检查非必需。
    /// - 修复方向：无需修复。
    pub fn encode(&self, vector: &[f32]) -> Vec<u8> {
        if !self.trained || self.config.num_subspaces == 0 || vector.len() < self.config.dim {
            return Vec::new();
        }
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        // 审计21 🔴-1 修复：Cosine(0)/IP(2) 都走点积路径；仅 L2(1) 走平方差。
        // 原代码仅 IP(==2) 走点积，Cosine(0) 误落 L2 → 静默错误近邻。
        // DiskANN 约定建索引前归一化（见 tests.rs normalize），归一化后 Cosine≡IP。
        let is_inner_product = self.config.metric_code != 1;
        let mut code = Vec::with_capacity(num_subspaces);
        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_vec = &vector[offset..offset + sub_dim];
            let mut best_id = 0u8;
            // IP 场景找最大点积；L2 场景找最小距离
            let mut best_score: f32 = if is_inner_product { f32::MIN } else { f32::MAX };
            for (cid, centroid) in self.codebooks[s].iter().enumerate() {
                if cid >= 256 {
                    break;
                }
                let score: f32 = if is_inner_product {
                    sub_vec
                        .iter()
                        .zip(centroid.iter())
                        .map(|(a, b)| a * b)
                        .sum()
                } else {
                    sub_vec
                        .iter()
                        .zip(centroid.iter())
                        .map(|(a, b)| (a - b) * (a - b))
                        .sum()
                };
                let better = if is_inner_product {
                    score > best_score
                } else {
                    score < best_score
                };
                if better {
                    best_score = score;
                    best_id = cid as u8;
                }
            }
            code.push(best_id);
        }
        code
    }

    /// Batch encode
    pub fn encode_batch(&self, vectors: &[Vec<f32>]) -> Vec<Vec<u8>> {
        vectors.iter().map(|v| self.encode(v)).collect()
    }

    /// Asymmetric distance estimation (query not compressed, PQ code lookup)
    ///
    /// B100 全局修复（铁律 8）：非法量化码必须返回最大距离 f32::MAX，
    /// 使损坏向量不参与近邻排序。原实现静默跳过 → total_dist=0.0（最相似），
    /// 导致损坏数据被错误地排在最前。
    pub fn asymmetric_distance(&self, query: &[f32], code: &[u8]) -> f32 {
        if !self.trained || self.config.num_subspaces == 0 || query.len() < self.config.dim {
            return f32::MAX;
        }
        // B100: 先检测非法码，任一码值越界即返回最大距离
        for (s, &code_byte) in code.iter().enumerate().take(self.config.num_subspaces) {
            if (code_byte as usize) >= self.codebooks[s].len() {
                tracing::error!(
                    subspace = s,
                    code_byte = code_byte,
                    codebook_len = self.codebooks[s].len(),
                    "B100: illegal quantization code, returning f32::MAX (corrupted vector excluded from NN)"
                );
                return f32::MAX;
            }
        }
        if self.config.metric_code != 1 {
            // 审计21 🔴-1: Cosine(0) 与 IP(2) 走点积；仅 L2(1) 走平方差
            return self.asymmetric_distance_ip(query, code);
        }
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut total_dist = 0.0f32;
        for (s, &code_byte) in code.iter().enumerate().take(num_subspaces) {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let centroid = &self.codebooks[s][code_byte as usize];
            total_dist += sub_query
                .iter()
                .zip(centroid.iter())
                .map(|(a, b)| (a - b) * (a - b))
                .sum::<f32>();
        }
        total_dist
    }

    /// 内积距离的非对称距离估计（-dot product）
    ///
    /// 调用方已通过 asymmetric_distance 的 B100 检查，此处无需重复校验。
    fn asymmetric_distance_ip(&self, query: &[f32], code: &[u8]) -> f32 {
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut total_dot = 0.0f32;
        for (s, &code_byte) in code.iter().enumerate().take(num_subspaces) {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let centroid = &self.codebooks[s][code_byte as usize];
            total_dot += sub_query
                .iter()
                .zip(centroid.iter())
                .map(|(a, b)| a * b)
                .sum::<f32>();
        }
        -total_dot
    }

    /// Precompute distance lookup table for fast batch search
    pub fn distance_table(&self, query: &[f32]) -> Vec<Vec<f32>> {
        if !self.trained || self.config.num_subspaces == 0 || query.len() < self.config.dim {
            return Vec::new();
        }
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut table = Vec::with_capacity(num_subspaces);
        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let dists: Vec<f32> = if self.config.metric_code != 1 {
                // 审计21 🔴-1: Cosine/IP → 点积（-dot）；L2 → 平方差
                self.codebooks[s]
                    .iter()
                    .map(|centroid| {
                        -sub_query
                            .iter()
                            .zip(centroid.iter())
                            .map(|(a, b)| a * b)
                            .sum::<f32>()
                    })
                    .collect()
            } else {
                self.codebooks[s]
                    .iter()
                    .map(|centroid| {
                        sub_query
                            .iter()
                            .zip(centroid.iter())
                            .map(|(a, b)| (a - b) * (a - b))
                            .sum()
                    })
                    .collect()
            };
            table.push(dists);
        }
        table
    }

    /// Fast distance estimate using precomputed table
    pub fn distance_with_table(table: &[Vec<f32>], code: &[u8]) -> f32 {
        let mut total = 0.0f32;
        for (s, &cid) in code.iter().enumerate() {
            if s < table.len() && (cid as usize) < table[s].len() {
                total += table[s][cid as usize];
            }
        }
        total
    }
}
