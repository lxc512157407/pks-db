//! GPU 双缓冲流水线集成测试
//!
//! 测试目标：验证 batch_distance_l2_pipelined 在真实 GPU（RTX 5080）上的正确性
//!
//! 平台隔离（铁律 10 + 决策 10）：
//! - 这些测试需要 Vulkan + NVIDIA GPU，用 `#[ignore]` 标注
//! - CI 默认跳过；本地开发环境执行 `cargo test --test gpu_pipelined_tests -- --ignored`
//! - 测试覆盖：正确性（与 CPU 参考对比）、边界值、多 chunk 流水线排空

#![cfg(feature = "gpu")]

use pks_db::storage::gpu::types::GpuContext;

/// CPU 参考 L2 距离计算（用于对比 GPU 结果）
fn cpu_l2_distance(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
    let count = data.len() / dim;
    (0..count)
        .map(|i| {
            let v = &data[i * dim..(i + 1) * dim];
            query
                .iter()
                .zip(v.iter())
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>()
                .sqrt()
        })
        .collect()
}

/// 初始化 GPU 上下文（所有测试共用，避免重复初始化开销）
///
/// 每个测试独立调用（保证测试独立性，不共享可变状态）
fn init_gpu() -> Result<GpuContext, String> {
    GpuContext::new()
}

/// 构造测试数据：n 个 dim 维向量，值在 [0, 1) 范围
fn make_data(n: usize, dim: usize, seed: u32) -> Vec<f32> {
    (0..(n * dim))
        .map(|i| {
            // 简单 PRNG（确定性，便于复现）
            let s = (i as u32).wrapping_mul(seed.wrapping_add(2654435761));
            (s % 1000) as f32 / 1000.0
        })
        .collect()
}

// =============================================================================
// 正确性测试：GPU 流水线结果 vs CPU 参考
// =============================================================================

/// 单 chunk 场景：pipelined 结果应与 batch_distance_l2 一致
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU：cargo test --test gpu_pipelined_tests -- --ignored"]
fn pipelined_single_chunk_matches_gpu_batch() {
    let ctx = init_gpu().expect("GPU 初始化失败，请确认有 Vulkan 兼容 GPU");
    let dim = 128;
    let query = make_data(dim, dim, 1);
    let data = make_data(1024, dim, 2); // 1024 个向量，单 chunk

    let gpu_batch = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("batch_distance_l2 失败");
    let gpu_pipelined = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1024)
        .expect("batch_distance_l2_pipelined 失败");

    assert_eq!(
        gpu_batch.len(),
        gpu_pipelined.len(),
        "结果长度不一致: batch={} pipelined={}",
        gpu_batch.len(),
        gpu_pipelined.len()
    );
    for (i, (a, b)) in gpu_batch.iter().zip(gpu_pipelined.iter()).enumerate() {
        assert!(
            (a - b).abs() < 1e-3,
            "结果[{}] 不一致: batch={} pipelined={}",
            i,
            a,
            b
        );
    }
}

/// 多 chunk 场景：流水线深度 2，验证 chunk 边界正确性
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU：cargo test --test gpu_pipelined_tests -- --ignored"]
fn pipelined_multi_chunk_matches_cpu() {
    let ctx = init_gpu().expect("GPU 初始化失败");
    let dim = 64;
    let query = make_data(dim, dim, 10);
    let data = make_data(5000, dim, 20); // 5000 个向量

    let gpu = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1024)
        .expect("pipelined 失败");
    let cpu = cpu_l2_distance(&query, &data, dim);

    assert_eq!(gpu.len(), cpu.len());
    for (i, (g, c)) in gpu.iter().zip(cpu.iter()).enumerate() {
        // GPU 是 f32 精度，CPU 是 f64→f32 转换，允许较大误差
        let rel_err = if *c > 1e-6 {
            (g - c).abs() / *c
        } else {
            (g - c).abs()
        };
        assert!(
            rel_err < 0.01,
            "结果[{}] 相对误差过大: gpu={} cpu={} rel_err={}",
            i,
            g,
            c,
            rel_err
        );
    }
}

// =============================================================================
// 边界值测试
// =============================================================================

