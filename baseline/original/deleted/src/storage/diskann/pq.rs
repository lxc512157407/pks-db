// Product Quantization (PQ) encoding for DiskANN
//
// PQ achieves ~32:1 compression by dividing vectors into subspaces,
// quantizing each subspace to 256 centroids, and storing one byte per subspace.

use serde::{Deserialize, Serialize};

use crate::storage::vector::DistanceMetric;

// ========================================================================
// PQ Configuration
// ========================================================================

/// PQ configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqConfig {
    pub num_subspaces: usize,
    pub centroids_per_subspace: usize,
    pub dim: usize,
    pub(crate) metric_code: u8,
}

impl PqConfig {
    pub fn new(dim: usize, num_subspaces: usize, metric: DistanceMetric) -> Self {
        PqConfig {
            num_subspaces: num_subspaces.min(dim),
            centroids_per_subspace: 256,
            dim,
            metric_code: match metric {
                DistanceMetric::Cosine => 0,
                DistanceMetric::L2 => 1,
                DistanceMetric::InnerProduct => 2,
            },
        }
    }

    pub fn sub_dim(&self) -> usize {
        self.dim / self.num_subspaces
    }

    pub fn code_size(&self) -> usize {
        self.num_subspaces
    }

    pub fn compression_ratio(&self) -> f64 {
        (self.dim * 4) as f64 / self.num_subspaces as f64
    }
}

// ========================================================================
// PQ Codec
// ========================================================================

/// PQ codebook + encoder
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqCodec {
    pub config: PqConfig,
    pub(crate) codebooks: Vec<Vec<Vec<f32>>>,
    trained: bool,
}

impl PqCodec {
    pub fn new(config: PqConfig) -> Self {
        let num_sub = config.num_subspaces;
        let num_cent = config.centroids_per_subspace;
        let sub_dim = config.sub_dim();
        let empty_codebook = || (0..num_cent).map(|_| vec![0.0f32; sub_dim]).collect();

        PqCodec {
            config,
            codebooks: (0..num_sub).map(|_| empty_codebook()).collect(),
            trained: false,
        }
    }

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
    pub fn encode(&self, vector: &[f32]) -> Vec<u8> {
        assert!(self.trained, "PQ codec must be trained before encoding");

        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut code = Vec::with_capacity(num_subspaces);

        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_vec = &vector[offset..offset + sub_dim];

            let mut best_id = 0u8;
            let mut best_dist = f32::MAX;
            for (cid, centroid) in self.codebooks[s].iter().enumerate() {
                if cid >= 256 {
                    break;
                }
                let dist: f32 = sub_vec
                    .iter()
                    .zip(centroid.iter())
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum();
                if dist < best_dist {
                    best_dist = dist;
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

        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let centroid_id = code[s] as usize;

            if centroid_id < self.codebooks[s].len() {
                let centroid = &self.codebooks[s][centroid_id];
                total_dist += sub_query
                    .iter()
                    .zip(centroid.iter())
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f32>();
            }
        }

        if self.config.metric_code == 1 {
            total_dist.sqrt()
        } else {
            total_dist
        }
    }

    /// 鍐呯Н璺濈鐨勯潪瀵圭О璺濈浼拌锛?dot product锛?    fn asymmetric_distance_ip(&self, query: &[f32], code: &[u8]) -> f32 {
        let num_subspaces = self.config.num_subspaces;
        let sub_dim = self.config.sub_dim();
        let mut total_dot = 0.0f32;

        for s in 0..num_subspaces {
            let offset = s * sub_dim;
            let sub_query = &query[offset..offset + sub_dim];
            let centroid_id = code[s] as usize;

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
                // 鍐呯Н璺濈锛?dot product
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
                // L2 / Cosine锛氬钩鏂硅窛绂?                self.codebooks[s]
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
        // 鍐呯Н鍜?Cosine 涓嶉渶瑕?sqrt锛孡2 闇€瑕?sqrt
        // 杩欓噷缁熶竴涓?sqrt锛孭Q 鎼滅储鍙敤浜庢帓搴忥紝缁濆鍊间笉褰卞搷缁撴灉
        total
    }

    pub fn is_trained(&self) -> bool {
        self.trained
    }
}

// ========================================================================
// K-Means Clustering
// ========================================================================

/// Simple K-Means clustering for PQ subspaces
pub(crate) fn kmeans(data: &[&[f32]], dim: usize, k: usize, max_iters: usize) -> Vec<Vec<f32>> {
    if data.is_empty() {
        return vec![vec![0.0; dim]; k];
    }

    let n = data.len();
    let k = k.min(n);
    let mut centroids: Vec<Vec<f32>> = (0..k).map(|i| data[i % n].to_vec()).collect();
    let mut assignments = vec![0usize; n];

    for _ in 0..max_iters {
        // Assignment step
        for (i, point) in data.iter().enumerate() {
            let mut best_c = 0;
            let mut best_d = f32::MAX;
            for (c, centroid) in centroids.iter().enumerate() {
                let d: f32 = point
                    .iter()
                    .zip(centroid.iter())
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum();
                if d < best_d {
                    best_d = d;
                    best_c = c;
                }
            }
            assignments[i] = best_c;
        }

        // Update step
        let mut sums = vec![vec![0.0f32; dim]; k];
        let mut counts = vec![0usize; k];
        for (i, point) in data.iter().enumerate() {
            let c = assignments[i];
            counts[c] += 1;
            for (j, val) in sums[c].iter_mut().zip(point.iter()) {
                *j += val;
            }
        }
        for c in 0..k {
            if counts[c] > 0 {
                for val in sums[c].iter_mut() {
                    *val /= counts[c] as f32;
                }
                centroids[c] = sums[c].clone();
            }
        }
    }

    while centroids.len() < k {
        centroids.push(vec![0.0; dim]);
    }
    centroids
}
