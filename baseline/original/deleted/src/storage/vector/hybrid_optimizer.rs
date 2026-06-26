// ========================================================================
// HybridSearchOptimizer 鈥?娣峰悎鎼滅储鏌ヨ浼樺寲鍣?//
// 璁烘枃: MicroNN (SIGMOD 2025, Apple)
//       "An On-device Disk-resident Updatable Vector Database"
//
// 鏍稿績鎬濇兂:
//   鏍规嵁鍏冩暟鎹繃婊ょ殑閫夋嫨鎬э紙selectivity锛夎嚜鍔ㄩ€夋嫨鏈€浼樻墽琛岀瓥鐣ワ細
//   - 楂橀€夋嫨鎬э紙澶ч儴鍒嗚杩囨护锛夆啋 pre-filter锛氬厛杩囨护鍐嶆悳绱?//   - 浣庨€夋嫨鎬э紙寰堝皯琚繃婊わ級鈫?post-filter锛氬厛鎼滅储鍐嶈繃婊?//   - 涓棿鍦板甫 鈫?FAVOR锛堟悳绱腑瀹炴椂鍓灊锛?//
// 鎬ц兘褰卞搷:
//   楂橀€夋嫨鎬у満鏅細pre-filter 鍑忓皯鎼滅储绌洪棿 10-100x
//   浣庨€夋嫨鎬у満鏅細post-filter 閬垮厤涓嶅繀瑕佺殑杩囨护寮€閿€
//   骞冲潎鎻愬崌 30%+ 娣峰悎鎼滅储寤惰繜锛圡icroNN 璁烘枃鏁版嵁锛?// ========================================================================

use std::collections::HashMap;

/// 娣峰悎鎼滅储鎵ц绛栫暐
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HybridStrategy {
    /// 鍏堣繃婊ゅ啀鎼滅储锛堥珮閫夋嫨鎬э細澶ч儴鍒嗗悜閲忎細琚繃婊ゆ帀锛?    PreFilter,
    /// 鍏堟悳绱㈠啀杩囨护锛堜綆閫夋嫨鎬э細寰堝皯鍚戦噺浼氳杩囨护鎺夛級
    PostFilter,
    /// 鎼滅储涓疄鏃跺壀鏋濓紙涓瓑閫夋嫨鎬э細FAVOR 绛栫暐锛?    MidFilter,
}

/// 杩囨护閫夋嫨鎬х粺璁?#[derive(Debug, Clone)]
pub struct FilterStats {
    /// 杩囨护鏉′欢鐨勫懡涓巼锛?.0 ~ 1.0锛?    pub selectivity: f32,
    /// 鏍锋湰鏁伴噺
    pub sample_count: usize,
}

/// 娣峰悎鎼滅储浼樺寲鍣?#[derive(Debug, Clone)]
pub struct HybridSearchOptimizer {
    /// 杩囨护鏉′欢鐨勯€夋嫨鎬х紦瀛?    /// key = 杩囨护鏉′欢鐨勬寚绾癸紙瀛楁鍚?鍊肩粍鍚堬級
    selectivity_cache: HashMap<u64, FilterStats>,
    /// 閫夋嫨鎬ч槇鍊硷細楂樹簬姝ゅ€肩敤 pre-filter
    pre_filter_threshold: f32,
    /// 閫夋嫨鎬ч槇鍊硷細浣庝簬姝ゅ€肩敤 post-filter
    post_filter_threshold: f32,
    /// 鎬讳紭鍖栨鏁?    total_optimizations: u64,
    /// 鍚勭瓥鐣ヤ娇鐢ㄦ鏁?    strategy_counts: [u64; 3], // [PreFilter, PostFilter, MidFilter]
}

impl Default for HybridSearchOptimizer {
    fn default() -> Self {
        Self {
            selectivity_cache: HashMap::new(),
            // 杩囨护鎺?70%+ 鐨勫悜閲?鈫?pre-filter
            pre_filter_threshold: 0.7,
            // 杩囨护鎺?30%- 鐨勫悜閲?鈫?post-filter
            post_filter_threshold: 0.3,
            total_optimizations: 0,
            strategy_counts: [0, 0, 0],
        }
    }
}

