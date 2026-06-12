/// HNSW 向量索引测试
///
/// 覆盖：
/// - 距离计算（Cosine / L2）
/// - 向量归一化
/// - HNSW 插入/搜索/删除
/// - VectorStore 高层接口
/// - 大规模数据集基准（10K / 50K / 100K）
/// - 召回率评估
/// - 混合查询基准
use super::distance::{distance, normalize, DistanceMetric};
use super::hnsw::{HnswConfig, HnswIndex};

/// 简单 RNG (XorShift64)
pub(crate) struct SimpleRng { state: u64 }

impl SimpleRng {
    pub(crate) fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static C: AtomicU64 = AtomicU64::new(1);
        Self { state: C.fetch_add(1, Ordering::Relaxed) | 1 }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13; x ^= x >> 7; x ^= x << 17;
        self.state = x; x
    }

    pub(crate) fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn make_test_index(dim: usize) -> HnswIndex {
    HnswIndex::new(HnswConfig {
        dim, m: 4, m0: 8, ef_construction: 20, ef_search: 20,
        level_mult: 1.0 / (4.0f64).ln(), ..Default::default()
    })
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
    let mut scored: Vec<(u64, f32)> = vectors.iter()
        .map(|(id, v)| (*id, distance(query, v, metric)))
        .collect();
    scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(k);
    scored
}

/// 计算 HNSW 在给定数据集上的召回率
fn compute_recall(
    index: &HnswIndex,
    queries: &[Vec<f32>],
    ground_truth: &[Vec<u64>],
    k: usize,
) -> f32 {
    let mut total_hits = 0usize;
    let mut total_possible = 0usize;
    for (qi, query) in queries.iter().enumerate() {
        let results: std::collections::HashSet<u64> = index.search(query, k)
            .iter().map(|(id, _)| *id).collect();
        let gt: std::collections::HashSet<u64> = ground_truth[qi].iter().copied().collect();
        total_hits += results.intersection(&gt).count();
        total_possible += k;
    }
    if total_possible == 0 { return 0.0; }
    total_hits as f32 / total_possible as f32
}

// ====================================================================
// 基础功能测试
// ====================================================================

#[test]
fn test_distance_cosine() {
    let a = vec![1.0, 0.0, 0.0];
    let b = vec![0.0, 1.0, 0.0];
    let d = distance(&a, &b, DistanceMetric::Cosine);
    assert!((d - 1.0).abs() < 0.001, "cosine dist of orthogonal = ~1.0, got {d}");
    let d2 = distance(&a, &a, DistanceMetric::Cosine);
    assert!(d2.abs() < 0.001, "cosine dist of identical = ~0.0, got {d2}");
}

#[test]
fn test_distance_l2() {
    let d = distance(&[0.0, 0.0], &[3.0, 4.0], DistanceMetric::L2);
    assert!((d - 5.0).abs() < 0.001, "L2 = 5.0, got {d}");
}

#[test]
fn test_normalize() {
    let mut v = vec![3.0, 4.0];
    normalize(&mut v);
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 0.001);
}

#[test]
fn test_hnsw_insert_and_search() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0, 0.0]);
    idx.insert(3, vec![0.0, 0.0, 1.0]);
    idx.insert(4, vec![1.0, 1.0, 0.0]);
    idx.insert(5, vec![0.0, 1.0, 1.0]);
    assert_eq!(idx.len(), 5);
    let r = idx.search(&[1.0, 0.0, 0.0], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}

#[test]
fn test_hnsw_large_dataset() {
    let mut idx = make_test_index(4);
    let mut rng = SimpleRng::new();
    for i in 0..200u64 {
        let v: Vec<f32> = (0..4).map(|_| rng.next_f64() as f32).collect();
        idx.insert(i, v);
    }
    assert_eq!(idx.len(), 200);
    let r = idx.search(&[0.5, 0.5, 0.5, 0.5], 10);
    assert_eq!(r.len(), 10);
}

#[test]
fn test_hnsw_remove() {
    let mut idx = make_test_index(2);
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);
    idx.insert(3, vec![1.0, 1.0]);
    assert!(idx.remove(2));
    assert!(!idx.remove(999));
    assert_eq!(idx.len(), 2);
    let r = idx.search(&[1.0, 0.0], 2);
    assert!(r.iter().all(|(id, _)| *id != 2));
}

#[test]
fn test_hnsw_empty_search() {
    let idx = make_test_index(3);
    assert!(idx.search(&[1.0, 0.0, 0.0], 5).is_empty());
}

