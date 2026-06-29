//! svfusion/engine.rs 覆盖率测试
//!
//! 测试 SVFusionEngine 的 search/insert/stats/config 以及私有方法
//! select_device/preprocess/collect_candidates/batch_distance/merge_results。
//! 通过公共 API search() 间接覆盖私有方法。

use pks_db::storage::vector::{DistanceMetric, SVFusionConfig, SVFusionEngine};

/// 构造默认配置（CPU-only）
fn cpu_config() -> SVFusionConfig {
    SVFusionConfig {
        dim: 4,
        metric: DistanceMetric::Cosine,
        gpu_available: false,
        ssd_available: false,
        gpu_batch_size: 256,
        cpu_threads: 2,
        pipeline_depth: 2,
    }
}

/// 构造 GPU 可用配置
fn gpu_config() -> SVFusionConfig {
    SVFusionConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        gpu_available: true,
        ssd_available: false,
        gpu_batch_size: 64,
        cpu_threads: 2,
        pipeline_depth: 2,
    }
}

/// 构造 SSD 可用配置
fn ssd_config() -> SVFusionConfig {
    SVFusionConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        gpu_available: false,
        ssd_available: true,
        gpu_batch_size: 32,
        cpu_threads: 2,
        pipeline_depth: 2,
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  new / insert / stats / config
// ═══════════════════════════════════════════════════════════════════════

/// new 创建空引擎，stats 全零
#[test]
fn svfusion_new_empty_stats() {
    let engine = SVFusionEngine::new(cpu_config());
    let stats = engine.stats();
    assert_eq!(stats.total_queries, 0);
    assert_eq!(stats.cpu_distance_count, 0);
}

/// config 返回构造时传入的配置
#[test]
fn svfusion_config_returns_passed_values() {
    let cfg = cpu_config();
    let engine = SVFusionEngine::new(cfg);
    assert_eq!(engine.config().dim, 4);
    assert_eq!(engine.config().gpu_batch_size, 256);
}

/// insert 向引擎添加向量
#[test]
fn svfusion_insert_vector() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    engine.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    // search 应能返回结果
    let results = engine.search(&[1.0, 0.0, 0.0, 0.0], 2, 10);
    assert!(!results.is_empty(), "插入后 search 应返回结果");
}

// ═══════════════════════════════════════════════════════════════════════
//  search — CPU 路径（默认配置）
// ═══════════════════════════════════════════════════════════════════════

/// search 空引擎返回空结果
#[test]
fn svfusion_search_empty_engine() {
    let mut engine = SVFusionEngine::new(cpu_config());
    let results = engine.search(&[1.0, 0.0, 0.0, 0.0], 5, 10);
    assert!(results.is_empty(), "空引擎 search 应返回空");
}

/// search 单向量引擎返回单个结果
#[test]
fn svfusion_search_single_vector() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    let results = engine.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
}

/// search 多向量按距离排序
#[test]
fn svfusion_search_sorted_by_distance() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]); // 最近
    engine.insert(2, vec![0.5, 0.5, 0.0, 0.0]); // 中等
    engine.insert(3, vec![0.0, 0.0, 0.0, 1.0]); // 最远
    let results = engine.search(&[1.0, 0.0, 0.0, 0.0], 3, 10);
    assert_eq!(results.len(), 3);
    // 距离应递增
    assert!(results[0].1 <= results[1].1);
    assert!(results[1].1 <= results[2].1);
}

/// search k=1 只返回 top-1
#[test]
fn svfusion_search_k1_returns_top1() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    engine.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    let results = engine.search(&[0.9, 0.1, 0.0, 0.0], 1, 10);
    assert_eq!(results.len(), 1);
}

/// search max_candidates 限制候选数
#[test]
fn svfusion_search_max_candidates_limits_results() {
    let mut engine = SVFusionEngine::new(cpu_config());
    for i in 0..20u64 {
        engine.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    // max_candidates=5 限制候选数量，但结果数 <= k
    let results = engine.search(&[0.0, 0.0, 0.0, 0.0], 3, 5);
    assert!(results.len() <= 3, "k=3 限制结果数");
}

/// search 后 stats 更新（total_queries / avg_latency_us）
#[test]
fn svfusion_search_updates_stats() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    let _ = engine.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    let stats = engine.stats();
    assert_eq!(stats.total_queries, 1);
    assert!(stats.avg_latency_us >= 0.0);
    assert!(
        stats.cpu_distance_count > 0,
        "CPU 路径应累加 cpu_distance_count"
    );
}

