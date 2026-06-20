//! PKS-DB v3.8 论文优化性能基准测试。
//!
//! 后半段 benchmark 已拆分到 `bench_v38/tail.rs`，入口文件保留共享工具与前三段重型 HNSW 测试。

use std::collections::HashSet;
use std::io::Write;
use std::time::Instant;

use pks_db::storage::vector::{HnswConfig, HnswIndex};

#[path = "bench_v38/tail.rs"]
mod tail;

struct BenchResult {
    name: String,
    us_per_op: f64,
}

fn run_bench<F: FnMut()>(name: &str, iters: usize, warmup: usize, mut f: F) -> BenchResult {
    for _ in 0..warmup {
        f();
    }
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    let us = start.elapsed().as_micros() as f64 / iters as f64;
    BenchResult {
        name: name.to_string(),
        us_per_op: us,
    }
}

fn print_section(f: &mut std::fs::File, title: &str) {
    writeln!(f, "\n{}", "=".repeat(60)).expect("写入 section 分隔线失败");
    writeln!(f, "  {}", title).expect("写入 section 标题失败");
    writeln!(f, "{}", "=".repeat(60)).expect("写入 section 分隔线失败");
}

fn print_result(f: &mut std::fs::File, r: &BenchResult) {
    let ops = if r.us_per_op > 0.0 {
        1_000_000.0 / r.us_per_op
    } else {
        f64::INFINITY
    };
    writeln!(
        f,
        "  {:<50} {:>8.1} us/op  {:>10.0} ops/s",
        r.name, r.us_per_op, ops
    )
    .expect("写入 benchmark 结果失败");
}

fn print_speedup(f: &mut std::fs::File, baseline: &BenchResult, optimized: &BenchResult) {
    if optimized.us_per_op <= 0.0 {
        return;
    }

    let speedup = baseline.us_per_op / optimized.us_per_op;
    if speedup >= 1.0 {
        writeln!(f, "  >>> SPEEDUP: {:.2}x faster", speedup).expect("写入加速比失败");
    } else {
        writeln!(
            f,
            "  >>> BASELINE FASTER by {:.2}x (expected for small data)",
            1.0 / speedup
        )
        .expect("写入反向加速比失败");
    }
}

fn random_vector(dim: usize, seed: usize) -> Vec<f32> {
    (0..dim)
        .map(|i| {
            let x = ((seed * 1337 + i * 7919) as f64).sin() as f32;
            x * 0.5
        })
        .collect()
}

fn main() {
    let report_path = "bench_v38_results.txt";
    let mut f = std::fs::File::create(report_path).expect("创建 v3.8 benchmark 报告失败");
    writeln!(f, "PKS-DB v3.8 论文优化性能基准测试").expect("写入报告标题失败");
    writeln!(f, "数据量: 1,000,000 vectors, 128 dim\n").expect("写入报告说明失败");

    let dim = 128;
    let n = 1_000_000;
    let k = 10;
    let config = HnswConfig::default();

    print_section(&mut f, "1. HNSW PQ 压缩 (Flash, SIGMOD 2025)");
    println!("[1/7] HNSW PQ 压缩...");
    let mut index = HnswIndex::new(config.clone());
    for i in 0..n {
        index.insert(i as u64, random_vector(dim, i));
    }
    let query = random_vector(dim, 99999);
    let r_no_pq = run_bench("HNSW search (no PQ)", 100, 5, || {
        let _ = index.search(&query, k);
    });
    let baseline_mem = n * dim * 4;
    writeln!(f, "  Memory without PQ: {} KB", baseline_mem / 1024).expect("写入 PQ 基线失败");
    print_result(&mut f, &r_no_pq);

    let pq_m = 8usize;
    index.enable_pq(pq_m);
    let savings = index.pq_memory_savings();
    let compressed_mem = n * pq_m;
    let r_pq = run_bench("HNSW PQ search (coarse + rerank)", 100, 5, || {
        let _ = index.search_with_rerank(&query, k);
    });
    writeln!(
        f,
        "  Memory with PQ: {} KB (saved {}%)",
        compressed_mem / 1024,
        savings * 100 / (baseline_mem + 1)
    )
    .expect("写入 PQ 压缩结果失败");
    print_result(&mut f, &r_pq);
    print_speedup(&mut f, &r_no_pq, &r_pq);

    print_section(&mut f, "2. HNSW 索引合并 (HNSW-Merger, SIGMOD 2026)");
    println!("[2/7] HNSW 索引合并...");
    let mut idx_a = HnswIndex::new(config.clone());
    for i in 0..500_000 {
        idx_a.insert(i as u64, random_vector(dim, i + 30000));
    }
    let mut idx_b = HnswIndex::new(config.clone());
    for i in 0..500_000 {
        idx_b.insert((i + 500_000) as u64, random_vector(dim, i + 35000));
    }
    let t_merge_start = Instant::now();
    idx_a.merge(&idx_b);
    let t_merge = t_merge_start.elapsed().as_micros() as f64;
    writeln!(f, "  merge only: {:.1} ms", t_merge / 1000.0).expect("写入 merge 结果失败");

    let t_rebuild_start = Instant::now();
    {
        let mut rebuilt = HnswIndex::new(config.clone());
        for i in 0..100_000 {
            rebuilt.insert(i as u64, random_vector(dim, i + 40000));
        }
    }
    let t_rebuild_500k_est = t_rebuild_start.elapsed().as_micros() as f64 * 5.0;
    writeln!(
        f,
        "  estimated rebuild 500K: {:.1} ms",
        t_rebuild_500k_est / 1000.0
    )
    .expect("写入 rebuild 估算失败");

    print_section(&mut f, "3. FAVOR 过滤搜索 (SIGMOD 2026)");
    println!("[3/7] FAVOR 过滤搜索...");
    let mut fav_idx = HnswIndex::new(config);
    for i in 0..n {
        fav_idx.insert(i as u64, random_vector(dim, i + 100));
    }
    let filter_ids: HashSet<u64> = (0..n as u64).filter(|i| i % 3 == 0).collect();
    let r_overfetch = run_bench("Over-fetch x5 + filter (old)", 50, 3, || {
        let candidates = fav_idx.search(&query, k * 5);
        let _: Vec<_> = candidates
            .into_iter()
            .filter(|(id, _)| filter_ids.contains(id))
            .collect();
    });
    let r_favor = run_bench("FAVOR filtered search (new)", 50, 3, || {
        let _ = fav_idx.search_filtered(&query, k, |id: u64| filter_ids.contains(&id));
    });
    print_result(&mut f, &r_overfetch);
    print_result(&mut f, &r_favor);
    print_speedup(&mut f, &r_overfetch, &r_favor);

    tail::run_late_benches(
        &mut f,
        tail::LateBenchInput {
            query: &query,
            k,
            r_no_pq: &r_no_pq,
            r_pq: &r_pq,
            baseline_mem,
            compressed_mem,
            t_merge,
            t_rebuild_500k_est,
            r_overfetch: &r_overfetch,
            r_favor: &r_favor,
        },
    );
}