impl HybridSearchOptimizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// 鏍规嵁杩囨护閫夋嫨鎬ч€夋嫨鎵ц绛栫暐
    ///
    /// `filter_fingerprint` 鈥?杩囨护鏉′欢鐨勫搱甯屾寚绾?    /// `estimated_selectivity` 鈥?浼扮畻鐨勯€夋嫨鎬э紙濡傛灉宸茬煡锛?    /// `total_vectors` 鈥?鎬诲悜閲忔暟
    pub fn choose_strategy(
        &mut self,
        filter_fingerprint: u64,
        estimated_selectivity: Option<f32>,
        total_vectors: usize,
    ) -> HybridStrategy {
        self.total_optimizations += 1;

        let selectivity = if let Some(sel) = estimated_selectivity {
            sel
        } else if let Some(stats) = self.selectivity_cache.get(&filter_fingerprint) {
            stats.selectivity
        } else {
            // 鏈煡閫夋嫨鎬э紝榛樿鐢?FAVOR锛堜腑闂寸瓥鐣ワ級
            self.strategy_counts[2] += 1;
            return HybridStrategy::MidFilter;
        };

        // 灏忔暟鎹泦涓嶅€煎緱 pre-filter锛堟悳绱㈡湰韬蹇級
        if total_vectors < 1000 {
            self.strategy_counts[1] += 1;
            return HybridStrategy::PostFilter;
        }

        let strategy = if selectivity >= self.pre_filter_threshold {
            HybridStrategy::PreFilter
        } else if selectivity <= self.post_filter_threshold {
            HybridStrategy::PostFilter
        } else {
            HybridStrategy::MidFilter
        };

        match strategy {
            HybridStrategy::PreFilter => self.strategy_counts[0] += 1,
            HybridStrategy::PostFilter => self.strategy_counts[1] += 1,
            HybridStrategy::MidFilter => self.strategy_counts[2] += 1,
        }

        strategy
    }

    /// 璁板綍杩囨护缁撴灉锛堟洿鏂伴€夋嫨鎬х粺璁★級
    ///
    /// 鍦ㄦ悳绱㈠畬鎴愬悗璋冪敤锛岀敤浜庡涔犲拰鏇存柊閫夋嫨鎬т及璁?    pub fn record_filter_result(
        &mut self,
        filter_fingerprint: u64,
        total_candidates: usize,
        passed_count: usize,
    ) {
        if total_candidates == 0 { return; }

        let selectivity = 1.0 - (passed_count as f32 / total_candidates as f32);
        let new_stats = FilterStats {
            selectivity,
            sample_count: total_candidates,
        };

        self.selectivity_cache.insert(filter_fingerprint, new_stats);
    }

    /// 瀵瑰厓鏁版嵁鍋氱畝鍗曡繃婊ゆ寚绾癸紙瀛楁鍊煎搱甯岋級
    pub fn fingerprint_filter(fields: &[( &str, &[u8] )]) -> u64 {
        let mut hash: u64 = 14695981039346656037; // FNV-1a offset
        for (field, value) in fields {
            for &b in field.as_bytes() {
                hash ^= b as u64;
                hash = hash.wrapping_mul(1099511628211);
            }
            for &b in *value {
                hash ^= b as u64;
                hash = hash.wrapping_mul(1099511628211);
            }
        }
        hash
    }

    /// 鑾峰彇浼樺寲鍣ㄧ粺璁?    pub fn stats(&self) -> HybridOptimizerStats {
        HybridOptimizerStats {
            total_optimizations: self.total_optimizations,
            pre_filter_count: self.strategy_counts[0],
            post_filter_count: self.strategy_counts[1],
            mid_filter_count: self.strategy_counts[2],
            cached_filters: self.selectivity_cache.len(),
        }
    }
}

/// 浼樺寲鍣ㄧ粺璁?#[derive(Debug, Clone)]
pub struct HybridOptimizerStats {
    pub total_optimizations: u64,
    pub pre_filter_count: u64,
    pub post_filter_count: u64,
    pub mid_filter_count: u64,
    pub cached_filters: usize,
}

// ========================================================================
// BalancedPartition 鈥?骞宠　鍒嗗尯鍒嗛厤
//
// 璁烘枃: MicroNN (SIGMOD 2025, Apple)
//
// 鏍稿績鎬濇兂:
//   鏍囧噯 k-means 鍙兘浜х敓涓嶅潎鍖€鐨勫垎鍖猴紙鏌愪簺鍒嗗尯鐗瑰埆澶э紝鏌愪簺鐗瑰埆灏忥級
//   鍔犲叆骞宠　绾︽潫鍚庯紝姣忎釜鍒嗗尯鐨勫悜閲忔暟鐩歌繎锛岄伩鍏嶇儹鐐瑰垎鍖?// ========================================================================

/// 骞宠　鍒嗗尯鍒嗛厤鍣?pub struct BalancedPartition;

