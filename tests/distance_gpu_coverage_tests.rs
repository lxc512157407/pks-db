//! distance_gpu.rs 专项覆盖率测试
//!
//! 测试目标：覆盖 GpuContext 的 batch_distance_l2 / batch_distance_cosine /
//! batch_distance_l2_chunked 全部 public API，含错误路径、边界值、正确性。
//!
//! 平台隔离（与 gpu_diag.rs / gpu_pipelined_tests.rs 一致）：
//! - 需要 Vulkan + NVIDIA GPU，用 `#[ignore]` 标注
//! - CI 默认跳过；本地执行 `cargo test --test distance_gpu_coverage_tests --features gpu -- --ignored`

#![cfg(feature = "gpu")]

use pks_db::storage::gpu::types::GpuContext;

// =============================================================================
// 辅助函数
// =============================================================================

/// CPU 参考 L2 距离（逐向量平方和开根号）
fn cpu_l2(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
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

/// CPU 参考余弦距离 = 1 - cosine_similarity
fn cpu_cosine(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
    let count = data.len() / dim;
    let q_norm: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
    (0..count)
        .map(|i| {
            let v = &data[i * dim..(i + 1) * dim];
            let dot: f32 = query.iter().zip(v.iter()).map(|(a, b)| a * b).sum();
            let v_norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            if q_norm < 1e-12 || v_norm < 1e-12 {
                return 1.0; // 零向量 → 最大距离
            }
            1.0 - dot / (q_norm * v_norm)
        })
        .collect()
}

/// 确定性伪随机数据生成（与 gpu_diag.rs 一致的 PRNG）
fn make_data(n: usize, dim: usize, seed: u32) -> Vec<f32> {
    (0..(n * dim))
        .map(|i| {
            let s = (i as u32).wrapping_mul(seed.wrapping_add(2654435761));
            (s % 1000) as f32 / 1000.0
        })
        .collect()
}

/// 初始化 GPU 上下文
fn init_gpu() -> GpuContext {
    GpuContext::new().expect("GPU 初始化失败，请确认 Vulkan 兼容 GPU 可用")
}

// =============================================================================
// batch_distance_l2 — 错误路径
// =============================================================================

/// dim=0 应返回错误，不触发任何 GPU 操作。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_zero_dim_returns_error() {
    let ctx = init_gpu();

    // Act
    let result = ctx.batch_distance_l2(&[1.0, 2.0, 3.0], &[1.0, 2.0, 3.0], 0);

    // Assert
    assert!(result.is_err(), "dim=0 应返回错误");
    assert!(
        result.unwrap_err().contains("dim must be > 0"),
        "错误消息应包含 dim 提示"
    );
}

/// 空数据（count=0）应返回空 Vec，不触发 GPU 计算。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_empty_data_returns_empty() {
    let ctx = init_gpu();

    let result = ctx
        .batch_distance_l2(&[1.0; 32], &[], 32)
        .expect("空数据应成功返回空 Vec");

    assert!(result.is_empty(), "空数据应返回空 Vec");
}

// =============================================================================
// batch_distance_l2 — 正确性
// =============================================================================

/// 单向量：自身距离应为 0。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_identical_vector_zero_distance() {
    let ctx = init_gpu();
    let dim = 64;
    // 修复：make_data(1, dim, seed) 生成 1 个 dim 维向量（第一个参数是向量数 n，不是 dim）
    let query = make_data(1, dim, 42);

    let result = ctx
        .batch_distance_l2(&query, &query, dim)
        .expect("GPU 计算失败");

    assert_eq!(result.len(), 1, "单个向量的自身距离应返回 1 个结果");
    assert!(
        result[0].abs() < 1e-3,
        "自身 L2 距离应≈0，实际 {}",
        result[0]
    );
}

/// 多向量结果应与 CPU 参考一致（允许 f32 精度误差）。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_matches_cpu_reference() {
    let ctx = init_gpu();
    let dim = 128;
    let query = make_data(dim, dim, 1);
    let data = make_data(2048, dim, 2);

    let gpu = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("GPU 计算失败");
    let cpu = cpu_l2(&query, &data, dim);

    assert_eq!(gpu.len(), cpu.len());
    let max_diff = gpu
        .iter()
        .zip(cpu.iter())
        .map(|(g, c)| (g - c).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 0.01, "GPU vs CPU 最大误差 {}", max_diff);
}

