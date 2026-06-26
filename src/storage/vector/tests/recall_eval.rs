//! 召回率评估测试模块
//!
//! 对比 DABS 自适应搜索与标准 HNSW 搜索的召回率。

use super::*;
use std::collections::HashSet;

/// 构建 recall 测试数据集和索引
fn build_recall_dataset(
    dim: usize,
    n: usize,
    rng: &mut SimpleRng,
) -> (HnswIndex, Vec<(u64, Vec<f32>)>) {
    let mut all_vectors = Vec::with_capacity(n);
    for i in 0..n as u64 {
        all_vectors.push((i, random_vector(dim, rng)));
    }
    let mut index = HnswIndex::new(cosine_config(dim, 100, 100));
    for (id, v) in &all_vectors {
        index.insert(*id, v.clone());
    }
    (index, all_vectors)
}

/// 生成查询和 ground truth
fn make_queries_gt(
    dim: usize,
    nq: usize,
    k: usize,
    data: &[(u64, Vec<f32>)],
    rng: &mut SimpleRng,
) -> (Vec<Vec<f32>>, Vec<Vec<u64>>) {
    let mut queries = Vec::with_capacity(nq);
    let mut gt = Vec::with_capacity(nq);
    for _ in 0..nq {
        let q = random_vector(dim, rng);
        let ids: Vec<u64> = brute_force_top_k(&q, data, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        gt.push(ids);
    }
    (queries, gt)
}

/// 计算 DABS 搜索召回率
fn dabs_recall(index: &HnswIndex, queries: &[Vec<f32>], gt: &[Vec<u64>], k: usize) -> f32 {
    let mut hits = 0usize;
    let mut total = 0usize;
    for (qi, q) in queries.iter().enumerate() {
        let res: HashSet<u64> = index.search_dabs(q, k).iter().map(|(id, _)| *id).collect();
        let gts: HashSet<u64> = gt[qi].iter().copied().collect();
        hits += res.intersection(&gts).count();
        total += k;
    }
    hits as f32 / total as f32
}

#[test]
fn test_search_dabs_vs_standard_recall() {
    let dim = 32;
    let n = 2000;
    let k = 10;
    let nq = 20;
    let mut rng = SimpleRng::new();

    let (index, all_vectors) = build_recall_dataset(dim, n, &mut rng);
    let (queries, ground_truth) = make_queries_gt(dim, nq, k, &all_vectors, &mut rng);

    let standard_recall = compute_recall(&index, &queries, &ground_truth, k);
    let dabs_rec = dabs_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== DABS vs Standard: {}K, dim={} ===", n / 1000, dim);
    eprintln!("Standard Recall@{}: {:.1}%", k, standard_recall * 100.0);
    eprintln!("DABS Recall@{}: {:.1}%", k, dabs_rec * 100.0);

    assert!(
        dabs_rec > 0.60,
        "DABS recall@{k} = {:.1}% too low",
        dabs_rec * 100.0
    );
}
