// 基于现有真实数据的多引擎对比测试
#[path = "support/bench_common.rs"]
mod bench_common;
use bench_common::{print_comparison, run_hnsw_bench, run_ivf_pq_bench};
use std::fs::File;
use std::io::BufReader;

fn load_test_data(path: &str, limit: usize) -> Vec<(u64, Vec<f32>)> {
    let file = File::open(path).expect("无法打开数据文件");
    let reader = BufReader::new(file);
    let value: serde_json::Value = serde_json::from_reader(reader).expect("无法解析 JSON");

    let mut data = Vec::new();

    if let Some(items) = value.as_array() {
        for item in items.iter().take(limit) {
            if let Some(id) = item.get("id").and_then(|v| v.as_u64()) {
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

    let hnsw = run_hnsw_bench(&data, dim);
    let ivf_pq = run_ivf_pq_bench(&data);
    print_comparison(n, &hnsw, &ivf_pq);

    println!("\n✅ 测试完成！");
}
