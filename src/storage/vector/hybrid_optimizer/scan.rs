//! 批量查询共享分区扫描
//!
//! 实现成熟度: [Partial]
//!
//! 多个查询需要扫描相同的分区时，只扫描一次分区数据，
//! 通过矩阵乘法同时计算多个查询与分区内向量的距离。

/// 共享分区扫描结果
#[derive(Debug, Clone)]
pub struct SharedScanResult {
    pub query_id: usize,
    pub vector_id: u64,
    pub distance: f32,
}

/// 共享分区扫描器
pub struct SharedPartitionScan;

impl SharedPartitionScan {
    /// 对一批查询执行共享分区扫描
    ///
    /// `queries` — 查询向量列表
    /// `partition_data` — 每个分区的 (partition_id, vector_ids, vectors_flat) 列表
    /// `query_partitions` — 每个查询需要扫描的分区 ID 列表
    /// `k` — 每个查询返回的 top-k 结果
    pub fn scan(
        queries: &[Vec<f32>],
        partition_data: &[(usize, Vec<u64>, Vec<f32>)],
        query_partitions: &[Vec<usize>],
        k: usize,
    ) -> Vec<Vec<SharedScanResult>> {
        let dim = queries[0].len();
        let num_queries = queries.len();
        let mut all_results: Vec<Vec<SharedScanResult>> = vec![Vec::new(); num_queries];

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
            if ids.is_empty() {
                continue;
            }

            let queries_for_partition: Vec<usize> = (0..num_queries)
                .filter(|&q| query_partitions[q].contains(&partition_id))
                .collect();

            if queries_for_partition.is_empty() {
                continue;
            }

            let _num_vecs = ids.len();
            let q_indices = &queries_for_partition;

            for (vec_idx, &vec_id) in ids.iter().enumerate() {
                let vec_start = vec_idx * dim;
                let vec_data = &vectors[vec_start..vec_start + dim];

                for &q_idx in q_indices {
                    let query = &queries[q_idx];
                    let dist: f32 = query
                        .iter()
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

        for results in &mut all_results {
            results.sort_by(|a, b| {
                a.distance
                    .partial_cmp(&b.distance)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            results.truncate(k);
        }

        // 输出每个查询的共享扫描诊断（读取 query_id 字段）
        for results in &all_results {
            if let Some(first) = results.first() {
                tracing::debug!(
                    query_id = first.query_id,
                    result_count = results.len(),
                    "共享分区扫描完成"
                );
            }
        }

        all_results
    }
}
