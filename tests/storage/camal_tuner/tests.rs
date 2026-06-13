use pks_db::storage::camal_tuner::{LsmParams, CompactionStyle, WorkloadProfile, CostWeights, CostModel, CamalTuner};

#[test]
fn test_lsm_params_default() {
    let p = LsmParams::default();
    assert_eq!(p.size_ratio, 10);
    assert_eq!(p.compaction_style, CompactionStyle::Leveled);
}

#[test]
fn test_workload_default() {
    let w = WorkloadProfile::default();
    assert!((w.write_ratio + w.read_ratio + w.range_ratio - 1.0).abs() < 0.01);
}

#[test]
fn test_cost_model_leveled() {
    let model = CostModel::new(CostWeights::default());
    let params = LsmParams {
        size_ratio: 10,
        compaction_style: CompactionStyle::Leveled,
        ..Default::default()
    };
    let cost = model.estimate(&params, &WorkloadProfile::default());
    assert!(cost.write_amp > 0.0);
    assert!(cost.read_amp > 0.0);
    assert!(cost.total_cost > 0.0);
}

#[test]
fn test_cost_model_tiered_lower_write_amp() {
    let model = CostModel::new(CostWeights::default());
    let leveled = LsmParams {
        compaction_style: CompactionStyle::Leveled,
        ..Default::default()
    };
    let tiered = LsmParams {
        compaction_style: CompactionStyle::Tiered,
        ..Default::default()
    };
    let wl = WorkloadProfile::default();

    let cost_leveled = model.estimate(&leveled, &wl);
    let cost_tiered = model.estimate(&tiered, &wl);

    // Tiered 写放大应低于 Leveled
    assert!(cost_tiered.write_amp < cost_leveled.write_amp);
}

#[test]
fn test_camal_tuner_basic() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let _suggestions = tuner.tune_round();

    // 至少应该探索一些候选
    assert!(tuner.round() == 1);
    assert!(tuner.history().len() > 1);
}

#[test]
fn test_camal_auto_tune() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let result = tuner.auto_tune(3);

    assert!(tuner.round() == 3);
    assert!(tuner.history().len() > 5);
    assert!(result.params.size_ratio > 0);
}

#[test]
fn test_camal_write_heavy() {
    let wl = WorkloadProfile {
        write_ratio: 0.9,
        read_ratio: 0.1,
        range_ratio: 0.0,
        ..Default::default()
    };
    let mut tuner = CamalTuner::new(wl, CostWeights::default());
    tuner.auto_tune(3);

    // 写密集场景应倾向 Tiered 或 Hybrid
    assert!(matches!(
        tuner.best_params().compaction_style,
        CompactionStyle::Tiered | CompactionStyle::Hybrid
    ));
}

#[test]
fn test_camal_read_heavy() {
    let wl = WorkloadProfile {
        write_ratio: 0.1,
        read_ratio: 0.8,
        range_ratio: 0.1,
        ..Default::default()
    };
    let mut tuner = CamalTuner::new(wl, CostWeights::default());
    tuner.auto_tune(3);

    // 读密集场景应倾向 Leveled
    assert_eq!(tuner.best_params().compaction_style, CompactionStyle::Leveled);
}

#[test]
fn test_camal_record_observation() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let initial_cost = tuner.best_cost();

    let good_params = LsmParams {
        size_ratio: 4,
        compaction_style: CompactionStyle::Tiered,
        memtable_size: 128 * 1024 * 1024,
        block_size: 8192,
        bloom_bits_per_key: 14,
    };
    tuner.record_observation(good_params.clone(), initial_cost * 0.5);

    assert!(tuner.best_cost() < initial_cost);
    assert_eq!(tuner.best_params().size_ratio, 4);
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
fn test_cost_model_fifo() {
    let model = CostModel::new(CostWeights::default());
    let params = LsmParams {
        compaction_style: CompactionStyle::Fifo,
        ..Default::default()
    };
    let cost = model.estimate(&params, &WorkloadProfile::default());
    assert_eq!(cost.write_amp, 1.0);
    assert_eq!(cost.space_amp, 2.0);
}

#[test]
fn test_camal_bloom_impact() {
    let model = CostModel::new(CostWeights::default());
    let wl = WorkloadProfile {
        write_ratio: 0.1,
        read_ratio: 0.9,
        ..Default::default()
    };

    let low_bloom = LsmParams {
        bloom_bits_per_key: 5,
        ..Default::default()
    };
    let high_bloom = LsmParams {
        bloom_bits_per_key: 20,
        ..Default::default()
    };

    let cost_low = model.estimate(&low_bloom, &wl);
    let cost_high = model.estimate(&high_bloom, &wl);

    // 高 bloom bits 应降低读放大
    assert!(cost_high.read_amp < cost_low.read_amp);
}

#[test]
fn test_camal_multiple_tuning_cycles() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let initial_cost = tuner.best_cost();

    // 多轮调优应逐步改善
    for _ in 0..5 {
        tuner.tune_round();
    }

    assert!(tuner.best_cost() <= initial_cost);
    assert!(tuner.round() == 5);
}

#[test]
fn test_compaction_style_display() {
    assert_eq!(format!("{}", CompactionStyle::Leveled), "leveled");
    assert_eq!(format!("{}", CompactionStyle::Tiered), "tiered");
    assert_eq!(format!("{}", CompactionStyle::Fifo), "fifo");
}