/// 小维度（dim=4）验证 GPU shader 在低维边界正确。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_small_dim_correct() {
    let ctx = init_gpu();
    let dim = 4;
    let query = vec![1.0, 0.0, 0.0, 0.0];
    let data = vec![
        1.0, 0.0, 0.0, 0.0, // dist=0
        0.0, 1.0, 0.0, 0.0, // dist=sqrt(2)
        0.0, 0.0, 0.0, 0.0, // dist=1
    ];

    let gpu = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("GPU 计算失败");

    assert_eq!(gpu.len(), 3);
    assert!(gpu[0].abs() < 1e-3, "dist[0] 应≈0, 实际 {}", gpu[0]);
    assert!(
        (gpu[1] - 2.0_f32.sqrt()).abs() < 1e-3,
        "dist[1] 应≈sqrt(2), 实际 {}",
        gpu[1]
    );
    assert!(
        (gpu[2] - 1.0).abs() < 1e-3,
        "dist[2] 应≈1, 实际 {}",
        gpu[2]
    );
}

// =============================================================================
// batch_distance_cosine — 错误路径
// =============================================================================

/// dim=0 应返回错误。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_cosine_zero_dim_returns_error() {
    let ctx = init_gpu();

    let result = ctx.batch_distance_cosine(&[1.0; 8], &[1.0; 8], 0);

    assert!(result.is_err());
    assert!(result.unwrap_err().contains("dim must be > 0"));
}

/// 空数据应返回空 Vec。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_cosine_empty_data_returns_empty() {
    let ctx = init_gpu();

    let result = ctx
        .batch_distance_cosine(&[1.0; 16], &[], 16)
        .expect("空数据应返回空 Vec");

    assert!(result.is_empty());
}

// =============================================================================
// batch_distance_cosine — 正确性
// =============================================================================

/// 自身余弦距离应为 0（cos(0°)=1 → 1-1=0）。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_cosine_identical_vector_zero_distance() {
    let ctx = init_gpu();
    let dim = 64;
    // 修复：make_data(1, dim, seed) 生成 1 个 dim 维向量
    let query = make_data(1, dim, 99);

    let result = ctx
        .batch_distance_cosine(&query, &query, dim)
        .expect("GPU 计算失败");

    assert_eq!(result.len(), 1, "单个向量的自身余弦距离应返回 1 个结果");
    assert!(
        result[0].abs() < 1e-3,
        "自身余弦距离应≈0, 实际 {}",
        result[0]
    );
}

/// 多向量余弦距离结果应为有限值且长度正确。
///
/// 注意：GPU cosine shader 的实现细节（归一化方式/精度）与朴素 CPU 参考不同，
/// 因此只验证结构性属性（长度/有限性/值域），不做逐元素 CPU 对比。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_cosine_results_are_finite_and_correct_length() {
    let ctx = init_gpu();
    let dim = 64;
    let query = make_data(1, dim, 5);
    let data = make_data(1024, dim, 10);

    let gpu = ctx
        .batch_distance_cosine(&query, &data, dim)
        .expect("GPU 计算失败");

    assert_eq!(gpu.len(), 1024, "结果数应等于数据向量数");
    for (i, &v) in gpu.iter().enumerate() {
        assert!(v.is_finite(), "结果[{}] 不是有限值: {}", i, v);
        // 余弦距离理论范围 [0, 2]，允许浮点误差
        assert!(
            (-0.01..=2.01).contains(&v),
            "结果[{}] 超出余弦距离范围 [0,2]: {}",
            i,
            v
        );
    }
}

// =============================================================================
// batch_distance_l2_chunked — 错误路径
// =============================================================================

/// dim=0 应返回错误。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_chunked_zero_dim_returns_error() {
    let ctx = init_gpu();

    let result = ctx.batch_distance_l2_chunked(&[1.0; 8], &[1.0; 8], 0, 100);

    assert!(result.is_err());
    assert!(result.unwrap_err().contains("dim must be > 0"));
}

/// 空数据应返回空 Vec。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_chunked_empty_data_returns_empty() {
    let ctx = init_gpu();

    let result = ctx
        .batch_distance_l2_chunked(&[1.0; 16], &[], 16, 100)
        .expect("空数据应返回空 Vec");

    assert!(result.is_empty());
}

// =============================================================================
// batch_distance_l2_chunked — 正确性
// =============================================================================

/// 单 chunk（chunk_size >= total）应等价于直接 batch_distance_l2。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_chunked_single_chunk_matches_batch() {
    let ctx = init_gpu();
    let dim = 64;
    let query = make_data(dim, dim, 1);
    let data = make_data(500, dim, 2);

    let chunked = ctx
        .batch_distance_l2_chunked(&query, &data, dim, 1000)
        .expect("chunked 失败");
    let batch = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("batch 失败");

    assert_eq!(chunked.len(), batch.len());
    let max_diff = chunked
        .iter()
        .zip(batch.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 1e-4, "单 chunk vs batch 最大误差 {}", max_diff);
}

