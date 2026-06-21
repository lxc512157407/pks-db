//! 实现成熟度: [Partial]
//!
//! PQ 编解码和距离计算实现

use super::config::PqCodec;
use super::kmeans::kmeans;

impl PqCodec {
    /// Train PQ codebooks via K-Means
    pub fn train(&mut self, vectors: &[Vec<f32>]) {
        if vectors.is_empty() {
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
    pub fn encode(&self, vector: &[f32]) -> Vec<u8> {
        assert!(self.trained, "PQ codec must be trained before encoding");
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let is_inner_product = self.config.metric_code == 2;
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
    pub fn asymmetric_distance(&self, query: &[f32], code: &[u8]) -> f32 {
        assert!(self.trained);
        if self.config.metric_code == 2 {
            return self.asymmetric_distance_ip(query, code);
        }
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut total_dist = 0.0f32;
        for (s, &code_byte) in code.iter().enumerate().take(num_subspaces) {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let centroid_id = code_byte as usize;
            if centroid_id < self.codebooks[s].len() {
                let centroid = &self.codebooks[s][centroid_id];
                total_dist += sub_query
                    .iter()
                    .zip(centroid.iter())
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f32>();
            }
        }
        total_dist
    }

    /// 内积距离的非对称距离估计（-dot product）
    fn asymmetric_distance_ip(&self, query: &[f32], code: &[u8]) -> f32 {
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut total_dot = 0.0f32;
        for (s, &code_byte) in code.iter().enumerate().take(num_subspaces) {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let centroid_id = code_byte as usize;
            if centroid_id < self.codebooks[s].len() {
                let centroid = &self.codebooks[s][centroid_id];
                total_dot += sub_query
                    .iter()
                    .zip(centroid.iter())
                    .map(|(a, b)| a * b)
                    .sum::<f32>();
            }
        }
        -total_dot
    }

    /// Precompute distance lookup table for fast batch search
    pub fn distance_table(&self, query: &[f32]) -> Vec<Vec<f32>> {
        assert!(self.trained);
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut table = Vec::with_capacity(num_subspaces);
        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let dists: Vec<f32> = if self.config.metric_code == 2 {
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
