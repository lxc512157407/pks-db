//! hybrid_optimizer::scan SharedPartitionScan 单元测试（铁律 16：src/ 内嵌）。
//!
//! 覆盖 SharedPartitionScan::scan（纯函数：共享分区扫描 + top-k）。
//! 含 BugHunt-11 修复回归（空 queries + vectors 不足 OOB 防护）。此前零覆盖。

use super::SharedPartitionScan;

// ===== BugHunt-11 边界 =====

/// 空 queries 返回空（不 panic 在 queries[0].len()）。
#[test]
fn scan_empty_queries_returns_empty() {
    let results = SharedPartitionScan::scan(&[], &[], &[], 5);

    assert!(results.is_empty(), "空 queries 应返回空");
}

/// vectors_flat 数据不足（声明 2 向量但只提供 1）不 panic，截断处理。
#[test]
fn scan_vectors_shortage_does_not_panic() {
    // queries 1 个 2 维
    let queries = vec![vec![1.0, 0.0]];
    // partition 0 声明 ids [1,2] 但 vectors_flat 只有 1 个向量（2 元素）
    let partition_data = vec![(0, vec![1, 2], vec![1.0, 0.0])];
    let query_partitions = vec![vec![0]];

    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 5);

    assert_eq!(results.len(), 1, "应返回 1 个查询的结果");
    assert_eq!(results[0].len(), 1, "数据不足应只处理 1 个向量");
    assert_eq!(results[0][0].vector_id, 1);
}

// ===== 正常路径 =====

/// 单查询返回最近邻（按欧氏距离排序）。
#[test]
fn scan_single_query_returns_nearest_first() {
    let queries = vec![vec![1.0, 0.0]];
    // vec1=[1,0] 距离 0，vec2=[5,0] 距离 4
    let partition_data = vec![(0, vec![1, 2], vec![1.0, 0.0, 5.0, 0.0])];
    let query_partitions = vec![vec![0]];

    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 2);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].len(), 2);
    assert_eq!(results[0][0].vector_id, 1, "最近邻 vec_id=1 应排第一");
    assert_eq!(results[0][1].vector_id, 2);
    assert!(
        results[0][0].distance < results[0][1].distance,
        "结果应按距离升序"
    );
}

/// top-k 截断：k=1 时只返回最近 1 个。
#[test]
fn scan_top_k_truncates_results() {
    let queries = vec![vec![0.0]];
    let partition_data = vec![(0, vec![1, 2, 3], vec![5.0, 1.0, 9.0])];
    let query_partitions = vec![vec![0]];

    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 1);

    assert_eq!(results[0].len(), 1, "k=1 应只返回 1 个");
    assert_eq!(results[0][0].vector_id, 2, "vec2 距离 1 最近");
}

/// 多查询共享分区：每个查询独立返回各自结果。
#[test]
fn scan_multi_query_shared_partition() {
    let queries = vec![vec![1.0], vec![9.0]];
    // vec1=[1] vec2=[9]
    let partition_data = vec![(0, vec![1, 2], vec![1.0, 9.0])];
    let query_partitions = vec![vec![0], vec![0]]; // 两查询都扫 partition 0

    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 2);

    assert_eq!(results.len(), 2, "应返回 2 个查询的结果");
    // query 0 [1.0] 最近 vec1=[1]
    assert_eq!(results[0][0].vector_id, 1);
    // query 1 [9.0] 最近 vec2=[9]
    assert_eq!(results[1][0].vector_id, 2);
}

/// 查询不涉及某分区时，该分区被跳过。
#[test]
fn scan_skips_partitions_not_in_query_set() {
    let queries = vec![vec![0.0]];
    // partition 0 和 1，但 query 只扫 partition 1
    let partition_data = vec![
        (0, vec![1], vec![1.0]),
        (1, vec![2], vec![2.0]),
    ];
    let query_partitions = vec![vec![1]]; // 只扫 partition 1

    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 5);

    assert_eq!(results[0].len(), 1);
    assert_eq!(results[0][0].vector_id, 2, "只应返回 partition 1 的 vec2");
}

/// 分区 ids 为空时跳过该分区。
#[test]
fn scan_skips_partition_with_empty_ids() {
    let queries = vec![vec![0.0]];
    let partition_data = vec![
        (0, vec![], vec![]), // 空 ids
        (1, vec![5], vec![3.0]),
    ];
    let query_partitions = vec![vec![0, 1]];

    let results = SharedPartitionScan::scan(&queries, &partition_data, &query_partitions, 5);

    assert_eq!(results[0].len(), 1, "空 ids 分区应跳过，只返回 partition 1");
    assert_eq!(results[0][0].vector_id, 5);
}