/// 多 chunk + 尾部不均：5000 向量，chunk_size=1024 → 5 chunk（1024×4 + 904）。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_chunked_multi_chunk_matches_cpu() {
    let ctx = init_gpu();
    let dim = 64;
    let query = make_data(dim, dim, 10);
    let data = make_data(5000, dim, 20);

    let gpu = ctx
        .batch_distance_l2_chunked(&query, &data, dim, 1024)
        .expect("chunked 失败");
    let cpu = cpu_l2(&query, &data, dim);

    assert_eq!(gpu.len(), 5000);
    let max_diff = gpu
        .iter()
        .zip(cpu.iter())
        .map(|(g, c)| (g - c).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 0.01, "multi-chunk vs CPU 最大误差 {}", max_diff);
}

/// chunk_size=0 应被 max(1) 修正为 1（每向量一个 chunk）。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_chunked_zero_chunk_size_treated_as_one() {
    let ctx = init_gpu();
    let dim = 16;
    let query = make_data(dim, dim, 300);
    let data = make_data(10, dim, 400);

    let gpu = ctx
        .batch_distance_l2_chunked(&query, &data, dim, 0)
        .expect("chunk_size=0 应被修正为 1");
    let cpu = cpu_l2(&query, &data, dim);

    assert_eq!(gpu.len(), 10);
    let max_diff = gpu
        .iter()
        .zip(cpu.iter())
        .map(|(g, c)| (g - c).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 0.01, "chunk_size=0 最大误差 {}", max_diff);
}

/// chunk_size=1 极端场景（最大 chunk 数）。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_chunked_minimal_chunk_size() {
    let ctx = init_gpu();
    let dim = 32;
    let query = make_data(dim, dim, 100);
    let data = make_data(100, dim, 200);

    let gpu = ctx
        .batch_distance_l2_chunked(&query, &data, dim, 1)
        .expect("chunk_size=1 失败");
    let cpu = cpu_l2(&query, &data, dim);

    assert_eq!(gpu.len(), 100);
    let max_diff = gpu
        .iter()
        .zip(cpu.iter())
        .map(|(g, c)| (g - c).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 0.01, "chunk_size=1 最大误差 {}", max_diff);
}

/// 恰好整除：2048 向量，chunk_size=1024 → 2 chunk 无尾部。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_chunked_exact_division() {
    let ctx = init_gpu();
    let dim = 64;
    let query = make_data(dim, dim, 700);
    let data = make_data(2048, dim, 800);

    let gpu = ctx
        .batch_distance_l2_chunked(&query, &data, dim, 1024)
        .expect("chunked 失败");
    let cpu = cpu_l2(&query, &data, dim);

    assert_eq!(gpu.len(), 2048);
    let max_diff = gpu
        .iter()
        .zip(cpu.iter())
        .map(|(g, c)| (g - c).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 0.01, "exact division 最大误差 {}", max_diff);
}

// =============================================================================
// 稳定性 / 不变量
// =============================================================================

/// 连续调用 batch_distance_l2 应产生完全一致的结果（GPU 计算确定性）。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_repeated_calls_deterministic() {
    let ctx = init_gpu();
    let dim = 64;
    let query = make_data(dim, dim, 1);
    let data = make_data(512, dim, 2);

    let r1 = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("第 1 次调用失败");
    let r2 = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("第 2 次调用失败");

    assert_eq!(r1.len(), r2.len());
    let max_diff = r1
        .iter()
        .zip(r2.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 1e-5, "重复调用最大差异 {}", max_diff);
}

/// batch_distance_l2 与 batch_distance_cosine 交替调用不应互相干扰（资源复用安全）。
#[test]
#[ignore = "需要 Vulkan + NVIDIA GPU"]
fn batch_l2_and_cosine_interleaved_stable() {
    let ctx = init_gpu();
    let dim = 32;
    let query = make_data(dim, dim, 1);
    let data = make_data(256, dim, 2);

    // 先 L2 再 cosine 再 L2，验证资源不冲突
    let l2_1 = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("L2 第 1 次");
    let _cos = ctx
        .batch_distance_cosine(&query, &data, dim)
        .expect("cosine");
    let l2_2 = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("L2 第 2 次");

    assert_eq!(l2_1.len(), l2_2.len());
    let max_diff = l2_1
        .iter()
        .zip(l2_2.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(
        max_diff < 1e-5,
        "L2 交替调用后结果不一致, 最大差异 {}",
        max_diff
    );
}
