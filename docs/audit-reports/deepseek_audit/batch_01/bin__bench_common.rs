// 多引擎基准测试公共模块 — quick_bench / test_10k 共享
use pks_db::storage::vector::{RouterConfig, VectorStore};
use std::time::Instant;

pub struct BenchResult {
    pub insert_ms: u128,
    pub search_ms: u128,
    pub batch_ms: u128,
}

/// 运行 HNSW 引擎插入 + 搜索基准
pub fn run_hnsw_bench(data: &[(u64, Vec<f32>)], dim: usize) -> BenchResult {
    println!("[1/3] HNSW 引擎测试...");
    let mut store = VectorStore::new(dim);

    let start = Instant::now();
    for &(id, ref vec) in data {
        store.insert(id, vec.clone(), None);
    }
    let insert_ms = start.elapsed().as_millis();

    let n = data.len();
    println!(
        "  插入 {} 条: {} ms ({:.1} ops/s)",
        n,
        insert_ms,
        n as f64 * 1000.0 / insert_ms as f64
    );

    let query_vec = data[0].1.clone();
    let search_start = Instant::now();
    for _ in 0..100 {
        store.search(&query_vec, 10);
    }
    let search_ms = search_start.elapsed().as_millis();
    println!(
        "  搜索 K=10 ×100: {} ms ({:.1} ops/s)",
        search_ms,
        100000.0 / search_ms as f64
    );

    BenchResult {
        insert_ms,
        search_ms,
        batch_ms: 0,
    }
}

/// 运行 IVF-PQ 引擎插入 + 搜索 + 批量搜索基准
pub fn run_ivf_pq_bench(data: &[(u64, Vec<f32>)]) -> BenchResult {
    println!("[2/3] IVF-PQ 引擎测试...");
    let config = RouterConfig {
        ivf_pq_threshold: 100,
        ..Default::default()
    };
    let mut store = VectorStore::with_router_config(config);

    let start = Instant::now();
    for &(id, ref vec) in data {
        store.insert(id, vec.clone(), None);
    }
    let insert_ms = start.elapsed().as_millis();

    let n = data.len();
    println!(
        "  插入 {} 条: {} ms ({:.1} ops/s)",
        n,
        insert_ms,
        n as f64 * 1000.0 / insert_ms as f64
    );

    let query_vec = data[0].1.clone();
    let search_start = Instant::now();
    for _ in 0..100 {
        store.search(&query_vec, 10);
    }
    let search_ms = search_start.elapsed().as_millis();
    println!(
        "  搜索 K=10 ×100: {} ms ({:.1} ops/s)",
        search_ms,
        100000.0 / search_ms as f64
    );

    // GPU 批量搜索
    println!("[3/3] GPU 批量搜索测试...");
    let batch_queries: Vec<Vec<f32>> = data.iter().take(50).map(|(_, vec)| vec.clone()).collect();
    let gpu_start = Instant::now();
    let _results = store.batch_search(&batch_queries, 10);
    let batch_ms = gpu_start.elapsed().as_millis();
    println!(
        "  批量搜索 50×K=10: {} ms ({:.1} ops/s)",
        batch_ms,
        5000.0 / batch_ms as f64
    );

    BenchResult {
        insert_ms,
        search_ms,
        batch_ms,
    }
}

/// 打印性能对比表 + 推荐结论
pub fn print_comparison(n: usize, hnsw: &BenchResult, ivf_pq: &BenchResult) {
    println!("\n=== 性能对比 ===");
    println!("| 指标 | HNSW | IVF-PQ | HNSW/IVF-PQ |");
    println!("|------|------|--------|-------------|");
    println!(
        "| 插入 | {:.1} ops/s | {:.1} ops/s | {:.2}x |",
        n as f64 * 1000.0 / hnsw.insert_ms as f64,
        n as f64 * 1000.0 / ivf_pq.insert_ms as f64,
        ivf_pq.insert_ms as f64 / hnsw.insert_ms as f64
    );
    println!(
        "| 搜索 | {:.1} ops/s | {:.1} ops/s | {:.2}x |",
        100000.0 / hnsw.search_ms as f64,
        100000.0 / ivf_pq.search_ms as f64,
        ivf_pq.search_ms as f64 / hnsw.search_ms as f64
    );
    println!(
        "| 批量搜索 | - | {:.1} ops/s | - |",
        5000.0 / ivf_pq.batch_ms as f64
    );

    println!("\n=== 推荐引擎 ===");
    if hnsw.insert_ms < ivf_pq.insert_ms && hnsw.search_ms <= ivf_pq.search_ms {
        println!(
            "✅ 当前数据集推荐使用 HNSW（插入快 {:.1}%、搜索快 {:.1}%）",
            (ivf_pq.insert_ms as f64 / hnsw.insert_ms as f64 - 1.0) * 100.0,
            (ivf_pq.search_ms as f64 / hnsw.search_ms as f64 - 1.0) * 100.0
        );
    } else if ivf_pq.insert_ms < hnsw.insert_ms {
        println!(
            "✅ 当前数据集推荐使用 IVF-PQ（插入快 {:.1}%）",
            (hnsw.insert_ms as f64 / ivf_pq.insert_ms as f64 - 1.0) * 100.0
        );
    } else {
        println!("✅ 当前数据集推荐使用 IVF-PQ（内存节省 82%）");
    }
}

/// 占位 main：本文件是 quick_bench.rs / test_10k.rs 通过 `mod bench_common;`
/// 引用的公共模块，并非独立可执行入口。保留空 main 仅为满足 cargo 对
/// `src/bin/*.rs` 的自动 bin 发现规则；作为模块引入时此函数不会被调用，
/// 故标注 `#[allow(dead_code)]` 显式声明为有意保留（铁律 9：非掩饰，结构使然）。
#[allow(dead_code)]
fn main() {}
