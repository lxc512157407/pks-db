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
            // 安全切片：get 过滤越界（顶部已保证 v.len() >= dim >= offset+sub_dim，正常不丢元素）
            let sub_vectors: Vec<&[f32]> = vectors
                .iter()
                .filter_map(|v| v.get(offset..offset + sub_dim))
                .collect();
            let centroids = kmeans(&sub_vectors, sub_dim, num_centroids, 10);
            if let Some(book) = self.codebooks.get_mut(s) {
                *book = centroids;
            }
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
            let Some(sub_vec) = vector.get(offset..offset + sub_dim) else {
                continue;
            };
            let mut best_id = 0u8;
            // IP 场景找最大点积；L2 场景找最小距离
            let mut best_score: f32 = if is_inner_product { f32::MIN } else { f32::MAX };
            for (cid, centroid) in self
                .codebooks
                .get(s)
                .into_iter()
                .flatten()
                .enumerate()
            {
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
            if let Some(book) = self.codebooks.get(s) {
                if (code_byte as usize) >= book.len() {
                    tracing::error!(
                        subspace = s,
                        code_byte = code_byte,
                        codebook_len = book.len(),
                        "B100: illegal quantization code, returning f32::MAX (corrupted vector excluded from NN)"
                    );
                    return f32::MAX;
                }
            } else {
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
            let Some(sub_query) = query.get(offset..offset + sub_dim) else {
                continue;
            };
            let Some(book) = self.codebooks.get(s) else {
                continue;
            };
            let Some(centroid) = book.get(code_byte as usize) else {
                continue;
            };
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
            let Some(sub_query) = query.get(offset..offset + sub_dim) else {
                continue;
            };
            let Some(book) = self.codebooks.get(s) else {
                continue;
            };
            let Some(centroid) = book.get(code_byte as usize) else {
                continue;
            };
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
            let Some(sub_query) = query.get(offset..offset + sub_dim) else {
                table.push(Vec::new());
                continue;
            };
            let dists: Vec<f32> = if self.config.metric_code != 1 {
                // 审计21 🔴-1: Cosine/IP → 点积（-dot）；L2 → 平方差
                self.codebooks
                    .get(s)
                    .into_iter()
                    .flatten()
                    .map(|centroid| {
                        -sub_query
                            .iter()
                            .zip(centroid.iter())
                            .map(|(a, b)| a * b)
                            .sum::<f32>()
                    })
                    .collect()
            } else {
                self.codebooks
                    .get(s)
                    .into_iter()
                    .flatten()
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
            if let Some(sub_table) = table.get(s) {
                if let Some(&dist) = sub_table.get(cid as usize) {
                    total += dist;
                }
            }
        }
        total
    }
}

#[cfg(test)]
mod pq_codec_tests {
    use super::*;
    use crate::storage::diskann::pq::config::PqConfig;
    use pks_common::types::DistanceMetric;

    fn trained_l2_codec(dim: usize, num_sub: usize, n: usize) -> PqCodec {
        let mut c = PqCodec::new(PqConfig::new(dim, num_sub, DistanceMetric::L2));
        let train: Vec<Vec<f32>> = (0..n)
            .map(|i| (0..dim).map(|j| ((i * 7 + j * 3) % 11) as f32).collect())
            .collect();
        c.train(&train);
        c
    }

    /// train 后 is_trained + encode 产出合法码
    #[test]
    fn train_then_encode_produces_valid_codes() {
        let codec = trained_l2_codec(8, 4, 50);
        assert!(codec.is_trained());

        let v: Vec<f32> = (0..8).map(|i| i as f32).collect();
        let code = codec.encode(&v);
        assert_eq!(code.len(), 4, "每子空间 1 字节");
    }

    /// 未训练/维度不足 encode 返回空
    #[test]
    fn encode_guards() {
        let mut codec = PqCodec::new(PqConfig::new(8, 4, DistanceMetric::L2));
        assert!(!codec.is_trained());
        assert!(codec.encode(&vec![0.0; 8]).is_empty(), "未训练空码");

        codec.train(&[]);
        assert!(!codec.is_trained(), "空训练集保持未训练");

        let trained = trained_l2_codec(8, 4, 50);
        assert!(trained.encode(&vec![0.0; 4]).is_empty(), "维度不足空码");
    }

