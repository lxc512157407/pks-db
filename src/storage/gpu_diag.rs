//! GPU 流水线综合验证测试（通过 gpu_diag 通道运行，绕过 gpu_pipelined_tests 的 pdb collision）
//!
//! --- 审计备注（Bitcask 模块 🔴-6） ---
//! 本文件所有测试均标记 `#[ignore]`，原因：需要 Vulkan + NVIDIA GPU 硬件环境，
//! CI 环境无 GPU，运行会直接失败。如需验证 GPU 路径，手动运行：
//!   cargo test --features gpu -- --ignored
#![cfg(feature = "gpu")]

use crate::storage::gpu::types::GpuContext;

/// CPU 参考 L2 距离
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

fn make_data(n: usize, dim: usize, seed: u32) -> Vec<f32> {
    (0..(n * dim))
        .map(|i| {
            let s = (i as u32).wrapping_mul(seed.wrapping_add(2654435761));
            (s % 1000) as f32 / 1000.0
        })
        .collect()
}

/// 测试 1：pipelined 基本正确性 + 对比 CPU
#[test]
#[ignore]
fn diag_pipelined_correctness() {
    let ctx = GpuContext::new().expect("GPU init");
    let dim = 64;
    let query = make_data(dim, dim, 10);
    let data = make_data(5000, dim, 20);
    let gpu = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1024)
        .expect("pipelined");
    let cpu = cpu_l2(&query, &data, dim);
    assert_eq!(gpu.len(), cpu.len());
    let max_diff = gpu
        .iter()
        .zip(cpu.iter())
        .map(|(g, c)| (g - c).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 0.01, "max_diff={}", max_diff);
}

/// 测试 2：空数据
#[test]
#[ignore]
fn diag_pipelined_empty() {
    let ctx = GpuContext::new().expect("GPU init");
    let result = ctx
        .batch_distance_l2_pipelined(&[1.0; 32], &[], 32, 1024)
        .unwrap();
    assert!(result.is_empty());
}

/// 测试 3：尾部不均 chunk（2500 / 1024 = 2 full + 452 tail）
#[test]
#[ignore]
fn diag_pipelined_uneven_tail() {
    let ctx = GpuContext::new().expect("GPU init");
    let dim = 32;
    let query = make_data(dim, dim, 100);
    let data = make_data(2500, dim, 200);
    let gpu = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1024)
        .expect("pipelined");
    let cpu = cpu_l2(&query, &data, dim);
    assert_eq!(gpu.len(), 2500);
    // 验证尾部 chunk（452 个）
    for i in 2048..2500 {
        assert!(
            (gpu[i] - cpu[i]).abs() < 0.01,
            "tail[{}] gpu={} cpu={}",
            i,
            gpu[i],
            cpu[i]
        );
    }
}

/// 测试 4：chunk_size=1 极端情况
#[test]
#[ignore]
fn diag_pipelined_chunk_size_1() {
    let ctx = GpuContext::new().expect("GPU init");
    let dim = 16;
    let query = make_data(dim, dim, 300);
    let data = make_data(10, dim, 400);
    let gpu = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1)
        .expect("pipelined");
    let cpu = cpu_l2(&query, &data, dim);
    assert_eq!(gpu.len(), 10);
    for (i, (g, c)) in gpu.iter().zip(cpu.iter()).enumerate() {
        assert!((g - c).abs() < 0.01, "[{}] gpu={} cpu={}", i, g, c);
    }
}

/// 测试 5：10 chunk 流水线排空
#[test]
#[ignore]
fn diag_pipelined_ten_chunks() {
    let ctx = GpuContext::new().expect("GPU init");
    let dim = 128;
    let query = make_data(dim, dim, 500);
    let data = make_data(10240, dim, 600);
    let gpu = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 1024)
        .expect("pipelined");
    let cpu = cpu_l2(&query, &data, dim);
    assert_eq!(gpu.len(), 10240);
    for &i in &[0, 1, 1023, 1024, 2047, 2048, 5120, 9215, 10239] {
        assert!(
            (gpu[i] - cpu[i]).abs() < 0.01,
            "sample[{}] gpu={} cpu={}",
            i,
            gpu[i],
            cpu[i]
        );
    }
}

/// 测试 6：重复调用稳定性
#[test]
#[ignore]
fn diag_pipelined_repeated_stable() {
    let ctx = GpuContext::new().expect("GPU init");
    let dim = 64;
    let query = make_data(dim, dim, 700);
    let data = make_data(2048, dim, 800);
    let r1 = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 512)
        .expect("call 1");
    let r5 = ctx
        .batch_distance_l2_pipelined(&query, &data, dim, 512)
        .expect("call 5");
    assert_eq!(r1.len(), r5.len());
    let max_diff = r1
        .iter()
        .zip(r5.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 1e-4, "repeated max_diff={}", max_diff);
}

/// 测试 7：batch_distance_l2（预存路径）也能正常工作（验证 device lost 修复）
#[test]
#[ignore]
fn diag_batch_l2_correctness() {
    let ctx = GpuContext::new().expect("GPU init");
    let dim = 64;
    let query = make_data(dim, dim, 1);
    let data = make_data(1024, dim, 2);
    let gpu = ctx
        .batch_distance_l2(&query, &data, dim)
        .expect("batch_distance_l2");
    let cpu = cpu_l2(&query, &data, dim);
    assert_eq!(gpu.len(), cpu.len());
    let max_diff = gpu
        .iter()
        .zip(cpu.iter())
        .map(|(g, c)| (g - c).abs())
        .fold(0.0_f32, f32::max);
    assert!(max_diff < 0.01, "batch max_diff={}", max_diff);
}

/// 测试 8：batch_distance_cosine（预存路径）device lost 修复验证
#[test]
#[ignore]
fn diag_batch_cosine_correctness() {
    let ctx = GpuContext::new().expect("GPU init");
    let dim = 64;
    let query = make_data(dim, dim, 1);
    let data = make_data(1024, dim, 2);
    let gpu = ctx
        .batch_distance_cosine(&query, &data, dim)
        .expect("batch_distance_cosine");
    assert_eq!(gpu.len(), 1024);
}
