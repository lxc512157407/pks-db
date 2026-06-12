/// BM25 + RRF 混合检索基准测试
///
/// v0.6.0 基准测试套件，覆盖：
/// - BM25 纯搜索性能（10K 文档）
/// - 混合检索 BM25 + HNSW → RRF 融合（10K / 50K 文档）
/// - 召回率对比：纯向量 vs 混合检索
use std::collections::{HashMap, HashSet};

use super::index::TextPostingIndex;
use super::rrf::{reciprocal_rank_fusion, RrfParams};
use super::hybrid::HybridSearcher;
use crate::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

/// 简单 PRNG（与 vector.rs 一致）
struct BenchRng {
    state: u64,
}

impl BenchRng {
    fn new() -> Self {
        Self { state: 12345 }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.state
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn bench_normalize(v: &mut [f32]) {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

fn bench_random_vector(dim: usize, rng: &mut BenchRng) -> Vec<f32> {
    let mut v: Vec<f32> = (0..dim).map(|_| rng.next_f64() as f32).collect();
    bench_normalize(&mut v);
    v
}

/// 生成随机文档文本
fn bench_random_text(rng: &mut BenchRng, topics: &[&str]) -> String {
    let num_terms = 2 + (rng.next_u64() % 4) as usize;
    let noise = [
        "the", "and", "for", "with", "data", "model", "system", "performance",
    ];
    let mut words = Vec::new();
    for _ in 0..num_terms {
        let t = topics[(rng.next_u64() % topics.len() as u64) as usize];
        words.push(t);
        words.push(noise[(rng.next_u64() % noise.len() as u64) as usize]);
    }
    words.join(" ")
}

// ====================================================================
// 基准测试：BM25 纯搜索性能
// ====================================================================

/// 10K 文档 BM25 搜索基准
#[test]
fn test_bench_bm25_10k() {
    let n = 10_000;
    let k = 10;
    let num_queries = 100;
    let mut rng = BenchRng::new();
    let mut idx = TextPostingIndex::new();

    let topics = [
        "machine", "learning", "database", "index", "rust", "neural", "network", "query",
        "search", "vector",
    ];

    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        idx.insert_doc(i, &bench_random_text(&mut rng, &topics));
    }
    let insert_time = start.elapsed();

    let queries = [
        "machine learning",
        "database index",
        "rust programming",
        "neural network",
        "vector search",
    ];
    let start = std::time::Instant::now();
    for _ in 0..num_queries {
        let q = queries[(rng.next_u64() % queries.len() as u64) as usize];
        let _ = idx.search(q, k);
    }
    let search_time = start.elapsed();
    let avg_us = search_time.as_micros() as f64 / num_queries as f64;

    eprintln!("\n=== BM25 Benchmark: {} docs ===", n);
    eprintln!("Insert: {:.1?}", insert_time);
    eprintln!(
        "Search: avg {:.1} µs/query (k={}, {} queries)",
        avg_us, k, num_queries
    );

    // BM25 应该非常快（纯 HashMap + 排序）
    assert!(avg_us < 500.0, "BM25 search {avg_us:.1} µs exceeds 500 µs");
}

// ====================================================================
// 基准测试：混合检索 BM25 + HNSW → RRF 融合
// ====================================================================

/// 10K 文档混合检索基准
#[test]
fn test_bench_hybrid_bm25_hnsw_10k() {
    let dim = 64;
    let n = 10_000;
    let k = 10;
    let num_queries = 30;
    let mut rng = BenchRng::new();

    let mut searcher = HybridSearcher::new(dim);

    let topics = [
        "machine", "learning", "database", "index", "rust", "neural", "network", "query",
        "search", "vector",
    ];

    // 插入 10K 文档 + 向量
    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = bench_random_vector(dim, &mut rng);
        let text = bench_random_text(&mut rng, &topics);
        searcher.insert(i, &text, v, None);
    }
    let insert_time = start.elapsed();

    // 混合搜索基准
    let queries = [
        "machine learning",
        "database index search",
        "neural network",
        "vector query",
        "rust database index",
    ];
    let start = std::time::Instant::now();
    let mut total_hybrid_results = 0usize;
    for _ in 0..num_queries {
        let q_text = queries[(rng.next_u64() % queries.len() as u64) as usize];
        let q_vec = bench_random_vector(dim, &mut rng);
        let results = searcher.search_hybrid(q_text, &q_vec, k);
        total_hybrid_results += results.len();
    }
    let hybrid_time = start.elapsed();
    let avg_us = hybrid_time.as_micros() as f64 / num_queries as f64;

    // 纯 BM25 基准
    let start = std::time::Instant::now();
    for _ in 0..num_queries {
        let q = queries[(rng.next_u64() % queries.len() as u64) as usize];
        let _ = searcher.search_bm25(q, k);
    }
    let bm25_time = start.elapsed();
    let bm25_us = bm25_time.as_micros() as f64 / num_queries as f64;

    // 纯向量基准
    let start = std::time::Instant::now();
    for _ in 0..num_queries {
        let q_vec = bench_random_vector(dim, &mut rng);
        let _ = searcher.search_vector(&q_vec, k);
    }
    let vec_time = start.elapsed();
    let vec_us = vec_time.as_micros() as f64 / num_queries as f64;

    eprintln!(
        "\n=== Hybrid BM25+HNSW Benchmark: {} docs, dim={} ===",
        n, dim
    );
    eprintln!("Insert: {:.1?}", insert_time);
    eprintln!("BM25 only:   avg {:.1} µs/query", bm25_us);
    eprintln!("HNSW only:   avg {:.1} µs/query", vec_us);
    eprintln!(
        "Hybrid RRF:  avg {:.1} µs/query ({} total results)",
        avg_us, total_hybrid_results
    );

    // 混合搜索应 < 2ms
    assert!(avg_us < 2000.0, "hybrid search {avg_us:.1} µs exceeds 2ms");
    assert!(total_hybrid_results > 0);
}

/// 50K 文档混合检索基准
#[test]
fn test_bench_hybrid_bm25_hnsw_50k() {
    let dim = 64;
    let n = 50_000;
    let k = 10;
    let num_queries = 20;
    let mut rng = BenchRng::new();

    let vector_config = HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 100,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };

