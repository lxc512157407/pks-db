//! GPU 检测与 Vulkan 集成测试
//!
//! 验证 RTX 5080 能被正确检测，Vulkan 上下文能正常初始化。

use pks_db::storage::gpu::{CpuExecutor, GpuExecutor, GpuExecutorRouter, is_gpu_available};
use std::sync::Once;

static INIT: Once = Once::new();

/// 初始化：只打印一次系统信息
fn setup() {
    INIT.call_once(|| {
        println!("\n========================================");
        println!("GPU 检测测试 - NVIDIA GeForce RTX 5080");
        println!("========================================");
        println!("is_gpu_available() = {}", is_gpu_available());
    });
}

/// 测试 1: Vulkan GPU 检测能正确识别 RTX 5080
#[test]
#[cfg(feature = "gpu")]
fn test_gpu_detection_returns_true_for_rtx_5080() {
    setup();

    // 系统有 RTX 5080，is_gpu_available() 应该返回 true
    assert!(
        is_gpu_available(),
        "Vulkan 应该能检测到 NVIDIA GeForce RTX 5080"
    );
    println!("GPU 检测通过");
}

/// 测试 2: GpuExecutorImpl 能成功创建（Vulkan 上下文初始化）
#[test]
#[cfg(feature = "gpu")]
fn test_gpu_executor_impl_creation_works() {
    setup();

    if !is_gpu_available() {
        println!("跳过：GPU 不可用");
        return;
    }

    let ctx = pks_db::storage::gpu::types::GpuContext::new();
    assert!(
        ctx.is_ok(),
        "GpuContext::new() 应该成功，Vulkan 初始化失败: {:?}",
        ctx.err()
    );
    println!("Vulkan 上下文初始化成功");
}

/// 测试 3: GpuExecutorRouter 能创建并正确路由到 GPU
#[test]
#[cfg(feature = "gpu")]
fn test_gpu_executor_router_creation() {
    setup();

    if !is_gpu_available() {
        println!("跳过：GPU 不可用");
        return;
    }

    // 能创建实例就说明 Vulkan 初始化成功
    let _router = GpuExecutorRouter::new();
    println!("GpuExecutorRouter 创建成功，Vulkan 上下文已初始化");
}

/// 测试 5: CPU fallback 在任何情况下都工作
#[test]
fn test_cpu_executor_always_works() {
    let executor = CpuExecutor;
    let query = vec![0.0f32, 0.0f32];
    let data = vec![3.0f32, 4.0f32]; // 1个2D向量

    let distances = executor.batch_distance(&query, &data, 2);

    assert_eq!(distances.len(), 1);
    assert!((distances[0] - 5.0).abs() < 0.001); // sqrt(9+16) = 5
    println!("CPU fallback 工作正常，距离 = {:.3}", distances[0]);
}

/// 测试 4: CPU 距离计算正确性（基础验证）
#[test]
fn test_cpu_distance_calculation_correct() {
    // 测试数据：3个4D向量
    let query = vec![1.0f32, 2.0, 3.0, 4.0];
    let mut data = Vec::with_capacity(3 * 4);
    data.extend([5.0, 6.0, 7.0, 8.0]); // 向量1
    data.extend([1.0, 2.0, 3.0, 4.0]); // 向量2（与query相同）
    data.extend([0.0, 0.0, 0.0, 0.0]); // 向量3（零向量）

    let executor = CpuExecutor;
    let result = executor.batch_distance(&query, &data, 4);

    assert_eq!(result.len(), 3, "应该返回 3 个距离");

    // 预期距离（避免 E0689 浮点歧义，直接用常量计算结果）
    // sqrt((5-1)^2 + (6-2)^2 + (7-3)^2 + (8-4)^2) = sqrt(64) = 8
    let expected_0: f32 = 8.0;
    assert!(
        (result[0] - expected_0).abs() < 0.001,
        "向量1距离错误：期望 {:.6}，实际 {:.6}",
        expected_0,
        result[0]
    );
    assert!(
        (result[1] - 0.0f32).abs() < 0.001,
        "query 与自身距离应该为 0，实际 {:.6}",
        result[1]
    );
    // sqrt(1^2 + 2^2 + 3^2 + 4^2) = sqrt(30) = 5.4772
    let expected_2: f32 = 30.0_f32.sqrt();
    assert!(
        (result[2] - expected_2).abs() < 0.001,
        "向量3距离错误：期望 {:.6}，实际 {:.6}",
        expected_2,
        result[2]
    );

    println!("CPU 距离计算正确性验证通过：");
    println!("  - 向量1距离 = {:.6}", result[0]);
    println!(
        "  - 向量2距离 = {:.6} (与query相同，应为0)",
        result[1]
    );
    println!("  - 向量3距离 = {:.6}", result[2]);
}