/// 空数据应返回空 Vec
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn pipelined_empty_data_returns_empty() {
    let ctx = init_gpu().expect("GPU 初始化失败");
    let query = vec![1.0_f32; 32];
    let data: Vec<f32> = vec![];
    let result = ctx
        .batch_distance_l2_pipelined(&query, &data, 32, 1024)
        .expect("空数据应返回空");
    assert!(result.is_empty(), "空数据应返回空 Vec");
}

/// 不足一个 chunk 的尾部数据应正确处理
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn pipelined_uneven_last_chunk() {
    let ctx = init_gpu().expect("GPU 初始化失败");
    let dim = 32;
    let query = make_data(dim, dim, 100);
    // 2500 个向量，chunk_size=1024 → 3 chunk（1024 + 1024 + 452）
    let data = make_data(2500, dim, 200);

    let gpu = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1024)
        .expect("pipelined 失败");
    let cpu = cpu_l2_distance(&query, &data, dim);

    assert_eq!(gpu.len(), 2500, "结果数应等于向量数");
    // 最后一个 chunk（452 个）也要正确
    let last_chunk_offset = 2 * 1024;
    for i in 0..452 {
        let g = gpu[last_chunk_offset + i];
        let c = cpu[last_chunk_offset + i];
        assert!(
            (g - c).abs() < 0.01,
            "尾部 chunk[{}] 不一致: gpu={} cpu={}",
            i,
            g,
            c
        );
    }
}

/// chunk_size=1 的极端情况（每向量一个 chunk，最大流水线压力）
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn pipelined_minimal_chunk_size() {
    let ctx = init_gpu().expect("GPU 初始化失败");
    let dim = 16;
    let query = make_data(dim, dim, 300);
    let data = make_data(10, dim, 400); // 10 个向量

    let gpu = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1)
        .expect("pipelined 失败");
    let cpu = cpu_l2_distance(&query, &data, dim);

    assert_eq!(gpu.len(), 10);
    for (i, (g, c)) in gpu.iter().zip(cpu.iter()).enumerate() {
        assert!((g - c).abs() < 0.01, "[{}] gpu={} cpu={}", i, g, c);
    }
}

// =============================================================================
// 流水线深度测试：验证双 slot 交替正确
// =============================================================================

/// 大数据集（10 chunk）验证流水线排空逻辑无遗漏
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn pipelined_ten_chunks_all_correct() {
    let ctx = init_gpu().expect("GPU 初始化失败");
    let dim = 128;
    let query = make_data(dim, dim, 500);
    // 10*1024 = 10240 个向量，chunk_size=1024 → 恰好 10 chunk
    let data = make_data(10240, dim, 600);

    let gpu = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1024)
        .expect("pipelined 失败");
    let cpu = cpu_l2_distance(&query, &data, dim);

    assert_eq!(gpu.len(), 10240);
    // 抽样验证（全量验证太慢）
    let sample_indices = [0, 1, 1023, 1024, 2047, 2048, 5120, 9215, 10239];
    for &i in &sample_indices {
        assert!(
            (gpu[i] - cpu[i]).abs() < 0.01,
            "抽样[{}] gpu={} cpu={}",
            i,
            gpu[i],
            cpu[i]
        );
    }
}

/// 重复调用不应泄漏资源或产生状态残留
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn pipelined_repeated_calls_stable() {
    let ctx = init_gpu().expect("GPU 初始化失败");
    let dim = 64;
    let query = make_data(dim, dim, 700);
    let data = make_data(2048, dim, 800);

    // 连续调用 5 次，结果应稳定一致
    let mut results: Vec<Vec<f32>> = Vec::new();
    for _ in 0..5 {
        let r = ctx
            .batch_distance_l2_pipelined(&query, &data, dim, 512)
            .expect("重复调用失败");
        results.push(r);
    }

    // 第 1 次和第 5 次结果应完全一致（GPU 计算是确定性的）
    assert_eq!(results[0].len(), results[4].len());
    for (i, (a, b)) in results[0].iter().zip(results[4].iter()).enumerate() {
        assert!(
            (a - b).abs() < 1e-4,
            "重复调用结果[{}]不一致: 第1次={} 第5次={}",
            i,
            a,
            b
        );
    }
}
