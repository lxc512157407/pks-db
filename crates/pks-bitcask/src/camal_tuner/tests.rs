use super::*;

#[test]
fn test_bitcask_params_default() {
    let p = BitcaskParams::default();
    assert_eq!(p.region_size_mb, 64);
    assert_eq!(p.gc_threshold_regions, 4);
}

#[test]
fn test_workload_default() {
    let w = WorkloadProfile::default();
    assert!(w.write_ratio > 0.0 && w.write_ratio < 1.0);
}

#[test]
fn test_cost_model_basic() {
    let model = CostModel::new(CostWeights::default());
    let params = BitcaskParams::default();
    let cost = model.estimate(&params, &WorkloadProfile::default());
    // Bitcask 写放大恒 >= 1.0（append 基础开销）
    assert!(cost.write_amp >= 1.0);
    assert!(cost.read_amp > 0.0);
    assert!(cost.space_amp >= 1.0);
    assert!(cost.total_cost > 0.0);
}

#[test]
fn test_cost_model_small_region_better_read_amp() {
    let model = CostModel::new(CostWeights::default());
    let wl = WorkloadProfile {
        read_ratio: 0.8,
        range_ratio: 0.5,
        write_ratio: 0.1,
        ..Default::default()
    };

    let small_region = BitcaskParams {
        region_size_mb: 8,
        ..Default::default()
    };
    let large_region = BitcaskParams {
        region_size_mb: 128,
        ..Default::default()
    };

    let cost_small = model.estimate(&small_region, &wl);
    let cost_large = model.estimate(&large_region, &wl);

    // 小 region 读放大应低于大 region（ZoneMap 更精确 + Active 全扫描短）
    assert!(cost_small.read_amp < cost_large.read_amp);
}

#[test]
fn test_cost_model_low_gc_threshold_better_space_amp() {
    let model = CostModel::new(CostWeights::default());
    let wl = WorkloadProfile {
        update_frequency: 0.5,
        ..Default::default()
    };

    let low_gc = BitcaskParams {
        gc_threshold_regions: 2,
        ..Default::default()
    };
    let high_gc = BitcaskParams {
        gc_threshold_regions: 16,
        ..Default::default()
    };

    let cost_low = model.estimate(&low_gc, &wl);
    let cost_high = model.estimate(&high_gc, &wl);

    // 低 GC 阈值 → 空间放大更小（快速回收旧版本）
    assert!(cost_low.space_amp < cost_high.space_amp);
}

#[test]
fn test_cost_model_large_batch_better_write_amp() {
    let model = CostModel::new(CostWeights::default());
    let wl = WorkloadProfile {
        write_ratio: 0.8,
        ..Default::default()
    };

    let small_batch = BitcaskParams {
        batch_buffer_kb: 64,
        ..Default::default()
    };
    let large_batch = BitcaskParams {
        batch_buffer_kb: 4096,
        ..Default::default()
    };

    let cost_small = model.estimate(&small_batch, &wl);
    let cost_large = model.estimate(&large_batch, &wl);

    // 大缓冲 → batch_efficiency 更低 → 写放大更低
    assert!(cost_large.write_amp <= cost_small.write_amp);
}

#[test]
fn test_camal_tuner_basic() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let _suggestions = tuner.tune_round();

    assert!(tuner.round() == 1);
    assert!(tuner.history().len() > 1);
}

#[test]
fn test_camal_auto_tune() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let result = tuner.auto_tune(3);

    assert!(tuner.round() == 3);
    assert!(tuner.history().len() > 5);
    assert!(result.params.region_size_mb > 0);
}

#[test]
fn test_camal_write_heavy_prefers_large_region() {
    let wl = WorkloadProfile {
        write_ratio: 0.9,
        read_ratio: 0.05,
        range_ratio: 0.05,
        update_frequency: 0.1,
        ..Default::default()
    };
    let mut tuner = CamalTuner::new(wl, CostWeights::default());
    tuner.auto_tune(3);

    // 写密集场景应倾向大 region（rotate 少）
    assert!(tuner.best_params().region_size_mb >= 32);
}

#[test]
fn test_camal_read_heavy_prefers_small_region() {
    let wl = WorkloadProfile {
        write_ratio: 0.1,
        read_ratio: 0.5,
        range_ratio: 0.4,
        update_frequency: 0.1,
        ..Default::default()
    };
    let mut tuner = CamalTuner::new(wl, CostWeights::default());
    tuner.auto_tune(3);

    // 读密集+范围查询多 → 小 region（ZoneMap 精确）
    assert!(tuner.best_params().region_size_mb <= 32);
}

#[test]
fn test_camal_high_update_prefers_low_gc() {
    let wl = WorkloadProfile {
        write_ratio: 0.6,
        read_ratio: 0.3,
        range_ratio: 0.1,
        update_frequency: 0.7,
        ..Default::default()
    };
    let mut tuner = CamalTuner::new(wl, CostWeights::default());
    tuner.auto_tune(3);

    // 更新频繁 → 低 GC 阈值（快速回收空间）
    assert!(tuner.best_params().gc_threshold_regions <= 8);
}

#[test]
fn test_camal_record_observation() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let initial_cost = tuner.best_cost();

    let good_params = BitcaskParams {
        region_size_mb: 16,
        gc_threshold_regions: 4,
        batch_buffer_kb: 1024,
        flush_interval_ms: 5,
        ..Default::default()
    };
    tuner.record_observation(good_params.clone(), initial_cost * 0.5);

    assert!(tuner.best_cost() < initial_cost);
    assert_eq!(tuner.best_params().region_size_mb, 16);
}

#[test]
fn test_camal_summary() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    tuner.auto_tune(2);

    let summary = tuner.summary();
    assert_eq!(summary.rounds, 2);
    assert!(summary.configs_explored > 3);
}

#[test]
fn test_camal_multiple_tuning_cycles() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let initial_cost = tuner.best_cost();

    for _ in 0..5 {
        tuner.tune_round();
    }

    assert!(tuner.best_cost() <= initial_cost);
    assert!(tuner.round() == 5);
}

#[test]
fn test_camal_improvement_nonnegative() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let result = tuner.auto_tune(5);

    // 调优后的成本不应比初始更差
    assert!(result.improvement_pct >= 0.0 || result.improvement_pct.is_nan());
}