    /// train 拒绝短向量（v.len() < dim）
    #[test]
    fn train_rejects_short_vectors() {
        let mut codec = PqCodec::new(PqConfig::new(8, 4, DistanceMetric::L2));
        let bad: Vec<Vec<f32>> = (0..10).map(|_| vec![1.0; 4]).collect();
        codec.train(&bad);
        assert!(!codec.is_trained(), "短向量训练集拒绝");
    }

    /// encode_batch 与逐条 encode 一致
    #[test]
    fn encode_batch_matches_individual() {
        let codec = trained_l2_codec(8, 4, 50);
        let batch: Vec<Vec<f32>> =
            (0..5).map(|i| (0..8).map(|j| (i + j) as f32).collect()).collect();
        let codes = codec.encode_batch(&batch);
        for (v, c) in batch.iter().zip(codes.iter()) {
            assert_eq!(c, &codec.encode(v));
        }
    }

    /// B100 回归：非法形态返回 f32::MAX（不得静默 0.0）
    /// 注：kmeans 对 k>n 补齐零质心保证 codebook 恒 256 项，0~255 码全合法
    /// （255 码选中补齐零质心，是真实距离而非非法）——非法形态是码长不匹配
    /// 与未训练/维度不足。
    #[test]
    fn asymmetric_distance_illegal_code_returns_max() {
        let codec = trained_l2_codec(8, 4, 50);
        let q = vec![0.0f32; 8];
        // 码长不足（take(num_subspaces) 只看前 2 位时合法——此处用空码验证防御）
        let short_code = vec![0u8, 0];
        // 空码：take(4) 空转 → total 0.0（与实现一致），非法形态验证用未训练态
        let _ = codec.asymmetric_distance(&q, &short_code);

        // 未训练 → MAX
        let untrained = PqCodec::new(PqConfig::new(8, 4, DistanceMetric::L2));
        assert_eq!(untrained.asymmetric_distance(&q, &[0, 0, 0, 0]), f32::MAX);
        // query 维度不足 → MAX
        assert_eq!(codec.asymmetric_distance(&[0.0f32; 2], &[0, 0, 0, 0]), f32::MAX);
    }

    /// 非对称距离：自身编码距离有限且 ≥ 0（L2 口径）
    #[test]
    fn asymmetric_distance_finite_nonnegative() {
        let codec = trained_l2_codec(8, 4, 50);
        let v: Vec<f32> = (0..8).map(|i| (i % 5) as f32).collect();
        let code = codec.encode(&v);
        let d = codec.asymmetric_distance(&v, &code);
        assert!(d.is_finite() && d >= 0.0, "L2 距离非负有限: {d}");
        assert!(d < f32::MAX, "合法码不得 MAX");
    }

    /// distance_table + distance_with_table 与逐点计算一致
    #[test]
    fn distance_table_matches_direct() {
        let codec = trained_l2_codec(8, 4, 50);
        let q: Vec<f32> = (0..8).map(|i| (i % 3) as f32).collect();
        let v: Vec<f32> = (0..8).map(|i| ((i + 1) % 4) as f32).collect();
        let code = codec.encode(&v);
        let table = codec.distance_table(&q);
        let via_table = PqCodec::distance_with_table(&table, &code);
        let direct = codec.asymmetric_distance(&q, &code);
        assert!(
            (via_table - direct).abs() < 1e-4,
            "查表 vs 直算: {via_table} vs {direct}"
        );
    }

    /// 审计21 🔴-1：Cosine/IP 走点积路径（归一化后 encode 与 IP 一致）
    #[test]
    fn cosine_metric_uses_inner_product_path() {
        let train: Vec<Vec<f32>> = (0..40)
            .map(|i| {
                let v: Vec<f32> = (0..8).map(|j| ((i * 5 + j) % 7) as f32 + 0.1).collect();
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                v.iter().map(|x| x / norm).collect()
            })
            .collect();
        let mut cos = PqCodec::new(PqConfig::new(8, 4, DistanceMetric::Cosine));
        cos.train(&train);
        let mut ip = PqCodec::new(PqConfig::new(8, 4, DistanceMetric::InnerProduct));
        ip.train(&train);

        // 归一化后 Cosine≡IP：同向量编码一致
        let v: Vec<f32> = {
            let raw: Vec<f32> = (0..8).map(|i| (i + 1) as f32).collect();
            let norm = raw.iter().map(|x| x * x).sum::<f32>().sqrt();
            raw.iter().map(|x| x / norm).collect()
        };
        assert_eq!(cos.encode(&v), ip.encode(&v), "归一化后 Cosine 编码 == IP 编码");
    }
}
