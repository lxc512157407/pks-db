//! HNSW 向量索引性能基准（10K / 50K / 100K 插入+搜索 + 混合查询 + L2）
//!
//! 从 tests/storage_vector_tests.rs 的 5 个 test_bench_* 迁移而来。这些是
//! 真正的吞吐/召回率基准（单次 10万插入约 37s），不应进默认 cargo test /
//! 覆盖率采集。用 `cargo bench --features manual-bench --bench vector_hnsw_bench` 运行。
//! helper（SimpleRng/random_vector/brute_force_top_k/compute_recall）原文件其余
//! 19 个单测仍在用，故此处复制一份。

use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex, distance, normalize};

/// 简单 RNG (XorShift64)
struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static C: AtomicU64 = AtomicU64::new(1);
        Self {
            state: C.fetch_add(1, Ordering::Relaxed) | 1,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn random_vector(dim: usize, rng: &mut SimpleRng) -> Vec<f32> {
    let mut v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32).collect();
    normalize(&mut v);
    v
}

/// 暴力精确 top-K（用于召回率计算）
fn brute_force_top_k(
    query: &[f32],
    vectors: &[(u64, Vec<f32>)],
    k: usize,
    metric: DistanceMetric,
) -> Vec<(u64, f32)> {
    let mut scored: Vec<(u64, f32)> = vectors
        .iter()
        .map(|(id, v)| (*id, distance(query, v, metric)))
        .collect();
    scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(k);
    scored
}

/// 计算 HNSW 在给定数据集上的召回率
///
/// 固定 ef 口径（search_with_ef）：recall 基准测索引图质量，不走 compute_ada_ef
/// 动态降档——均匀随机数据下 Ada 会把绝大多数查询判为"简单"（query_score<0.3
/// → ef 压到 max(2k, ef_search/4)），50K 档 recall@10 掉到 ~65%（夜巡首跑实证）。
/// Ada 的延迟收益由延迟数字体现，不进 recall 口径。
fn compute_recall(
    index: &HnswIndex,
    queries: &[Vec<f32>],
    ground_truth: &[Vec<u64>],
    k: usize,
    ef: usize,
) -> f32 {
    let mut total_hits = 0usize;
    let mut total_possible = 0usize;
    for (qi, query) in queries.iter().enumerate() {
        let results: std::collections::HashSet<u64> = index
            .search_with_ef(query, k, ef)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        let gt: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        total_hits += results.intersection(&gt).count();
        total_possible += k;
    }
    if total_possible == 0 {
        return 0.0;
    }
    total_hits as f32 / total_possible as f32
}

fn test_bench_10k_insert_and_search() {
    let dim = 64;
    let n = 10_000;
    let k = 10;
    let num_queries = 50;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        search_patience: 5,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let ef_search = config.ef_search;
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }
    let insert_time = start.elapsed();
    let insert_per_sec = n as f64 / insert_time.as_secs_f64();

    let mut queries = Vec::with_capacity(num_queries);
    let mut ground_truth = Vec::with_capacity(num_queries);
    for _ in 0..num_queries {
        let q = random_vector(dim, &mut rng);
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search_with_ef(query, k, ef_search);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k, ef_search);

    eprintln!("\n=== HNSW Benchmark: 10K vectors, dim={} ===", dim);
    eprintln!(
        "Insert: {} vec/s ({:.1?} total)",
        insert_per_sec as u64, insert_time
    );
    eprintln!(
        "Search: avg {:.1} µs/query (k={}, {} queries)",
        avg_search_us, k, num_queries
    );
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(
        avg_search_us < 1000.0,
        "search latency {avg_search_us:.1} µs exceeds 1ms"
    );
    assert!(recall > 0.80, "recall@{k} = {:.1}% < 80%", recall * 100.0);
}

fn test_bench_50k_insert_and_search() {
    let dim = 64;
    let n = 50_000;
    let k = 10;
    let num_queries = 50;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        search_patience: 5,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let ef_search = config.ef_search;
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }
    let insert_time = start.elapsed();

    let mut queries = Vec::with_capacity(num_queries);
    let mut ground_truth = Vec::with_capacity(num_queries);
    for _ in 0..num_queries {
        let q = random_vector(dim, &mut rng);
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search_with_ef(query, k, ef_search);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k, ef_search);

    eprintln!("\n=== HNSW Benchmark: 50K vectors, dim={} ===", dim);
    eprintln!(
        "Insert: {:.0} vec/s ({:.1?} total)",
        n as f64 / insert_time.as_secs_f64(),
        insert_time
    );
    eprintln!(
        "Search: avg {:.1} µs/query (k={}, {} queries)",
        avg_search_us, k, num_queries
    );
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(
        avg_search_us < 2000.0,
        "search latency {avg_search_us:.1} µs exceeds 2ms"
    );
    assert!(recall > 0.75, "recall@{k} = {:.1}% < 75%", recall * 100.0);
}

