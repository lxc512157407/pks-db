//! 混合查询基准测试模块
//!
//! 结构化过滤 + 向量搜索的混合查询性能基准。

use super::*;
use std::time::{Duration, Instant};

/// 构建带元数据的混合查询存储
fn build_hybrid_store(dim: usize, n: usize, rng: &mut SimpleRng) -> VectorStore {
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
    let mut store = VectorStore::with_config(config);
    for i in 0..n as u64 {
        let v = random_vector(dim, rng);
        let tag = if i < n as u64 / 2 {
            "active"
        } else {
            "inactive"
        };
        let category = format!("cat_{}", i % 10);
        let meta = format!("{{\"tag\":\"{}\",\"category\":\"{}\"}}", tag, category);
        store.insert(i, v, Some(meta));
    }
    store
}

/// 执行混合过滤查询，返回 (平均延迟 us, 平均结果数)
fn run_hybrid_filter(store: &mut VectorStore, query: &[f32], k: usize, nq: usize) -> (f64, f64) {
    let start = Instant::now();
    let mut filtered_count = 0;
    for _ in 0..nq {
        let results = store.search(query, 50);
        let filtered: Vec<_> = results
            .iter()
            .filter(|r| {
                store
                    .get_metadata(r.id)
                    .map(|m| m.contains("\"tag\":\"active\""))
                    .unwrap_or(false)
            })
            .take(k)
            .collect();
        filtered_count += filtered.len();
    }
    let elapsed = start.elapsed();
    (
        elapsed.as_micros() as f64 / nq as f64,
        filtered_count as f64 / nq as f64,
    )
}

fn report_hybrid(dim: usize, n: usize, insert_dur: Duration, avg_us: f64, avg_results: f64) {
    eprintln!("\n=== Hybrid Query Benchmark: 50K, dim={} ===", dim);
    eprintln!(
        "Insert: {:.0} vec/s ({:.1?})",
        n as f64 / insert_dur.as_secs_f64(),
        insert_dur
    );
    eprintln!("Hybrid (VectorSearch + filter): avg {:.1} µs/query", avg_us);
    eprintln!("Avg filtered results: {:.1}/query", avg_results);
}

#[test]
#[ignore = "性能基准测试：需单独运行 `cargo test --lib -- --ignored bench_` 避免拖慢 CI"]
fn test_bench_hybrid_query() {
    let dim = 64;
    let n = 50_000;
    let k = 5;
    let nq = 50;
    let mut rng = SimpleRng::new();

    let insert_start = Instant::now();
    let mut store = build_hybrid_store(dim, n, &mut rng);
    let insert_time = insert_start.elapsed();

    let query = random_vector(dim, &mut rng);
    let (avg_us, avg_results) = run_hybrid_filter(&mut store, &query, k, nq);

    report_hybrid(dim, n, insert_time, avg_us, avg_results);

    assert!(avg_us < 1000.0, "hybrid query {avg_us:.1} µs exceeds 1ms");
}
