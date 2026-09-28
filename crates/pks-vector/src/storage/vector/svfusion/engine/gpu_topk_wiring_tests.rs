//! §11.58 接线验证：大候选集 merge_results 走 GPU topk 路径，
//! 与 CPU 全排序基线对拍（值-索引序列全等）。

use super::*;
use crate::storage::vector::svfusion::types::SVFusionConfig;

fn gpu_config(dim: usize) -> SVFusionConfig {
    SVFusionConfig {
        dim,
        gpu_available: true,
        ..SVFusionConfig::default()
    }
}

/// ≥4096 候选：GPU topk 路径结果与 CPU 全排序 take(k) 全等
/// （整数间隔值域消除浮点歧义，id 递增天然 tie-break 可对拍）
#[test]
fn merge_results_gpu_path_matches_cpu_baseline() {
    let n = 4200usize; // ≥ TOPK_GPU_MIN_ELEMENTS
    let mut e = SVFusionEngine::new(gpu_config(4));
    // 数轴点 [i,0,0,0]，查询 [0,0,0,0] → 距离 = i（精确 f32，无歧义）
    for i in 0..n as u64 {
        e.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    let k = 7;
    let got = e.search(&[0.0, 0.0, 0.0, 0.0], k, n);
    assert_eq!(got.len(), k);
    // 距离升序 = id 升序（值域无重复）
    for (rank, (id, dist)) in got.iter().enumerate() {
        assert_eq!(*id, rank as u64, "第 {rank} 近应是 id={rank}");
        assert!((*dist - rank as f32).abs() < 1e-4, "距离保真 rank {rank}");
    }
}

/// <4096 候选：低于 GPU 阈值回退 CPU 路径（导航采样非暴力扫，
/// 不锁精确 id——只锁排序正确性结构契约：距离升序 + id 唯一）
#[test]
fn merge_results_below_threshold_cpu_fallback() {
    let n = 100usize;
    let mut e = SVFusionEngine::new(gpu_config(4));
    for i in 0..n as u64 {
        e.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    let got = e.search(&[0.0, 0.0, 0.0, 0.0], 5, n);
    assert_eq!(got.len(), 5);
    assert!(got.windows(2).all(|w| w[0].1 <= w[1].1), "距离升序");
    let mut ids: Vec<u64> = got.iter().map(|(id, _)| *id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 5, "id 唯一");
}
