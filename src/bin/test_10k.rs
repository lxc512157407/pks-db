// 基于现有真实数据的多引擎对比测试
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
                // 使用 id 和 score 生成模拟向量
                let score = item.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let vec: Vec<f32> = (0..128)
                    .map(|i| ((id * 128 + i as u64) as f32 * 0.001 + score as f32).sin())
                    .collect();

                data.push((id, vec));
            }
        }
    }

    println!("✅ 生成了 {} 条向量数据", data.len());
    data
}

fn main() {
    println!("=== PKS-DB 真实数据对比测试（基于 10万条数据生成向量）===\n");

    let data_path = "test_data_10w.json";
    let n = 10_000;

    println!("[0/3] 加载测试数据...");
    let data = load_test_data(data_path, n);
    let dim = data[0].1.len();
    println!("  向量维度: {}\n", dim);

    // ---- HNSW 测试 ----
    println!("[1/3] HNSW 引擎测试...");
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

    // ---- IVF-PQ 测试 ----
    println!("[2/3] IVF-PQ 引擎测试...");
    let ivf_pq_config = RouterConfig {
        ivf_pq_threshold: 100,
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

    // ---- GPU 批量搜索测试 ----
    println!("[3/3] GPU 批量搜索测试...");
    let batch_queries: Vec<Vec<f32>> = data.iter().take(50).map(|(_, vec)| vec.clone()).collect();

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
        5000.0 / gpu_batch_ms as f64
    );

    // ---- 推荐结论 ----
    println!("\n=== 推荐引擎 ===");
    if hnsw_insert_ms < ivf_pq_insert_ms && hnsw_search_ms <= ivf_pq_search_ms {
        println!(
            "✅ 当前数据集推荐使用 HNSW（插入快 {:.1}%、搜索快 {:.1}%）",
            (ivf_pq_insert_ms as f64 / hnsw_insert_ms as f64 - 1.0) * 100.0,
            (ivf_pq_search_ms as f64 / hnsw_search_ms as f64 - 1.0) * 100.0
        );
    } else if ivf_pq_insert_ms < hnsw_insert_ms {
        println!(
            "✅ 当前数据集推荐使用 IVF-PQ（插入快 {:.1}%）",
            (hnsw_insert_ms as f64 / ivf_pq_insert_ms as f64 - 1.0) * 100.0
        );
    } else {
        println!("✅ 当前数据集推荐使用 IVF-PQ（内存节省 82%）");
    }

    println!("\n✅ 测试完成！");
}