impl BalancedPartition {
    /// 灏嗗悜閲忓垎閰嶅埌鍒嗗尯锛屼繚璇佹瘡涓垎鍖哄ぇ灏忕浉杩?    ///
    /// `assignments` 鈥?(vector_id, distances_to_centroids) 鍒楄〃
    /// `num_partitions` 鈥?鐩爣鍒嗗尯鏁?    /// `max_per_partition` 鈥?姣忎釜鍒嗗尯鏈€澶у悜閲忔暟
    ///
    /// 杩斿洖 (vector_id, partition_id) 鍒楄〃
    pub fn assign(
        assignments: &[(u64, Vec<f32>)],
        num_partitions: usize,
        max_per_partition: usize,
    ) -> Vec<(u64, usize)> {
        let target = if max_per_partition > 0 {
            max_per_partition
        } else {
            (assignments.len() + num_partitions - 1) / num_partitions
        };

        let mut partition_counts = vec![0usize; num_partitions];
        let mut results = Vec::with_capacity(assignments.len());

        // 鎸夊埌鏈€杩戜腑蹇冪殑璺濈鎺掑簭锛堣繙鐨勫厛鍒嗛厤锛岃繎鐨勬洿鏈夊脊鎬э級
        let mut sorted: Vec<_> = assignments.iter().enumerate().collect();
        sorted.sort_by(|a, b| {
            let min_a = a.1 .1.iter().fold(f32::INFINITY, |m, &d| m.min(d));
            let min_b = b.1 .1.iter().fold(f32::INFINITY, |m, &d| m.min(d));
            min_a.partial_cmp(&min_b).unwrap_or(std::cmp::Ordering::Equal)
        });

        for (orig_idx, (id, distances)) in sorted {
            // 鎵惧埌鏈€杩戠殑涓旀湭婊＄殑鍒嗗尯
            let mut candidates: Vec<(usize, f32)> = distances.iter()
                .enumerate()
                .map(|(p, &d)| (p, d))
                .collect();
            candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

            let mut assigned = false;
            for (partition, _dist) in candidates {
                if partition_counts[partition] < target {
                    partition_counts[partition] += 1;
                    results.push((assignments[orig_idx].0, partition));
                    assigned = true;
                    break;
                }
            }

            // 鎵€鏈夊垎鍖洪兘婊′簡锛屽垎鍒版渶涓嶆弧鐨?            if !assigned {
                if let Some(min_part) = partition_counts.iter()
                    .enumerate()
                    .min_by_key(|(_, &c)| c)
                    .map(|(i, _)| i)
                {
                    partition_counts[min_part] += 1;
                    results.push((assignments[orig_idx].0, min_part));
                }
            }
        }

        results
    }
}

// ========================================================================
// SharedPartitionScan 鈥?鎵归噺鏌ヨ鍏变韩鍒嗗尯鎵弿
//
// 璁烘枃: MicroNN (SIGMOD 2025, Apple)
//
// 鏍稿績鎬濇兂:
//   澶氫釜鏌ヨ闇€瑕佹壂鎻忕浉鍚岀殑鍒嗗尯鏃讹紝鍙壂鎻忎竴娆″垎鍖烘暟鎹紝
//   閫氳繃鐭╅樀涔樻硶鍚屾椂璁＄畻澶氫釜鏌ヨ涓庡垎鍖哄唴鍚戦噺鐨勮窛绂汇€?//   鍑忓皯閲嶅 I/O锛屾彁鍗囨壒閲?RAG 鍦烘櫙鍚炲悙銆?// ========================================================================

/// 鍏变韩鍒嗗尯鎵弿缁撴灉
#[derive(Debug, Clone)]
pub struct SharedScanResult {
    pub query_id: usize,
    pub vector_id: u64,
    pub distance: f32,
}

/// 鍏变韩鍒嗗尯鎵弿鍣?pub struct SharedPartitionScan;