fn test_bench_100k_insert_and_search() {
    let dim = 64;
    let n = 100_000;
    let k = 10;
    let num_queries = 30;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 128,
        ef_search: 128,
        search_patience: 5,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let ef_search = config.ef_search;
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }
    let insert_time = start.elapsed();

    let mut queries = Vec::with_capacity(num_queries);
    let mut ground_truth = Vec::with_capacity(num_queries);
    for _ in 0..num_queries {
        let q = random_vector(dim, &mut rng);
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::Cosine)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search_with_ef(query, k, ef_search);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k, ef_search);

    eprintln!("\n=== HNSW Benchmark: 100K vectors, dim={} ===", dim);
    eprintln!(
        "Insert: {:.0} vec/s ({:.1?} total)",
        n as f64 / insert_time.as_secs_f64(),
        insert_time
    );
    eprintln!(
        "Search: avg {:.1} µs/query (k={}, {} queries)",
        avg_search_us, k, num_queries
    );
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(
        avg_search_us < 5000.0,
        "search latency {avg_search_us:.1} µs exceeds 5ms"
    );
    assert!(recall > 0.70, "recall@{k} = {:.1}% < 70%", recall * 100.0);
}

/// 混合查询基准：先结构化过滤（模拟），再 VectorSearch
fn test_bench_hybrid_query() {
    let dim = 64;
    let n = 50_000;
    let k = 5;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 50,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
        search_patience: 5,
    };
    let mut store = pks_db::storage::vector::VectorStore::with_config(config);

    let mut rng = SimpleRng::new();

    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        let tag = if i < n as u64 / 2 {
            "active"
        } else {
            "inactive"
        };
        let category = format!("cat_{}", i % 10);
        let meta = format!("{{\"tag\":\"{}\",\"category\":\"{}\"}}", tag, category);
        store.insert(i, v, Some(meta));
    }
    let insert_time = start.elapsed();

    let query = random_vector(dim, &mut rng);
    let num_queries = 50;

    let start = std::time::Instant::now();
    let mut filtered_results_count = 0;
    for _ in 0..num_queries {
        let results = store.search(&query, 50);
        let filtered: Vec<_> = results
            .iter()
            .filter(|r| {
                if let Some(meta) = store.get_metadata(r.id) {
                    meta.contains("\"tag\":\"active\"")
                } else {
                    false
                }
            })
            .take(k)
            .collect();
        filtered_results_count += filtered.len();
    }
    let hybrid_time = start.elapsed();
    let avg_hybrid_us = hybrid_time.as_micros() as f64 / num_queries as f64;

    eprintln!("\n=== Hybrid Query Benchmark: 50K, dim={} ===", dim);
    eprintln!(
        "Insert: {:.0} vec/s ({:.1?})",
        n as f64 / insert_time.as_secs_f64(),
        insert_time
    );
    eprintln!(
        "Hybrid (VectorSearch + filter): avg {:.1} µs/query",
        avg_hybrid_us
    );
    eprintln!(
        "Avg filtered results: {:.1}/query",
        filtered_results_count as f64 / num_queries as f64
    );

    assert!(
        avg_hybrid_us < 1000.0,
        "hybrid query {avg_hybrid_us:.1} µs exceeds 1ms"
    );
}

/// L2 距离下的基准
fn test_bench_l2_10k() {
    let dim = 32;
    let n = 10_000;
    let k = 10;
    let num_queries = 30;

    let config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        search_patience: 5,
        level_mult: 1.0 / (4.0f64).ln(),
        metric: DistanceMetric::L2,
        pq_m: 0,
    };
    let ef_search = config.ef_search;
    let mut index = HnswIndex::new(config);

    let mut rng = SimpleRng::new();
    let mut all_vectors: Vec<(u64, Vec<f32>)> = Vec::with_capacity(n);
    for i in 0..n as u64 {
        let v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32 * 10.0).collect();
        all_vectors.push((i, v.clone()));
        index.insert(i, v);
    }

    let mut queries = Vec::with_capacity(num_queries);
    let mut ground_truth = Vec::with_capacity(num_queries);
    for _ in 0..num_queries {
        let q: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32 * 10.0).collect();
        let gt: Vec<u64> = brute_force_top_k(&q, &all_vectors, k, DistanceMetric::L2)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search_with_ef(query, k, ef_search);
    }
    let search_time = start.elapsed();
    let avg_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k, ef_search);

    eprintln!("\n=== HNSW L2 Benchmark: 10K, dim={} ===", dim);
    eprintln!(
        "Search: avg {:.1} µs/query, Recall@{}: {:.1}%",
        avg_us,
        k,
        recall * 100.0
    );
    assert!(avg_us < 1000.0);
    assert!(recall > 0.80);
}

fn main() {
    println!("[vector_hnsw_bench] HNSW 向量基准（10K/50K/100K + 混合 + L2）");
    println!("\n>>> test_bench_10k_insert_and_search");
    test_bench_10k_insert_and_search();
    println!("\n>>> test_bench_50k_insert_and_search");
    test_bench_50k_insert_and_search();
    println!("\n>>> test_bench_100k_insert_and_search");
    test_bench_100k_insert_and_search();
    println!("\n>>> test_bench_hybrid_query");
    test_bench_hybrid_query();
    println!("\n>>> test_bench_l2_10k");
    test_bench_l2_10k();
    println!("\n[vector_hnsw_bench] 完成");
}
