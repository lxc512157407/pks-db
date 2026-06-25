//! 大规模 HNSW 基准测试模块
//!
//! 覆盖 10K / 50K / 100K 数据集的插入吞吐、搜索延迟和召回率。

use super::*;
use std::time::{Duration, Instant};

/// 基准测试参数
struct Bench {
    dim: usize,
    n: usize,
    k: usize,
    nq: usize,
    ef_c: usize,
    ef_s: usize,
    max_us: f64,
    min_recall: f32,
}

/// 生成 Cosine 归一化数据集
fn gen_cosine_data(b: &Bench, rng: &mut SimpleRng) -> Vec<(u64, Vec<f32>)> {
    (0..b.n as u64)
        .map(|i| (i, random_vector(b.dim, rng)))
        .collect()
}

/// 生成 L2 随机数据集（非归一化）
fn gen_l2_data(b: &Bench, rng: &mut SimpleRng) -> Vec<(u64, Vec<f32>)> {
    (0..b.n as u64)
        .map(|i| {
            let v: Vec<f32> = (0..b.dim).map(|_| rng.next_f64() as f32 * 10.0).collect();
            (i, v)
        })
        .collect()
}

/// 生成查询 + ground truth
fn gen_queries_gt(
    b: &Bench,
    data: &[(u64, Vec<f32>)],
    metric: DistanceMetric,
    rng: &mut SimpleRng,
    gen_fn: impl Fn(&mut SimpleRng) -> Vec<f32>,
) -> (Vec<Vec<f32>>, Vec<Vec<u64>>) {
    let mut queries = Vec::with_capacity(b.nq);
    let mut gt = Vec::with_capacity(b.nq);
    for _ in 0..b.nq {
        let q = gen_fn(rng);
        let ids: Vec<u64> = brute_force_top_k(&q, data, b.k, metric)
            .iter()
            .map(|(id, _)| *id)
            .collect();
        queries.push(q);
        gt.push(ids);
    }
    (queries, gt)
}

/// 批量插入并计时
fn insert_all(index: &mut HnswIndex, data: &[(u64, Vec<f32>)]) -> Duration {
    let start = Instant::now();
    for (id, v) in data {
        index.insert(*id, v.clone());
    }
    start.elapsed()
}

/// 计时搜索，返回平均延迟 (µs)
fn timed_search(index: &HnswIndex, queries: &[Vec<f32>], k: usize) -> f64 {
    let start = Instant::now();
    for q in queries {
        let _ = index.search(q, k);
    }
    start.elapsed().as_micros() as f64 / queries.len() as f64
}

fn report(label: &str, insert_dur: Duration, avg_us: f64, k: usize, nq: usize, recall: f32) {
    eprintln!("\n=== {} ===", label);
    eprintln!(
        "Insert: {:.0} vec/s ({:.1?})",
        1.0 / insert_dur.as_secs_f64().max(1e-9),
        insert_dur
    );
    eprintln!(
        "Search: avg {:.1} µs/query (k={}, {} queries)",
        avg_us, k, nq
    );
    eprintln!("Recall@{}: {:.1}%", k, recall * 100.0);
}

/// 运行 Cosine 基准
fn run_cosine(b: &Bench, label: &str) {
    let mut rng = SimpleRng::new();
    let data = gen_cosine_data(b, &mut rng);
    let mut index = HnswIndex::new(cosine_config(b.dim, b.ef_c, b.ef_s));
    let dur = insert_all(&mut index, &data);
    let (qs, gt) = gen_queries_gt(b, &data, DistanceMetric::Cosine, &mut rng, |r| {
        random_vector(b.dim, r)
    });
    let avg_us = timed_search(&index, &qs, b.k);
    let recall = compute_recall(&index, &qs, &gt, b.k);
    report(label, dur, avg_us, b.k, b.nq, recall);
    assert!(avg_us < b.max_us, "latency {avg_us:.1}µs > {}", b.max_us);
    assert!(
        recall > b.min_recall,
        "recall {:.1}% < {:.0}%",
        recall * 100.0,
        b.min_recall * 100.0
    );
}

/// 运行 L2 基准
fn run_l2(b: &Bench, label: &str) {
    let mut rng = SimpleRng::new();
    let data = gen_l2_data(b, &mut rng);
    let cfg = HnswConfig {
        dim: b.dim,
        m: 16,
        m0: 32,
        ef_construction: b.ef_c,
        ef_search: b.ef_s,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::L2,
        pq_m: 0,
        search_patience: 5,
    };
    let mut index = HnswIndex::new(cfg);
    insert_all(&mut index, &data);
    let r#gen = |r: &mut SimpleRng| -> Vec<f32> {
        (0..b.dim).map(|_| r.next_f64() as f32 * 10.0).collect()
    };
    let (qs, gt) = gen_queries_gt(b, &data, DistanceMetric::L2, &mut rng, r#gen);
    let avg_us = timed_search(&index, &qs, b.k);
    let recall = compute_recall(&index, &qs, &gt, b.k);
    report(label, Duration::ZERO, avg_us, b.k, b.nq, recall);
    assert!(avg_us < b.max_us);
    assert!(recall > b.min_recall);
}

#[test]
#[ignore = "性能基准测试：需单独运行 `cargo test --lib -- --ignored bench_` 避免拖慢 CI"]
fn test_bench_10k_insert_and_search() {
    run_cosine(
        &Bench {
            dim: 64,
            n: 10_000,
            k: 10,
            nq: 50,
            ef_c: 100,
            ef_s: 100,
            max_us: 1000.0,
            min_recall: 0.80,
        },
        "HNSW Benchmark: 10K vectors, dim=64",
    );
}

#[test]
#[ignore = "性能基准测试：需单独运行 `cargo test --lib -- --ignored bench_` 避免拖慢 CI"]
fn test_bench_50k_insert_and_search() {
    run_cosine(
        &Bench {
            dim: 64,
            n: 50_000,
            k: 10,
            nq: 50,
            ef_c: 100,
            ef_s: 200,
            max_us: 4000.0,
            min_recall: 0.75,
        },
        "HNSW Benchmark: 50K vectors, dim=64",
    );
}

#[test]
#[ignore = "性能基准测试：需单独运行 `cargo test --lib -- --ignored bench_` 避免拖慢 CI"]
fn test_bench_100k_insert_and_search() {
    run_cosine(
        &Bench {
            dim: 64,
            n: 100_000,
            k: 10,
            nq: 30,
            ef_c: 128,
            ef_s: 256,
            max_us: 10000.0,
            min_recall: 0.65,
        },
        "HNSW Benchmark: 100K vectors, dim=64",
    );
}

#[test]
#[ignore = "性能基准测试：需单独运行 `cargo test --lib -- --ignored bench_` 避免拖慢 CI"]
fn test_bench_l2_10k() {
    run_l2(
        &Bench {
            dim: 32,
            n: 10_000,
            k: 10,
            nq: 30,
            ef_c: 100,
            ef_s: 100,
            max_us: 1000.0,
            min_recall: 0.80,
        },
        "HNSW L2 Benchmark: 10K, dim=32",
    );
}