impl SharedPartitionScan {
    /// 瀵逛竴鎵规煡璇㈡墽琛屽叡浜垎鍖烘壂鎻?    ///
    /// `queries` 鈥?鏌ヨ鍚戦噺鍒楄〃
    /// `partition_data` 鈥?姣忎釜鍒嗗尯鐨?(partition_id, vector_ids, vectors_flat) 鍒楄〃
    /// `query_partitions` 鈥?姣忎釜鏌ヨ闇€瑕佹壂鎻忕殑鍒嗗尯 ID 鍒楄〃
    /// `k` 鈥?姣忎釜鏌ヨ杩斿洖鐨?top-k 缁撴灉
    pub fn scan(
        queries: &[Vec<f32>],
        partition_data: &[(usize, Vec<u64>, Vec<f32>)],
        query_partitions: &[Vec<usize>],
        k: usize,
    ) -> Vec<Vec<SharedScanResult>> {
        let dim = queries[0].len();
        let num_queries = queries.len();
        let mut all_results: Vec<Vec<SharedScanResult>> = vec![Vec::new(); num_queries];

        // 鎵惧嚭闇€瑕佹壂鎻忕殑鍒嗗尯闆嗗悎
        let mut partitions_to_scan = std::collections::HashSet::new();
        for parts in query_partitions {
            for &p in parts {
                partitions_to_scan.insert(p);
            }
        }

        for &(partition_id, ref ids, ref vectors) in partition_data {
            if !partitions_to_scan.contains(&partition_id) {
                continue;
            }
            if ids.is_empty() { continue; }

            // 鎵惧嚭闇€瑕佹壂鎻忚繖涓垎鍖虹殑鏌ヨ
            let queries_for_partition: Vec<usize> = (0..num_queries)
                .filter(|&q| query_partitions[q].contains(&partition_id))
                .collect();

            if queries_for_partition.is_empty() { continue; }

            // 鐭╅樀涔樻硶锛氬涓煡璇?脳 鍒嗗尯鍐呭悜閲?            // Q: num_queries_for_partition 脳 dim
            // V: num_vectors 脳 dim (杞疆鍚?dim 脳 num_vectors)
            // result: num_queries_for_partition 脳 num_vectors
            let num_vecs = ids.len();
            let q_indices = &queries_for_partition;

            for (vec_idx, &vec_id) in ids.iter().enumerate() {
                let vec_start = vec_idx * dim;
                let vec_data = &vectors[vec_start..vec_start + dim];

                for &q_idx in q_indices {
                    let query = &queries[q_idx];
                    let dist: f32 = query.iter()
                        .zip(vec_data.iter())
                        .map(|(q, v)| (q - v) * (q - v))
                        .sum();

                    all_results[q_idx].push(SharedScanResult {
                        query_id: q_idx,
                        vector_id: vec_id,
                        distance: dist.sqrt(),
                    });
                }
            }
        }

        // 鎺掑簭鎴柇 top-k
        for results in &mut all_results {
            results.sort_by(|a, b| a.distance.partial_cmp(&b.distance).unwrap_or(std::cmp::Ordering::Equal));
            results.truncate(k);
        }

        all_results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hybrid_optimizer_strategy() {
        let mut opt = HybridSearchOptimizer::new();

        // 楂橀€夋嫨鎬э紙杩囨护鎺?80%锛?        let s = opt.choose_strategy(123, Some(0.8), 10000);
        assert_eq!(s, HybridStrategy::PreFilter);

        // 浣庨€夋嫨鎬э紙杩囨护鎺?10%锛?        let s = opt.choose_strategy(456, Some(0.1), 10000);
        assert_eq!(s, HybridStrategy::PostFilter);

        // 涓瓑閫夋嫨鎬?        let s = opt.choose_strategy(789, Some(0.5), 10000);
        assert_eq!(s, HybridStrategy::MidFilter);

        // 灏忔暟鎹泦 鈫?鎬绘槸 post-filter
        let s = opt.choose_strategy(123, Some(0.9), 500);
        assert_eq!(s, HybridStrategy::PostFilter);
    }

    #[test]
    fn test_balanced_partition() {
        let assignments: Vec<(u64, Vec<f32>)> = (0..100)
            .map(|i| (i, vec![i as f32 * 0.1, 10.0 - i as f32 * 0.1]))
            .collect();

        let result = BalancedPartition::assign(&assignments, 5, 25);

        assert_eq!(result.len(), 100);
        // 姣忎釜鍒嗗尯涓嶈秴杩?25
        let mut counts = vec![0usize; 5];
        for (_, p) in &result {
            counts[*p] += 1;
        }
        for &c in &counts {
            assert!(c <= 25, "鍒嗗尯杩囧ぇ: {}", c);
        }
    }

    #[test]
    fn test_shared_partition_scan() {
        let queries = vec![
            vec![1.0, 0.0],
            vec![0.0, 1.0],
        ];

        // 鍒嗗尯 0锛? 涓悜閲?        let partition_data = vec![
            (0, vec![1u64, 2], vec![1.0, 0.0, 0.0, 1.0]),
            (1, vec![3u64], vec![0.5, 0.5]),
        ];

        let query_partitions = vec![
            vec![0, 1], // 鏌ヨ 0 鎵弿鍒嗗尯 0 鍜?1
            vec![0],    // 鏌ヨ 1 鍙壂鎻忓垎鍖?0
        ];

        let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 2);

        assert_eq!(results.len(), 2);
        assert!(results[0].len() <= 2);
        assert!(results[1].len() <= 2);
    }
}