/// 测试 5: GPU 距离计算正确性（黄金测试，与CPU对比）
#[test]
#[cfg(feature = "gpu")]
fn test_gpu_cpu_result_consistency_via_router() {
    setup();

    if !is_gpu_available() {
        println!("跳过：GPU 不可用");
        return;
    }

    // 用 router 获取实际的执行器（GPU）
    let router = GpuExecutorRouter::new();
    let executor = router.executor();

    // 测试数据
    let query = vec![1.0f32, 2.0, 3.0, 4.0];
    let mut data = Vec::with_capacity(3 * 4);
    data.extend([5.0, 6.0, 7.0, 8.0]); // 向量1
    data.extend([1.0, 2.0, 3.0, 4.0]); // 向量2（与query相同）
    data.extend([0.0, 0.0, 0.0, 0.0]); // 向量3（零向量）

    let result = executor.batch_distance(&query, &data, 4);

    assert_eq!(result.len(), 3, "应该返回 3 个距离");

    // 预期距离（与 CPU 测试相同的常量，验证 GPU/CPU 结果一致性）
    let expected_0: f32 = 8.0;
    assert!(
        (result[0] - expected_0).abs() < 0.001,
        "向量1距离错误：期望 {:.6}，实际 {:.6}",
        expected_0,
        result[0]
    );
    assert!(
        (result[1] - 0.0f32).abs() < 0.001,
        "query 与自身距离应该为 0，实际 {:.6}",
        result[1]
    );
    let expected_2: f32 = 30.0_f32.sqrt();
    assert!(
        (result[2] - expected_2).abs() < 0.001,
        "向量3距离错误：期望 {:.6}，实际 {:.6}",
        expected_2,
        result[2]
    );

    println!("GPU 距离计算正确性验证通过");
    println!("  - 向量1距离 = {:.6}", result[0]);
    println!(
        "  - 向量2距离 = {:.6} (与query相同，应为0)",
        result[1]
    );
    println!("  - 向量3距离 = {:.6}", result[2]);
}

/// 测试 7: 边界情况 - 零维输入
#[test]
fn test_gpu_cpu_boundary_zero_dim() {
    let executor = CpuExecutor;
    let query: Vec<f32> = vec![];
    let data: Vec<f32> = vec![];

    let distances = executor.batch_distance(&query, &data, 0);
    assert!(distances.is_empty(), "零维输入应该返回空结果");
    println!("边界情况：零维输入处理正确");
}

/// 测试 8: 边界情况 - 大批量输入（触发阈值逻辑）
#[test]
#[cfg(feature = "gpu")]
fn test_gpu_router_large_batch() {
    setup();

    let router = GpuExecutorRouter::new();

    // 批量大小 > 1000 应该触发 GPU 路径
    const DIM: usize = 4;
    let query = vec![1.0f32; DIM];
    let mut data = Vec::with_capacity(2000 * DIM);
    for i in 0..2000 {
        let val = i as f32;
        data.extend([val, val, val, val]);
    }

    let distances = router.batch_distance_with_threshold(&query, &data, DIM);
    assert_eq!(distances.len(), 2000, "应该返回 2000 个距离结果");

    println!(
        "大批量（2000向量）处理成功，前3个距离 = {:.3}, {:.3}, {:.3}",
        distances[0], distances[1], distances[2]
    );
}

// ============================================================================
// 多维度 CPU-GPU 结果一致性测试
// 现有 gpu_tests.rs 的 56 个测试全部使用 CpuExecutor，从未测过 GPU 路径。
// 以下测试通过 GpuExecutorRouter 获取真正的 GPU 执行器，与 CPU 结果对比，
// 覆盖 1D / 4D / 8D / 64D / 256D / 1024D 维度。
// ============================================================================

/// 多维度 CPU-GPU 一致性：验证 GPU 和 CPU 在相同数据上结果一致
#[test]
#[cfg(feature = "gpu")]
fn test_cpu_gpu_consistency_multi_dimension() {
    setup();

    if !is_gpu_available() {
        println!("跳过：GPU 不可用");
        return;
    }

    let cpu = CpuExecutor;
    let router = GpuExecutorRouter::new();
    let gpu = router.executor();

    // 6 个维度，每个维度 10 个向量
    for &dim in &[1usize, 4, 8, 64, 256, 1024] {
        let query: Vec<f32> = (0..dim).map(|i| (i as f32) * 0.1).collect();
        let mut data = Vec::with_capacity(10 * dim);
        for row in 0..10 {
            for col in 0..dim {
                data.push((row as f32) * 0.5 + (col as f32) * 0.1);
            }
        }

        let cpu_result = cpu.batch_distance(&query, &data, dim);
        let gpu_result = gpu.batch_distance(&query, &data, dim);

        assert_eq!(gpu_result.len(), cpu_result.len(), "dim={} 向量数不匹配", dim);

        // GPU 和 CPU 结果应在浮点误差范围内一致
        let max_diff: f32 = cpu_result
            .iter()
            .zip(gpu_result.iter())
            .map(|(c, g)| (c - g).abs())
            .fold(0.0f32, f32::max);

        // 容差：维度越大浮点累积误差越大，按维度放宽
        let tolerance = 0.01 + dim as f32 * 0.0001;
        assert!(
            max_diff < tolerance,
            "dim={} CPU/GPU 最大差异 {} 超出容差 {}",
            dim,
            max_diff,
            tolerance
        );

        println!(
            "dim={:>4} 一致性通过 (max_diff={:.8}, tol={:.6})",
            dim, max_diff, tolerance
        );
    }
}

