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
    /// 编排逻辑（满足铁律 3）：分区收集、距离计算、结果整理分别委托给
    /// `collect_partitions_to_scan` / `compute_partition_distances` /
    /// `finalize_results`，本函数只负责串联流程。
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
        // BugHunt-11 FIX: 空 queries 时 queries[0].len() panic
        if queries.is_empty() {
            return Vec::new();
        }
        let dim = queries[0].len();
        let num_queries = queries.len();
        let mut all_results: Vec<Vec<SharedScanResult>> = vec![Vec::new(); num_queries];

        let partitions_to_scan = Self::collect_partitions_to_scan(query_partitions);

        for &(partition_id, ref ids, ref vectors) in partition_data {
            if !partitions_to_scan.contains(&partition_id) || ids.is_empty() {
                continue;
            }
            let queries_for_partition =
                Self::collect_queries_for_partition(query_partitions, partition_id, num_queries);
            if queries_for_partition.is_empty() {
                continue;
            }
            Self::compute_partition_distances(
                queries,
                &queries_for_partition,
                ids,
                vectors,
                dim,
                &mut all_results,
            );
        }

        Self::finalize_results(&mut all_results, k);
        Self::log_scan_diagnostics(&all_results);
        all_results
    }

    /// 收集所有查询涉及的分区 ID 集合，用于过滤 partition_data 只扫需要的分区
    fn collect_partitions_to_scan(
        query_partitions: &[Vec<usize>],
    ) -> std::collections::HashSet<usize> {
        let mut partitions_to_scan = std::collections::HashSet::new();
        for parts in query_partitions {
            for &p in parts {
                partitions_to_scan.insert(p);
            }
        }
        partitions_to_scan
    }

    /// 收集需要扫描指定分区的查询索引列表
    fn collect_queries_for_partition(
        query_partitions: &[Vec<usize>],
        partition_id: usize,
        num_queries: usize,
    ) -> Vec<usize> {
        (0..num_queries)
            .filter(|&q| query_partitions[q].contains(&partition_id))
            .collect()
    }

    /// 计算一个分区内所有向量与相关查询的距离，结果追加到 all_results 对应查询槽
    fn compute_partition_distances(
        queries: &[Vec<f32>],
        q_indices: &[usize],
        ids: &[u64],
        vectors: &[f32],
        dim: usize,
        all_results: &mut [Vec<SharedScanResult>],
    ) {
        let _num_vecs = ids.len();
        for (vec_idx, &vec_id) in ids.iter().enumerate() {
            let vec_start = vec_idx * dim;
            let vec_end = vec_start + dim;
            // BATCH16-🟡-8: 审计报告指出 vectors 数据不足时静默 break 导致部分向量被忽略。
            // 经源码核验：确实在 vec_end > vectors.len() 时直接 break，无日志无错误。
            // 修复：添加 tracing::warn! 记录数据截断，便于排查数据损坏或配置错误。
            if vec_end > vectors.len() {
                tracing::warn!(
                    vec_idx,
                    vec_end,
                    vectors_len = vectors.len(),
                    dim,
                    "SharedPartitionScan: vectors data insufficient, silently truncated"
                );
                break;
            }
            let vec_data = &vectors[vec_start..vec_end];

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

    /// 对每个查询的结果按距离排序并截断为 top-k
    fn finalize_results(all_results: &mut [Vec<SharedScanResult>], k: usize) {
        for results in all_results {
            results.sort_by(|a, b| {
                a.distance
                    .partial_cmp(&b.distance)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            results.truncate(k);
        }
    }

    /// 输出每个查询的共享扫描诊断日志（读取 query_id 字段）
    fn log_scan_diagnostics(all_results: &[Vec<SharedScanResult>]) {
        for results in all_results {
            if let Some(first) = results.first() {
                tracing::debug!(
                    query_id = first.query_id,
                    result_count = results.len(),
                    "shared partition scan completed"
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