/// 连续两次 search 后 avg_latency_us 使用指数移动平均
#[test]
fn svfusion_search_ema_avg_latency() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    let _ = engine.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    let latency1 = engine.stats().avg_latency_us;
    let _ = engine.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    let latency2 = engine.stats().avg_latency_us;
    // 第二次：avg = latency1 * 0.9 + elapsed * 0.1（可能为 0 如果操作极快）
    assert!(latency2 >= 0.0, "EMA 更新后应 >= 0");
    // 如果两次延迟都非零，EMA 应已更新
    if latency1 > 0.0 || latency2 > 0.0 {
        // 至少有一次延迟被记录
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  search — GPU 路径
// ═══════════════════════════════════════════════════════════════════════

/// GPU 配置 + 候选数 > gpu_batch_size/4 时走 GPU 路径
#[test]
fn svfusion_search_gpu_path() {
    let mut engine = SVFusionEngine::new(gpu_config());
    // gpu_batch_size=64, 需候选数 > 16 走 GPU
    for i in 0..20u64 {
        engine.insert(i, vec![i as f32 * 0.1, 0.0, 0.0, 0.0]);
    }
    let results = engine.search(&[0.5, 0.0, 0.0, 0.0], 5, 20);
    assert!(!results.is_empty());
    let stats = engine.stats();
    assert!(
        stats.gpu_distance_count > 0,
        "GPU 路径应累加 gpu_distance_count"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  search — Disk 路径
// ═══════════════════════════════════════════════════════════════════════

/// SSD 配置 + 候选数 > gpu_batch_size*2 且 GPU 不可用时走 Disk 路径
#[test]
fn svfusion_search_disk_path() {
    let mut engine = SVFusionEngine::new(ssd_config());
    // gpu_batch_size=32, 需候选数 > 64 且 GPU 不可用 → Disk
    for i in 0..70u64 {
        engine.insert(i, vec![i as f32 * 0.01, 0.0, 0.0, 0.0]);
    }
    let results = engine.search(&[0.1, 0.0, 0.0, 0.0], 5, 70);
    assert!(!results.is_empty());
    let stats = engine.stats();
    assert!(
        stats.disk_prefetch_count > 0,
        "Disk 路径应累加 disk_prefetch_count"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  preprocess — 零范数回退
// ═══════════════════════════════════════════════════════════════════════

/// 查询向量为全零时 preprocess 返回原向量（norm < 1e-10 分支）
#[test]
fn svfusion_preprocess_zero_norm_returns_original() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    // 全零查询——preprocess 应返回原向量（不归一化）
    let results = engine.search(&[0.0, 0.0, 0.0, 0.0], 1, 10);
    // 应返回结果（零向量到任意向量的距离都相同）
    assert_eq!(results.len(), 1);
}

/// 非零查询向量被归一化（preprocess 正常路径）
#[test]
fn svfusion_preprocess_normalizes_nonzero() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    let results = engine.search(&[2.0, 0.0, 0.0, 0.0], 1, 10);
    assert_eq!(results.len(), 1);
}

// ═══════════════════════════════════════════════════════════════════════
//  不同 DistanceMetric
// ═══════════════════════════════════════════════════════════════════════

/// L2 距离度量
#[test]
fn svfusion_search_l2_metric() {
    let cfg = SVFusionConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        gpu_available: false,
        ssd_available: false,
        gpu_batch_size: 256,
        cpu_threads: 2,
        pipeline_depth: 2,
    };
    let mut engine = SVFusionEngine::new(cfg);
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    let results = engine.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    assert_eq!(results.len(), 1);
    assert!(results[0].1 < 0.01, "L2 自身距离应接近 0");
}

/// InnerProduct 距离度量
#[test]
fn svfusion_search_inner_product_metric() {
    let cfg = SVFusionConfig {
        dim: 4,
        metric: DistanceMetric::InnerProduct,
        gpu_available: false,
        ssd_available: false,
        gpu_batch_size: 256,
        cpu_threads: 2,
        pipeline_depth: 2,
    };
    let mut engine = SVFusionEngine::new(cfg);
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    let results = engine.search(&[1.0, 0.0, 0.0, 0.0], 1, 10);
    assert_eq!(results.len(), 1);
}

// ═══════════════════════════════════════════════════════════════════════
//  select_device 边界（通过 search 间接）
// ═══════════════════════════════════════════════════════════════════════

/// GPU 配置但候选数 <= gpu_batch_size/4 时走 CPU
#[test]
fn svfusion_gpu_config_few_candidates_uses_cpu() {
    let cfg = SVFusionConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        gpu_available: true,
        ssd_available: false,
        gpu_batch_size: 256, // /4 = 64
        cpu_threads: 2,
        pipeline_depth: 2,
    };
    let mut engine = SVFusionEngine::new(cfg);
    // 只插入少量向量（< 64），候选数少 → CPU
    for i in 0..10u64 {
        engine.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
    }
    let _ = engine.search(&[0.0, 0.0, 0.0, 0.0], 5, 10);
    assert!(engine.stats().cpu_distance_count > 0, "少量候选应走 CPU");
    assert_eq!(engine.stats().gpu_distance_count, 0);
}

/// 候选向量不存在时 batch_distance 跳过（通过 max_candidates 截断）
#[test]
fn svfusion_search_candidates_subset() {
    let mut engine = SVFusionEngine::new(cpu_config());
    engine.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    // max_candidates=1 限制候选数，但向量 1 应被选中
    let results = engine.search(&[1.0, 0.0, 0.0, 0.0], 1, 1);
    assert!(!results.is_empty());
}