#[test]
fn test_vector_store() {
    let mut s = super::store::VectorStore::new(3);
    s.insert(1, vec![1.0, 0.0, 0.0], Some(r#"{"name":"doc A"}"#.into()));
    s.insert(2, vec![0.0, 1.0, 0.0], Some(r#"{"name":"doc B"}"#.into()));
    s.insert(3, vec![0.5, 0.5, 0.0], None);
    assert_eq!(s.len(), 3);
    assert!(s.get_metadata(1).is_some());
    let r = s.search(&[0.5, 0.5, 0.0], 2);
    assert_eq!(r.len(), 2);
}

#[test]
fn test_recall_accuracy() {
    let mut idx = make_test_index(3);
    idx.insert(1, vec![1.0, 0.0, 0.0]);
    idx.insert(2, vec![0.9, 0.1, 0.0]);
    idx.insert(3, vec![0.0, 1.0, 0.0]);
    idx.insert(4, vec![0.0, 0.0, 1.0]);
    let r = idx.search(&[1.0, 0.0, 0.0], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}

#[test]
fn test_l2_metric() {
    let mut idx = HnswIndex::new(HnswConfig {
        dim: 2, m: 4, m0: 8, ef_construction: 20, ef_search: 20,
        level_mult: 1.0 / (4.0f64).ln(), metric: DistanceMetric::L2,
    });
    idx.insert(1, vec![0.0, 0.0]);
    idx.insert(2, vec![1.0, 0.0]);
    idx.insert(3, vec![0.0, 1.0]);
    idx.insert(4, vec![10.0, 10.0]);
    let r = idx.search(&[0.1, 0.1], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}

// ====================================================================
// 基准测试 + 召回率评估
// ====================================================================

#[test]
fn test_bench_10k_insert_and_search() {
    let dim = 64;
    let n = 10_000;
    let k = 10;
    let num_queries = 50;

    let config = HnswConfig {
        dim, m: 16, m0: 32, ef_construction: 100, ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::Cosine,
    };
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
            .iter().map(|(id, _)| *id).collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search(query, k);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== HNSW Benchmark: 10K vectors, dim={} ===", dim);
    eprintln!("Insert: {} vec/s ({:.1?} total)", insert_per_sec as u64, insert_time);
    eprintln!("Search: avg {:.1} µs/query (k={}, {} queries)", avg_search_us, k, num_queries);
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(avg_search_us < 1000.0, "search latency {avg_search_us:.1} µs exceeds 1ms");
    assert!(recall > 0.80, "recall@{k} = {:.1}% < 80%", recall * 100.0);
}

#[test]
fn test_bench_50k_insert_and_search() {
    let dim = 64;
    let n = 50_000;
    let k = 10;
    let num_queries = 50;

    let config = HnswConfig {
        dim, m: 16, m0: 32, ef_construction: 100, ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::Cosine,
    };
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
            .iter().map(|(id, _)| *id).collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search(query, k);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== HNSW Benchmark: 50K vectors, dim={} ===", dim);
    eprintln!("Insert: {:.0} vec/s ({:.1?} total)", n as f64 / insert_time.as_secs_f64(), insert_time);
    eprintln!("Search: avg {:.1} µs/query (k={}, {} queries)", avg_search_us, k, num_queries);
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(avg_search_us < 2000.0, "search latency {avg_search_us:.1} µs exceeds 2ms");
    assert!(recall > 0.75, "recall@{k} = {:.1}% < 75%", recall * 100.0);
}

#[test]
fn test_bench_100k_insert_and_search() {
    let dim = 64;
    let n = 100_000;
    let k = 10;
    let num_queries = 30;

    let config = HnswConfig {
        dim, m: 16, m0: 32, ef_construction: 128, ef_search: 128,
        level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::Cosine,
    };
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
            .iter().map(|(id, _)| *id).collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search(query, k);
    }
    let search_time = start.elapsed();
    let avg_search_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== HNSW Benchmark: 100K vectors, dim={} ===", dim);
    eprintln!("Insert: {:.0} vec/s ({:.1?} total)", n as f64 / insert_time.as_secs_f64(), insert_time);
    eprintln!("Search: avg {:.1} µs/query (k={}, {} queries)", avg_search_us, k, num_queries);
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);

    assert!(avg_search_us < 5000.0, "search latency {avg_search_us:.1} µs exceeds 5ms");
    assert!(recall > 0.70, "recall@{k} = {:.1}% < 70%", recall * 100.0);
}

/// 混合查询基准：先结构化过滤（模拟），再 VectorSearch
#[test]
fn test_bench_hybrid_query() {
    let dim = 64;
    let n = 50_000;
    let k = 5;

    let config = HnswConfig {
        dim, m: 16, m0: 32, ef_construction: 100, ef_search: 50,
        level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::Cosine,
    };
    let mut store = super::store::VectorStore::with_config(config);

    let mut rng = SimpleRng::new();

    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = random_vector(dim, &mut rng);
        let tag = if i < n as u64 / 2 { "active" } else { "inactive" };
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
        let filtered: Vec<_> = results.iter()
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
    eprintln!("Insert: {:.0} vec/s ({:.1?})", n as f64 / insert_time.as_secs_f64(), insert_time);
    eprintln!("Hybrid (VectorSearch + filter): avg {:.1} µs/query", avg_hybrid_us);
    eprintln!("Avg filtered results: {:.1}/query", filtered_results_count as f64 / num_queries as f64);

    assert!(avg_hybrid_us < 1000.0, "hybrid query {avg_hybrid_us:.1} µs exceeds 1ms");
}

/// L2 距离下的基准
#[test]
fn test_bench_l2_10k() {
    let dim = 32;
    let n = 10_000;
    let k = 10;
    let num_queries = 30;

    let config = HnswConfig {
        dim, m: 16, m0: 32, ef_construction: 100, ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(), metric: DistanceMetric::L2,
    };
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
            .iter().map(|(id, _)| *id).collect();
        queries.push(q);
        ground_truth.push(gt);
    }

    let start = std::time::Instant::now();
    for query in &queries {
        let _ = index.search(query, k);
    }
    let search_time = start.elapsed();
    let avg_us = search_time.as_micros() as f64 / num_queries as f64;
    let recall = compute_recall(&index, &queries, &ground_truth, k);

    eprintln!("\n=== HNSW L2 Benchmark: 10K, dim={} ===", dim);
    eprintln!("Search: avg {:.1} µs/query, Recall@{}: {:.1}%", avg_us, k, recall * 100.0);
    assert!(avg_us < 1000.0);
    assert!(recall > 0.80);
}
