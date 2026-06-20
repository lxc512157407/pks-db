// ========================================================================
// PDX: Partition Dimensions Across 鈥?鍚戦噺鍒楀紡瀛樺偍甯冨眬
//
// 璁烘枃: PDX: A Data Layout for Vector Similarity Search (SIGMOD 2025)
// 浣滆€? Leonardo Kuffo, Elena Krippner, Peter Boncz (CWI Amsterdam)
//
// 鏍稿績鎬濇兂:
//   灏嗗悜閲忔寜缁村害鍨傜洿瀛樺偍锛堢被浼?PAX 鍒楀瓨锛夛紝鑰岄潪浼犵粺鐨勬按骞冲瓨鍌ㄣ€?//   姣忎釜 block 瀛樺偍澶氫釜鍚戦噺鐨勫悓涓€缁村害锛屽疄鐜帮細
//   1. 缁村害鍓灊璺濈璁＄畻锛圓DSampling/BSA/BOND锛?//   2. 澶氬悜閲忓悓鏃惰绠楋紙SIMD 鑷姩鍚戦噺鍖栵級
//   3. 缂撳瓨鍙嬪ソ鐨勫唴瀛樿闂ā寮?//
// 鎬ц兘鎻愬崌:
//   - 姣?SIMD 浼樺寲姘村钩甯冨眬骞冲潎蹇?40%
//   - 涓?ADSampling/BSA 缁村害鍓灊缁撳悎锛?-7x 鍔犻€?//   - PDX-BOND 绮剧‘鎼滅储姣?USearch/Milvus/FAISS 蹇?2.5-4.0x
// ========================================================================

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// PDX Block 鈥?涓€涓淮搴﹀瀭鐩村瓨鍌ㄥ潡
///
/// 瀛樺偍鏂瑰紡: [d0_v0, d0_v1, ..., d0_vN, d1_v0, d1_v1, ..., d1_vN, ...]
/// 鑰岄潪浼犵粺: [v0_d0, v0_d1, ..., v0_dD, v1_d0, v1_d1, ..., v1_dD, ...]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdxBlock {
    /// 鍚戦噺鏁伴噺
    pub num_vectors: usize,
    /// 缁村害鏁?    pub dimensions: usize,
    /// 鍒楀紡鏁版嵁: dimensions 脳 num_vectors (鎸夌淮搴﹁繛缁瓨鍌?
    /// data[d * num_vectors + v] = 绗?d 缁寸殑绗?v 涓悜閲忓€?    pub data: Vec<f32>,
    /// 鍚戦噺 ID 鍒楄〃
    pub ids: Vec<u64>,
}

impl PdxBlock {
    pub fn new(num_vectors: usize, dimensions: usize) -> Self {
        Self {
            num_vectors,
            dimensions,
            data: vec![0.0f32; dimensions * num_vectors],
            ids: Vec::with_capacity(num_vectors),
        }
    }

    /// 浠庢按骞冲悜閲忔暟缁勬瀯寤?PDX Block
    pub fn from_vectors(vectors: &[(u64, Vec<f32>)]) -> Self {
        if vectors.is_empty() {
            return Self::new(0, 0);
        }
        let n = vectors.len();
        let d = vectors[0].1.len();
        let mut block = Self::new(n, d);
        block.ids = vectors.iter().map(|(id, _)| *id).collect();

        // 杞疆锛氭按骞?鈫?鍨傜洿
        for (v_idx, (_, vec)) in vectors.iter().enumerate() {
            for d_idx in 0..d {
                block.data[d_idx * n + v_idx] = vec[d_idx];
            }
        }
        block
    }

    /// 鑾峰彇绗?v 涓悜閲忕殑绗?d 缁村€?    #[inline]
    pub fn get(&self, d: usize, v: usize) -> f32 {
        self.data[d * self.num_vectors + v]
    }

    /// 鑾峰彇绗?d 缁寸殑鎵€鏈夊€硷紙杩炵画鍐呭瓨鍒囩墖锛孲IMD 鍙嬪ソ锛?    #[inline]
    pub fn dimension_slice(&self, d: usize) -> &[f32] {
        let start = d * self.num_vectors;
        &self.data[start..start + self.num_vectors]
    }
}