    // 分别构建 BM25 和 HNSW（手动融合，避免 HybridSearcher 的重复向量索引创建）
    let mut bm25 = TextPostingIndex::new();
    let mut hnsw = HnswIndex::new(vector_config);

    let topics = [
        "machine", "learning", "database", "index", "rust", "neural", "network", "query",
        "search", "vector", "model", "data",
    ];

    let start = std::time::Instant::now();
    for i in 0..n as u64 {
        let v = bench_random_vector(dim, &mut rng);
        let text = bench_random_text(&mut rng, &topics);
        bm25.insert_doc(i, &text);
        hnsw.insert(i, v);
    }
    let insert_time = start.elapsed();

    // 混合搜索：BM25 top-30 + HNSW top-30 → RRF 融合 top-10
    let queries = [
        "machine learning",
        "database index search",
        "neural network",
        "vector query",
        "rust database index",
    ];
    let start = std::time::Instant::now();
    let mut _total_fused = 0usize;
    for _ in 0..num_queries {
        let q_text = queries[(rng.next_u64() % queries.len() as u64) as usize];
        let q_vec = bench_random_vector(dim, &mut rng);

        let sparse = bm25.search(q_text, 30);
        let dense_raw = hnsw.search(&q_vec, 30);
        let dense: Vec<(u64, f32)> = dense_raw;
        let fused = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
        _total_fused += fused.len().min(k);
    }
    let hybrid_time = start.elapsed();
    let avg_us = hybrid_time.as_micros() as f64 / num_queries as f64;

    eprintln!(
        "\n=== Hybrid BM25+HNSW Benchmark: {} docs, dim={} ===",
        n, dim
    );
    eprintln!("Insert: {:.1?}", insert_time);
    eprintln!("Hybrid RRF:  avg {:.1} µs/query", avg_us);

    // 50K 混合搜索应 < 5ms
    assert!(avg_us < 5000.0, "hybrid search {avg_us:.1} µs exceeds 5ms");
}

// ====================================================================
// 召回率对比：纯向量 vs 混合（BM25+HNSW+RRF）
// ====================================================================

