// 基于真实数据的多引擎对比测试
use pks_db::storage::vector::{RouterConfig, VectorStore};
use std::fs::File;
use std::io::BufReader;
use std::time::Instant;

fn load_test_data(path: &str, limit: usize) -> Vec<(u64, Vec<f32>)> {
    let file = File::open(path).expect("无法打开数据文件");
    let reader = BufReader::new(file);
    let value: serde_json::Value = serde_json::from_reader(reader).expect("无法解析 JSON");

    let mut data = Vec::new();

    if let Some(items) = value.as_array() {
        for item in items.iter().take(limit) {
            if let Some(id) = item.get("id").and_then(|v| v.as_u64()) {
                if let Some(vector) = item.get("vector").and_then(|v| v.as_array()) {
                    let vec: Vec<f32> = vector
                        .iter()
                        .filter_map(|v| v.as_f64())
                        .map(|v| v as f32)
                        .collect();

                    if !vec.is_empty() {
                        data.push((id, vec));
                    }
                }
            }
        }
    }

    println!("✅ 加载了 {} 条真实数据 (来源: {})", data.len(), path);
    data
}

fn main() {
    println!("=== PKS-DB 多引擎对比测试（真实数据）===\n");

    // ---- 加载真实数据 ----
    let data_path = "test_data_10w.json";
    let n = 100_000; // 使用全部 10 万条

    println!("[0/4] 加载测试数据...");
    let data = load_test_data(data_path, n);
    let dim = data[0].1.len();
    println!("  向量维度: {}\n", dim);

    // ---- HNSW 测试 ----
    println!("[1/4] HNSW 引擎测试...");
    let mut hnsw_store = VectorStore::new(dim);

    let hnsw_start = Instant::now();
    for &(id, ref vec) in &data {
        hnsw_store.insert(id, vec.clone(), None);
    }
    let hnsw_insert_ms = hnsw_start.elapsed().as_millis();
    println!(
        "  插入 {} 条: {} ms ({:.1} ops/s)",
        n,
        hnsw_insert_ms,
        n as f64 * 1000.0 / hnsw_insert_ms as f64
    );

    // HNSW 搜索
    let query_vec = data[0].1.clone();
    let hnsw_search_start = Instant::now();
    for _ in 0..100 {
        hnsw_store.search(&query_vec, 10);
    }
    let hnsw_search_ms = hnsw_search_start.elapsed().as_millis();
    println!(
        "  搜索 K=10 ×100: {} ms ({:.1} ops/s)",
        hnsw_search_ms,
        100000.0 / hnsw_search_ms as f64
    );
    println!("  当前引擎: {:?}\n", hnsw_store.engine_type());

    // ---- IVF-PQ 测试（手动启用）----
    println!("[2/4] IVF-PQ 引擎测试...");
    let ivf_pq_config = RouterConfig {
        ivf_pq_threshold: 100, // 低阈值强制启用 IVF-PQ
        ..Default::default()
    };
    let mut ivf_pq_store = VectorStore::with_router_config(ivf_pq_config);

    let ivf_pq_start = Instant::now();
    for &(id, ref vec) in &data {
        ivf_pq_store.insert(id, vec.clone(), None);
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
        ivf_pq_store.search(&query_vec, 10);
    }
    let ivf_pq_search_ms = ivf_pq_search_start.elapsed().as_millis();
    println!(
        "  搜索 K=10 ×100: {} ms ({:.1} ops/s)",
        ivf_pq_search_ms,
        100000.0 / ivf_pq_search_ms as f64
    );
    println!("  当前引擎: {:?}\n", ivf_pq_store.engine_type());

    // ---- GPU 批量搜索测试 ----
    println!("[3/4] GPU 批量搜索测试...");
    let batch_queries: Vec<Vec<f32>> = data.iter().take(100).map(|(_, vec)| vec.clone()).collect();

    let gpu_start = Instant::now();
    let _results = ivf_pq_store.batch_search(&batch_queries, 10);
    let gpu_batch_ms = gpu_start.elapsed().as_millis();
    println!(
        "  批量搜索 100×K=10: {} ms ({:.1} ops/s)",
        gpu_batch_ms,
        10000.0 / gpu_batch_ms as f64
    );

    // ---- 内存占用估算 ----
    println!("[4/4] 内存占用估算...");
    let hnsw_memory_per_vec = (dim * 4) as f64 * 1.5; // 原始向量 + 图结构
    let ivf_pq_memory_per_vec = 8.0; // 8 字节 PQ 码
    println!(
        "  HNSW 内存: ~{:.1} MB",
        hnsw_memory_per_vec * n as f64 / 1024.0 / 1024.0
    );
    println!(
        "  IVF-PQ 内存: ~{:.1} MB",
        ivf_pq_memory_per_vec * n as f64 / 1024.0 / 1024.0
    );
    println!(
        "  节省: {:.1}%\n",
        (1.0 - ivf_pq_memory_per_vec / hnsw_memory_per_vec) * 100.0
    );

    // ---- 对比结果 ----
    println!("=== 性能对比 ===");
    println!("| 指标 | HNSW | IVF-PQ | HNSW/IVF-PQ |");
    println!("|------|------|--------|-------------|");
    println!(
        "| 插入 | {:.1} ops/s | {:.1} ops/s | {:.2}x |",
        n as f64 * 1000.0 / hnsw_insert_ms as f64,
        n as f64 * 1000.0 / ivf_pq_insert_ms as f64,
        ivf_pq_insert_ms as f64 / hnsw_insert_ms as f64
    );
    println!(
        "| 搜索 | {:.1} ops/s | {:.1} ops/s | {:.2}x |",
        100000.0 / hnsw_search_ms as f64,
        100000.0 / ivf_pq_search_ms as f64,
        ivf_pq_search_ms as f64 / hnsw_search_ms as f64
    );
    println!(
        "| 批量搜索 | - | {:.1} ops/s | - |",
        10000.0 / gpu_batch_ms as f64
    );

    // ---- 推荐场景 ----
    println!("\n=== 引擎推荐 ===");
    if hnsw_insert_ms < ivf_pq_insert_ms && hnsw_search_ms <= ivf_pq_search_ms {
        println!("✅ 当前数据集推荐使用 HNSW（插入快、搜索快）");
    } else if ivf_pq_insert_ms < hnsw_insert_ms {
        println!("✅ 当前数据集推荐使用 IVF-PQ（插入快）");
    } else {
        println!(
            "✅ 当前数据集推荐使用 IVF-PQ（内存节省 {:.1}%）",
            (1.0 - ivf_pq_memory_per_vec / hnsw_memory_per_vec) * 100.0
        );
    }

    println!("\n✅ 多引擎测试完成！");
}