/// PDX 璺濈璁＄畻缁撴灉
#[derive(Debug, Clone)]
pub struct PdxDistanceResult {
    pub id: u64,
    pub distance: f32,
}

/// PDX 鍚戦噺瀛樺偍 鈥?鍒楀紡鍚戦噺鎼滅储
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdxStore {
    /// 鏁版嵁鍧楀垪琛?    blocks: Vec<PdxBlock>,
    /// 缁村害鏁?    dimensions: usize,
    /// 鎬诲悜閲忔暟
    total_vectors: usize,
    /// BOND 缁村害鎺掑簭锛氭寜鏂瑰樊闄嶅簭锛堥珮鏂瑰樊缁村害浼樺厛璁＄畻锛?    dimension_order: Vec<usize>,
    /// 姣忎釜缁村害鐨勬柟宸紙鐢ㄤ簬鎺掑簭鍜屽壀鏋濓級
    dimension_variance: Vec<f32>,
}

impl PdxStore {
    pub fn new(dimensions: usize) -> Self {
        Self {
            blocks: Vec::new(),
            dimensions,
            total_vectors: 0,
            dimension_order: (0..dimensions).collect(),
            dimension_variance: vec![0.0; dimensions],
        }
    }

    /// 鎵归噺鎻掑叆鍚戦噺鍒?PDX Block
    pub fn insert_batch(&mut self, vectors: &[(u64, Vec<f32>)]) {
        if vectors.is_empty() { return; }
        let block = PdxBlock::from_vectors(vectors);
        self.total_vectors += vectors.len();
        self.blocks.push(block);
        self.update_dimension_stats();
    }

    /// 鏇存柊缁村害缁熻淇℃伅锛堟柟宸?+ 鎺掑簭锛?    fn update_dimension_stats(&mut self) {
        if self.blocks.is_empty() { return; }

        // 璁＄畻姣忎釜缁村害鐨勬柟宸?        let mut sums = vec![0.0f64; self.dimensions];
        let mut sum_squares = vec![0.0f64; self.dimensions];
        let mut count = 0usize;

        for block in &self.blocks {
            for d in 0..self.dimensions {
                let slice = block.dimension_slice(d);
                for &v in slice {
                    sums[d] += v as f64;
                    sum_squares[d] += (v * v) as f64;
                }
            }
            count += block.num_vectors;
        }

        if count > 0 {
            for d in 0..self.dimensions {
                let mean = sums[d] / count as f64;
                let variance = sum_squares[d] / count as f64 - mean * mean;
                self.dimension_variance[d] = variance.max(0.0) as f32;
            }
        }

