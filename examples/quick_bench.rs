// 简化的多引擎对比测试（直接生成数据）
#[path = "support/bench_common.rs"]
mod bench_common;
use bench_common::{print_comparison, run_hnsw_bench, run_ivf_pq_bench};

fn main() {
    println!("=== PKS-DB 多引擎对比测试 ===\n");

    let n = 5_000;
    let dim = 128;

    println!("生成 {} 条测试数据...", n);
    let data: Vec<(u64, Vec<f32>)> = (0..n)
        .map(|i| {
            let vec: Vec<f32> = (0..dim)
                .map(|j| ((i * dim + j) as f32 * 0.001).sin())
                .collect();
            (i as u64, vec)
        })
        .collect();
    println!("✅ 生成完成\n");

    let hnsw = run_hnsw_bench(&data, dim);
    let ivf_pq = run_ivf_pq_bench(&data);
    print_comparison(n, &hnsw, &ivf_pq);

    println!("\n✅ 测试完成！");
}
