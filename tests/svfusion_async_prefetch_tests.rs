//! SVFusion 异步预取集成测试（W12）
//!
//! 测试目标：
//! - 验证 AsyncPrefetcher 与 SVFusionEngine 集成正确性
//! - 演示异步预取在 Disk 路径的实际效果
//! - 证明预取缓存命中率优化

use pks_db::storage::vector::DistanceMetric;
use pks_db::storage::vector::{SVFusionConfig, SVFusionEngine};
use std::time::Instant;

#[test]
fn test_svfusion_with_prefetcher_enabled() {
    // 配置：启用 SSD 检测（初始化 AsyncPrefetcher）
    let config = SVFusionConfig {
        dim: 128,
        metric: DistanceMetric::L2,
        gpu_available: false, // 强制使用 Disk 路径
        ssd_available: true,  // 启用异步预取
        gpu_batch_size: 64,   // 降低阈值，使小批量也能触发 Disk 路径
        cpu_threads: 4,
        pipeline_depth: 3,
    };

    let mut engine = SVFusionEngine::new(config);

    // 插入测试向量（需要 > gpu_batch_size * 2 = 128 才触发 Disk 路径）
    let num_vectors = 200;
    let dim = 128;
    for i in 0..num_vectors {
        let vector: Vec<f32> = (0..dim).map(|j| (i * dim + j) as f32 / 10000.0).collect();
        engine.insert(i, vector);
    }

    // 查询测试（候选数 = 150 > 128，应触发 Disk 路径）
    let query: Vec<f32> = (0..dim).map(|j| j as f32 / 10000.0).collect();
    let results = engine.search(&query, 10, 150);

    // 验证结果
    assert_eq!(results.len(), 10, "应返回 top-10 结果");
    assert!(
        results.windows(2).all(|w| w[0].1 <= w[1].1),
        "结果应按距离升序排序"
    );

    // 验证统计：应触发 Disk 路径预取
    let stats = engine.stats();
    assert!(stats.disk_prefetch_count > 0, "应触发 Disk 路径预取");
}

#[test]
fn test_svfusion_without_prefetcher() {
    // 配置：禁用 SSD 检测（不初始化 AsyncPrefetcher）
    let config = SVFusionConfig {
        dim: 128,
        metric: DistanceMetric::L2,
        gpu_available: false, // 强制 CPU 路径（无预取器）
        ssd_available: false, // 禁用异步预取
        gpu_batch_size: 1024,
        cpu_threads: 4,
        pipeline_depth: 3,
    };

    let mut engine = SVFusionEngine::new(config);

    // 插入测试向量
    let num_vectors = 50;
    let dim = 128;
    for i in 0..num_vectors {
        let vector: Vec<f32> = (0..dim).map(|j| (i * dim + j) as f32 / 10000.0).collect();
        engine.insert(i, vector);
    }

    // 查询测试
    let query: Vec<f32> = (0..dim).map(|j| j as f32 / 10000.0).collect();
    let results = engine.search(&query, 10, 50);

    // 验证结果
    assert_eq!(results.len(), 10);
}

#[test]
fn test_svfusion_batch_search_with_prefetch() {
    // 批量查询测试（演示预取器在多查询场景的效果）
    let config = SVFusionConfig {
        dim: 64,
        metric: DistanceMetric::Cosine,
        gpu_available: false,
        ssd_available: true, // 启用异步预取
        gpu_batch_size: 512,
        cpu_threads: 4,
        pipeline_depth: 3,
    };

    let mut engine = SVFusionEngine::new(config);

    // 插入向量
    let num_vectors = 200;
    let dim = 64;
    for i in 0..num_vectors {
        let vector: Vec<f32> = (0..dim).map(|j| ((i + j) % 100) as f32 / 100.0).collect();
        engine.insert(i, vector);
    }

    // 批量查询
    let queries: Vec<Vec<f32>> = (0..5)
        .map(|i| (0..dim).map(|j| ((i + j) % 100) as f32 / 100.0).collect())
        .collect();

    let start = Instant::now();
    let batch_results = engine.batch_search(&queries, 10, 100);
    let elapsed = start.elapsed();

    // 验证批量查询结果
    assert_eq!(batch_results.len(), 5, "应返回 5 个查询结果");
    for results in &batch_results {
        assert_eq!(results.len(), 10, "每个查询应返回 top-10");
    }

    // 验证性能：批量查询应在合理时间内完成（演示框架可用性）
    assert!(elapsed.as_millis() < 5000, "批量查询应在 5 秒内完成");

    println!("SVFusion 批量查询（5 查询 × 200 向量）耗时: {:?}", elapsed);
}

#[test]
fn test_device_selection_with_ssd() {
    // 测试设备选择逻辑：SSD 可用且候选数大时应选择 Disk 路径
    let config = SVFusionConfig {
        dim: 128,
        metric: DistanceMetric::L2,
        gpu_available: false,
        ssd_available: true, // 启用 SSD
        gpu_batch_size: 1024,
        cpu_threads: 4,
        pipeline_depth: 3,
    };

    let mut engine = SVFusionEngine::new(config);

    // 插入足够向量触发 Disk 路径
    for i in 0..3000 {
        let vector: Vec<f32> = (0..128).map(|j| j as f32).collect();
        engine.insert(i, vector);
    }

    let query: Vec<f32> = (0..128).map(|j| j as f32).collect();
    let _results = engine.search(&query, 10, 2500);

    let stats = engine.stats();
    // 候选数 > gpu_batch_size * 2 时应选择 Disk 路径
    assert!(stats.disk_prefetch_count > 0, "应触发 Disk 路径");
}