        // 鎸夋柟宸檷搴忔帓搴忥紙PDX-BOND锛氶珮鏂瑰樊缁村害浼樺厛锛?        let mut order: Vec<(usize, f32)> = self.dimension_variance.iter()
            .enumerate()
            .map(|(i, &v)| (i, v))
            .collect();
        order.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
        self.dimension_order = order.iter().map(|(i, _)| *i).collect();
    }

    /// PDX-BOND 绮剧‘璺濈鎼滅储锛堢淮搴﹀壀鏋濅紭鍖栵級
    ///
    /// 绠楁硶:
    ///   1. 鎸夋柟宸檷搴忛€愮淮搴﹁绠楅儴鍒嗚窛绂?    ///   2. 缁存姢 top-K 鍊欓€夐泦鍜屽綋鍓嶇 K 澶ц窛绂婚槇鍊?    ///   3. 濡傛灉閮ㄥ垎璺濈宸茶秴杩囬槇鍊硷紝鎻愬墠鍓灊
    ///   4. 閫愮淮搴︾疮绉紝澶ч儴鍒嗗悜閲忓彧闇€璁＄畻灏戦噺缁村害鍗冲彲鍓灊
    pub fn search(&self, query: &[f32], k: usize) -> Vec<PdxDistanceResult> {
        if self.blocks.is_empty() || query.len() != self.dimensions {
            return vec![];
        }

        let mut candidates: Vec<(u64, f32)> = Vec::new(); // (id, 绱Н璺濈)
        let threshold = f32::INFINITY;

        // 鍏堟敹闆嗘墍鏈夊悜閲?ID
        for block in &self.blocks {
            for &id in &block.ids {
                candidates.push((id, 0.0));
            }
        }

        // 閫愮淮搴﹁绠楋紙鎸夋柟宸檷搴忥紝PDX-BOND 浼樺寲锛?        let mut pruned = vec![false; candidates.len()];

        for &d in &self.dimension_order {
            let q_d = query[d];
            let mut active_count = 0;

            for block in &self.blocks {
                let dim_slice = block.dimension_slice(d);

                for v_idx in 0..block.num_vectors {
                    let global_idx = active_count + v_idx;
                    if pruned[global_idx] { continue; }

                    let diff = dim_slice[v_idx] - q_d;
                    candidates[global_idx].1 += diff * diff;
                }
                active_count += block.num_vectors;
            }

            // 鍓灊妫€鏌ワ細鎵惧埌褰撳墠绗?k 灏忕殑璺濈浣滀负闃堝€?            if candidates.len() > k * 2 {
                let mut distances: Vec<f32> = candidates.iter()
                    .enumerate()
                    .filter(|(i, _)| !pruned[*i])
                    .map(|(_, (_, dist))| *dist)
                    .collect();
                distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));

                if distances.len() >= k {
                    let threshold = distances[k - 1];

                    // 鍓灊锛氶儴鍒嗚窛绂诲凡瓒呰繃闃堝€肩殑鍚戦噺
                    for (i, (_, dist)) in candidates.iter_mut().enumerate() {
                        if !pruned[i] && *dist > threshold * 1.5 {
                            pruned[i] = true;
                        }
                    }
                }
            }
        }

        // 鎺掑簭杩斿洖 top-k
        let mut results: Vec<PdxDistanceResult> = candidates.into_iter()
            .filter(|(id, _)| *id > 0 || true) // 淇濈暀鎵€鏈?            .map(|(id, dist)| PdxDistanceResult { id, distance: dist.sqrt() })
            .collect();
        results.sort_by(|a, b| a.distance.partial_cmp(&b.distance).unwrap_or(Ordering::Equal));
        results.truncate(k);
        results
    }

    /// PDX 缁村害鍓灊杩戜技鎼滅储锛圓DSampling 椋庢牸锛?    ///
    /// 鍙绠楀墠 `sample_dims` 涓珮鏂瑰樊缁村害锛屽揩閫熻繎浼?    pub fn search_approx(&self, query: &[f32], k: usize, sample_dims: usize) -> Vec<PdxDistanceResult> {
        if self.blocks.is_empty() || query.len() != self.dimensions {
            return vec![];
        }

        let dims_to_use = sample_dims.min(self.dimensions);
        let mut candidates: Vec<(u64, f32)> = Vec::new();

        for block in &self.blocks {
            // 涓烘瘡涓悜閲忓垵濮嬪寲绱Н璺濈
            let mut distances = vec![0.0f32; block.num_vectors];

            // 鍙绠楀墠 dims_to_use 涓珮鏂瑰樊缁村害
            for (order_idx, &d) in self.dimension_order.iter().enumerate() {
                if order_idx >= dims_to_use { break; }
                let q_d = query[d];
                let dim_slice = block.dimension_slice(d);

                for v_idx in 0..block.num_vectors {
                    let diff = dim_slice[v_idx] - q_d;
                    distances[v_idx] += diff * diff;
                }
            }

            // 灏嗛儴鍒嗚窛绂荤缉鏀惧埌瀹屾暣璺濈鐨勪及璁″€?            let scale = self.dimensions as f32 / dims_to_use as f32;
            for (v_idx, &id) in block.ids.iter().enumerate() {
                candidates.push((id, (distances[v_idx] * scale).sqrt()));
            }
        }

        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));
        candidates.truncate(k);
        candidates.into_iter()
            .map(|(id, distance)| PdxDistanceResult { id, distance })
            .collect()
    }

    /// 鑾峰彇瀛樺偍缁熻淇℃伅
    pub fn stats(&self) -> PdxStats {
        let block_count = self.blocks.len();
        let avg_block_size = if block_count > 0 {
            self.blocks.iter().map(|b| b.num_vectors).sum::<usize>() as f64 / block_count as f64
        } else { 0.0 };

        PdxStats {
            total_vectors: self.total_vectors,
            dimensions: self.dimensions,
            block_count,
            avg_block_size,
            top_variance_dims: self.dimension_order.iter().take(5).copied().collect(),
        }
    }

    pub fn len(&self) -> usize { self.total_vectors }
    pub fn is_empty(&self) -> bool { self.total_vectors == 0 }
}