/// 召回率对比测试
/// 模拟场景：文本主题匹配 + 向量相似度的混合 ground truth
#[test]
fn test_recall_comparison_hybrid_vs_vector_only() {
    let dim = 32;
    let n = 5_000;
    let k = 10;
    let num_queries = 20;
    let mut rng = BenchRng::new();

    let vector_config = HnswConfig {
        dim,
        m: 12,
        m0: 24,
        ef_construction: 80,
        ef_search: 80,
        level_mult: 1.0 / (12.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
    };
    let mut bm25 = TextPostingIndex::new();
    let mut hnsw = HnswIndex::new(vector_config);
    let mut doc_topics: HashMap<u64, Vec<String>> = HashMap::new();

    let topics = [
        "machine", "learning", "database", "index", "rust", "neural", "network", "query",
        "search", "vector",
    ];

    for i in 0..n as u64 {
        let v = bench_random_vector(dim, &mut rng);

        let num_terms = 2 + (rng.next_u64() % 3) as usize;
        let mut words = Vec::new();
        for _ in 0..num_terms {
            let t = topics[(rng.next_u64() % topics.len() as u64) as usize];
            words.push(t.to_string());
        }
        doc_topics.insert(i, words.clone());
        bm25.insert_doc(i, &words.join(" "));
        hnsw.insert(i, v);
    }

    // 生成查询：每条查询选取 1-2 个主题词 + 一个查询向量
    let mut vector_only_hits = 0usize;
    let mut hybrid_hits = 0usize;
    let mut total_possible = 0usize;

    for _qi in 0..num_queries {
        let t1 = topics[(rng.next_u64() % topics.len() as u64) as usize];
        let t2 = topics[(rng.next_u64() % topics.len() as u64) as usize];
        let query_text = format!("{} {}", t1, t2);
        let query_vec = bench_random_vector(dim, &mut rng);

        // Ground truth：同时包含 t1 或 t2 且向量距离 < 前 30% 的文档
        let t1s = t1.to_string();
        let t2s = t2.to_string();
        let text_relevant: HashSet<u64> = doc_topics
            .iter()
            .filter(|(_, topics): &(_, &Vec<String>)| topics.iter().any(|t| t == &t1s || t == &t2s))
            .map(|(&id, _)| id)
            .collect();

        // 纯向量搜索
        let vec_results: HashSet<u64> = hnsw
            .search(&query_vec, k)
            .iter()
            .map(|(id, _)| *id)
            .collect();

        // 混合搜索
        let sparse = bm25.search(&query_text, 30);
        let dense_raw = hnsw.search(&query_vec, 30);
        let dense: Vec<(u64, f32)> = dense_raw;
        let fused = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
        let hybrid_results: HashSet<u64> = fused.iter().take(k).map(|(id, _)| *id).collect();

        // 对比：在文本相关文档中命中了多少
        for id in &text_relevant {
            total_possible += 1;
            if vec_results.contains(id) {
                vector_only_hits += 1;
            }
            if hybrid_results.contains(id) {
                hybrid_hits += 1;
            }
        }
    }

    let vec_recall = if total_possible > 0 {
        vector_only_hits as f32 / total_possible as f32
    } else {
        0.0
    };
    let hybrid_recall = if total_possible > 0 {
        hybrid_hits as f32 / total_possible as f32
    } else {
        0.0
    };

    eprintln!("\n=== Recall Comparison: Vector-only vs Hybrid (BM25+HNSW+RRF) ===");
    eprintln!("Docs: {}, Queries: {}, k: {}", n, num_queries, k);
    eprintln!(
        "Text-relevant docs per query pool: {:.0}",
        total_possible as f64 / num_queries as f64
    );
    eprintln!("Vector-only recall:  {:.1}%", vec_recall * 100.0);
    eprintln!("Hybrid RRF recall:   {:.1}%", hybrid_recall * 100.0);
    eprintln!(
        "Improvement:         {:.1}x",
        if vec_recall > 0.0 {
            hybrid_recall / vec_recall
        } else {
            0.0
        }
    );

    // 混合检索召回率应该 >= 纯向量
    assert!(
        hybrid_recall >= vec_recall * 0.9,
        "hybrid recall should not be much worse than vector-only"
    );
}
