#![cfg(feature = "gpu")]
//! A1 决策 benchmark：比较 GPU L2 距离的三条路径吞吐——
//!   one_shot (`batch_distance_l2`，整批单次上传+单次 dispatch)
//!   chunked_seq (`batch_distance_l2_chunked`，逐块顺序 submit_and_wait)
//!   pipelined (`batch_distance_l2_pipelined`，双缓冲 upload[i] ∥ compute[i-1])
//!
//! 目的：决定是否把 `batch_distance_l2_pipelined` 接入主路径（按 size 阈值路由），
//! 即 A1 的"接入前判断是否负优化"。
//!
//! 跑：`cargo test --test distance_pipeline_perf_tests -- --ignored --nocapture`

use std::time::Instant;

use pks_db::storage::gpu::types::GpuContext;

fn make_data(n: usize, dim: usize, seed: u32) -> Vec<f32> {
    (0..(n * dim))
        .map(|i| {
            let s = (i as u32).wrapping_mul(seed.wrapping_add(2654435761));
            (s % 1000) as f32 / 1000.0
        })
        .collect()
}

/// 计时一个距离路径：返回单次调用平均毫秒。warmup 1 次 + 计时 iters 次。
fn time_path<F: Fn() -> Vec<f32>>(label: &str, n: usize, iters: u32, f: F) -> f64 {
    let _ = f(); // warmup（首次含 GPU 路径建立开销，不计入）
    let start = Instant::now();
    for _ in 0..iters {
        let _ = f();
    }
    let elapsed = start.elapsed().as_secs_f64();
    let per_call_ms = elapsed / iters as f64 * 1000.0;
    let mvecs = n as f64 / (elapsed / iters as f64) / 1e6;
    println!(
        "  {:<13} n={:<8} avg={:8.2} ms/call   吞吐={:7.2} M vec/s",
        label, n, per_call_ms, mvecs
    );
    per_call_ms
}

#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU（A1 接入前决策 benchmark）"]
fn compare_distance_paths_throughput() {
    let ctx = GpuContext::new().expect("GPU 初始化失败");
    let dim = 128usize;
    let chunk = 8192usize;
    let iters = 5u32;

    println!(
        "\n=== A1: GPU L2 距离路径吞吐对比 (dim={}, chunk={}, iters={}, GPU={}) ===",
        dim,
        chunk,
        iters,
        std::env::var("GPU_NAME").unwrap_or_default()
    );
    println!("判定：pipelined 是否在 large size 下明显 < one_shot 且 < chunked_seq？");

    for &n in &[50_000usize, 500_000] {
        println!(
            "\n--- n = {} 向量 ({} MiB data) ---",
            n,
            n * dim * 4 / (1024 * 1024)
        );
        let query = vec![0.5f32; dim];
        let data = make_data(n, dim, 7);

        let one = time_path("one_shot", n, iters, || {
            ctx.batch_distance_l2(&query, &data, dim).unwrap()
        });
        let chunked = time_path("chunked_seq", n, iters, || {
            ctx.batch_distance_l2_chunked(&query, &data, dim, chunk)
                .unwrap()
        });
        let piped = time_path("pipelined", n, iters, || {
            ctx.batch_distance_l2_pipelined(&query, &data, dim, chunk)
                .unwrap()
        });

        let baseline = one.min(chunked);
        let verdict = if piped < baseline * 0.90 {
            "✅ pipelined 明显更快（>10%）→ 建议接入"
        } else if piped > baseline * 1.20 {
            "❌ pipelined 明显更慢（负优化）→ 不接入"
        } else {
            "➖ 差距不显著（±10~20%）→ 暂不接入，保留实验性"
        };
        println!("  → n={} 判定: {}", n, verdict);
    }
}