/// PDX 瀛樺偍缁熻
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdxStats {
    pub total_vectors: usize,
    pub dimensions: usize,
    pub block_count: usize,
    pub avg_block_size: f64,
    /// 鏂瑰樊鏈€楂樼殑鍓?5 涓淮搴︾储寮?    pub top_variance_dims: Vec<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pdx_block_from_vectors() {
        let vectors = vec![
            (1u64, vec![1.0, 2.0, 3.0]),
            (2u64, vec![4.0, 5.0, 6.0]),
            (3u64, vec![7.0, 8.0, 9.0]),
        ];
        let block = PdxBlock::from_vectors(&vectors);

        assert_eq!(block.num_vectors, 3);
        assert_eq!(block.dimensions, 3);
        // 缁村害 0: [1.0, 4.0, 7.0]
        assert_eq!(block.dimension_slice(0), &[1.0, 4.0, 7.0]);
        // 缁村害 1: [2.0, 5.0, 8.0]
        assert_eq!(block.dimension_slice(1), &[2.0, 5.0, 8.0]);
        // 缁村害 2: [3.0, 6.0, 9.0]
        assert_eq!(block.dimension_slice(2), &[3.0, 6.0, 9.0]);
    }

    #[test]
    fn test_pdx_search_exact() {
        let mut store = PdxStore::new(3);

        let vectors: Vec<(u64, Vec<f32>)> = (0..100).map(|i| {
            let base = i as f32 * 0.1;
            (i, vec![base, base + 1.0, base + 2.0])
        }).collect();
        store.insert_batch(&vectors);

        let query = vec![5.0, 6.0, 7.0]; // 鏈€鎺ヨ繎 i=50
        let results = store.search(&query, 5);

        assert_eq!(results.len(), 5);
        // 绗竴涓粨鏋滃簲璇ユ渶鎺ヨ繎 i=50
        assert!(results[0].distance < 0.5);
    }

    #[test]
    fn test_pdx_search_approx() {
        let mut store = PdxStore::new(128);

        let vectors: Vec<(u64, Vec<f32>)> = (0..1000).map(|i| {
            (i, (0..128).map(|d| (i as f32 * 0.01 + d as f32 * 0.001).sin()).collect())
        }).collect();
        store.insert_batch(&vectors);

        let query: Vec<f32> = (0..128).map(|d| (5.0 + d as f32 * 0.001).sin()).collect();

        let exact = store.search(&query, 10);
        let approx = store.search_approx(&query, 10, 32);

        // 杩戜技鎼滅储搴旇繑鍥炵粨鏋?        assert_eq!(approx.len(), 10);
        // 鍓?3 涓簲璇ュ拰绮剧‘鎼滅储楂樺害閲嶅彔
        let exact_ids: std::collections::HashSet<u64> = exact.iter().take(5).map(|r| r.id).collect();
        let approx_ids: std::collections::HashSet<u64> = approx.iter().take(5).map(|r| r.id).collect();
        let overlap = exact_ids.intersection(&approx_ids).count();
        assert!(overlap >= 2, "鑷冲皯搴旀湁 2 涓噸鍙狅紝瀹為檯 {}", overlap);
    }
}
