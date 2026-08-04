// 简化的多引擎对比测试
use pks_db::storage::vector::{RouterConfig, VectorStore};
use std::time::Instant;

fn main() {
    println!("=== PKS-DB 多引擎对比测试 ===\n");

    let dim = 128;
    let n = 1_000; // 测试 1000 条

    // ---- HNSW 测试 ----
    println!("[1/3] HNSW 引擎测试...");
    let mut hnsw_store = VectorStore::new(dim);
    let hnsw_start = Instant::now();
    for i in 0..n {
        let vec: Vec<f32> = (0..dim).map(|j| (i * dim + j) as f32 * 0.001).collect();
        hnsw_store.insert(i as u64, vec, None);
    }
    let hnsw_insert_ms = hnsw_start.elapsed().as_millis();
    println!(
        "  插入 {} 条: {} ms ({:.1} ops/s)",
        n,
        hnsw_insert_ms,
        n as f64 * 1000.0 / hnsw_insert_ms as f64
    );

    // HNSW 搜索
    let query: Vec<f32> = (0..dim).map(|i| i as f32 * 0.001).collect();
    let hnsw_search_start = Instant::now();
    for _ in 0..100 {
        hnsw_store.search(&query, 10);
    }
    let hnsw_search_ms = hnsw_search_start.elapsed().as_millis();
    println!(
        "  搜索 K=10 ×100: {} ms ({:.1} ops/s)",
        hnsw_search_ms,
        100000.0 / hnsw_search_ms as f64
    );
    println!("  当前引擎: {:?}\n", hnsw_store.engine_type());

    // ---- IVF-PQ 测试（手动启用）----
    println!("[2/3] IVF-PQ 引擎测试...");
    let ivf_pq_config = RouterConfig {
        ivf_pq_threshold: 100, // 低阈值快速切换
        ..Default::default()
    };
    let mut ivf_pq_store = VectorStore::with_router_config(ivf_pq_config);

    let ivf_pq_start = Instant::now();
    for i in 0..n {
        let vec: Vec<f32> = (0..dim).map(|j| (i * dim + j) as f32 * 0.001).collect();
        ivf_pq_store.insert(i as u64, vec, None);
    }
    let ivf_pq_insert_ms = ivf_pq_start.elapsed().as_millis();
    println!(
        "  插入 {} 条: {} ms ({:.1} ops/s)",
        n,
        ivf_pq_insert_ms,
        n as f64 * 1000.0 / ivf_pq_insert_ms as f64
    );

    // IVF-PQ 搜索
    let ivf_pq_search_start = Instant::now();
    for _ in 0..100 {
        ivf_pq_store.search(&query, 10);
    }
    let ivf_pq_search_ms = ivf_pq_search_start.elapsed().as_millis();
    println!(
        "  搜索 K=10 ×100: {} ms ({:.1} ops/s)",
        ivf_pq_search_ms,
        100000.0 / ivf_pq_search_ms as f64
    );
    println!("  当前引擎: {:?}\n", ivf_pq_store.engine_type());

    // ---- GPU 批量搜索测试 ----
    println!("[3/3] GPU 批量搜索测试...");
    let batch_queries: Vec<Vec<f32>> = (0..50)
        .map(|i| (0..dim).map(|j| (i * dim + j) as f32 * 0.001).collect())
        .collect();

    let gpu_start = Instant::now();
    let _results = ivf_pq_store.batch_search(&batch_queries, 10);
    let gpu_batch_ms = gpu_start.elapsed().as_millis();
    println!(
        "  批量搜索 50×K=10: {} ms ({:.1} ops/s)",
        gpu_batch_ms,
        5000.0 / gpu_batch_ms as f64
    );

    // ---- 对比结果 ----
    println!("\n=== 性能对比 ===");
    println!("| 指标 | HNSW | IVF-PQ | 提升 |");
    println!("|------|------|--------|------|");
    println!(
        "| 插入 | {:.1} ops/s | {:.1} ops/s | {:.1}x |",
        n as f64 * 1000.0 / hnsw_insert_ms as f64,
        n as f64 * 1000.0 / ivf_pq_insert_ms as f64,
        ivf_pq_insert_ms as f64 / hnsw_insert_ms as f64
    );
    println!(
        "| 搜索 | {:.1} ops/s | {:.1} ops/s | {:.1}x |",
        100000.0 / hnsw_search_ms as f64,
        100000.0 / ivf_pq_search_ms as f64,
        hnsw_search_ms as f64 / ivf_pq_search_ms as f64
    );
    println!(
        "| 批量 | - | {:.1} ops/s | - |",
        5000.0 / gpu_batch_ms as f64
    );

    println!("\n✅ 多引擎测试完成！");
}