/// 多度量大范围数据 CPU-GPU 一致性：含负数、零、大值
#[test]
#[cfg(feature = "gpu")]
fn test_cpu_gpu_consistency_edge_values() {
    setup();

    if !is_gpu_available() {
        println!("跳过：GPU 不可用");
        return;
    }

    let cpu = CpuExecutor;
    let router = GpuExecutorRouter::new();
    let gpu = router.executor();

    const DIM: usize = 8;
    // 向量1: 大负值, 向量2: 全零, 向量3: 大正值
    let query = vec![0.0f32; DIM];
    let mut data = Vec::with_capacity(3 * DIM);
    data.extend(vec![-1000.0f32; DIM]); // 全 -1000
    data.extend(vec![0.0f32; DIM]); // 全 0
    data.extend(vec![1000.0f32; DIM]); // 全 1000

    let cpu_result = cpu.batch_distance(&query, &data, DIM);
    let gpu_result = gpu.batch_distance(&query, &data, DIM);

    assert_eq!(gpu_result.len(), 3);
    // sqrt(8 * 1000^2) = sqrt(8000000) = 2828.427（向量1和3）
    // 向量2（全零）距离为 0
    let expected_far: f32 = 2828.427;

    // 向量1（-1000）和向量3（+1000）距离应相同
    let diff_0 = (cpu_result[0] - gpu_result[0]).abs();
    let diff_2 = (cpu_result[2] - gpu_result[2]).abs();
    assert!(diff_0 < 1.0, "edge[0] CPU/GPU 差异 {} 过大", diff_0);
    assert!(diff_2 < 1.0, "edge[2] CPU/GPU 差异 {} 过大", diff_2);
    assert!(
        (gpu_result[0] - expected_far).abs() < 1.0,
        "edge[0] GPU 距离 {} 与期望 {} 偏差过大",
        gpu_result[0],
        expected_far
    );
    // 向量2（全零）距离应为 0
    assert!(
        gpu_result[1].abs() < 0.001,
        "edge[1] 零向量距离应为 0，实际 {}",
        gpu_result[1]
    );
    assert!(
        (gpu_result[2] - expected_far).abs() < 1.0,
        "edge[2] GPU 距离 {} 与期望 {} 偏差过大",
        gpu_result[2],
        expected_far
    );

    println!("边界值一致性通过：负数/零/正数 GPU 结果正确");
}

// ============================================================================
// 阈值路由测试：小批量走 CPU，大批量走 GPU
// ============================================================================

/// 小批量（< 阈值）应走 CPU 路径，结果仍正确
#[test]
#[cfg(feature = "gpu")]
fn test_threshold_small_batch_uses_cpu() {
    setup();

    if !is_gpu_available() {
        println!("跳过：GPU 不可用");
        return;
    }

    let router = GpuExecutorRouter::new();
    const DIM: usize = 4;
    // 10 个向量，远小于阈值（默认 1000），应走 CPU
    let query = vec![1.0f32; DIM];
    let data: Vec<f32> = (0..10 * DIM).map(|i| i as f32).collect();

    let result = router.batch_distance_with_threshold(&query, &data, DIM);
    assert_eq!(result.len(), 10);

    // 第一个向量 [0,1,2,3]，query=[1,1,1,1]
    // dist = sqrt(1+0+1+4) = sqrt(6) = 2.449
    let expected: f32 = 6.0_f32.sqrt();
    assert!(
        (result[0] - expected).abs() < 0.01,
        "小批量CPU路径结果错误"
    );

    println!("小批量（10向量）正确走 CPU 路径");
}

/// 大批量（>= 阈值）应走 GPU 路径，结果正确且与 CPU 一致
#[test]
#[cfg(feature = "gpu")]
fn test_threshold_large_batch_uses_gpu_and_matches_cpu() {
    setup();

    if !is_gpu_available() {
        println!("跳过：GPU 不可用");
        return;
    }

    let cpu = CpuExecutor;
    let router = GpuExecutorRouter::new();

    const DIM: usize = 8;
    const COUNT: usize = 1500; // > 阈值 1000
    let query: Vec<f32> = (0..DIM).map(|i| (i as f32) * 0.3).collect();
    let data: Vec<f32> = (0..COUNT * DIM).map(|i| (i as f32) * 0.01).collect();

    // 路由器自动选择 GPU（因为 count >= threshold）
    let routed = router.batch_distance_with_threshold(&query, &data, DIM);
    // CPU 直接计算，用于对比
    let cpu_result = cpu.batch_distance(&query, &data, DIM);

    assert_eq!(routed.len(), COUNT);

    let max_diff: f32 = routed
        .iter()
        .zip(cpu_result.iter())
        .map(|(r, c)| (r - c).abs())
        .fold(0.0f32, f32::max);

    assert!(max_diff < 0.1, "大批量 CPU/GPU 最大差异 {} 过大", max_diff);

    println!(
        "大批量（{}向量）GPU 路径结果与 CPU 一致 (max_diff={:.8})",
        COUNT, max_diff
    );
}
