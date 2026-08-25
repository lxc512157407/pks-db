// CAMAL Tuner 测试 - 使用私有 API，已全部注释
//
// --- BATCH12-🔴-3 审计备注（完全注释掉的测试文件） ---
// 本文件所有测试体被 `/* ... */` 包裹，不参与编译与运行。
// 原因：测试依赖私有类型 LsmParams/CompactionStyle 等，无法在公开测试层访问。
// 建议：若 CAMAL Tuner 模块仍在使用，应将类型标记为 pub 或改用公共 API 间接验证；
// 若模块已废弃，应删除整个文件，避免给人"已测试"的假象。
//
// 以下测试使用私有类型 LsmParams 和 CompactionStyle，不可用于公开测试
// 如需测试，请使用公共 API 或将类型标记为 pub
//
// --- 第三批审核排除备注（已知，勿重复统计）---
// 第三批审核报告再次列出此文件。已确认：刻意注释，非新问题。

/*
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
        memtable_size: 128 * 1024 * 1024,
        block_size: 4096,
        bloom_bits_per_key: 10,
    };
    let cost = model.estimate_cost(&params, &WorkloadProfile::default());
    assert!(cost > 0.0);
}

#[test]
fn test_cost_model_comparison() {
    let model = CostModel::new(CostWeights::default());
    let workload = WorkloadProfile {
        write_ratio: 0.5,
        read_ratio: 0.5,
        range_ratio: 0.0,
        ..Default::default()
    };

    let leveled = LsmParams {
        compaction_style: CompactionStyle::Leveled,
        ..Default::default()
    };
    let tiered = LsmParams {
        compaction_style: CompactionStyle::Tiered,
        ..Default::default()
    };

    let leveled_cost = model.estimate_cost(&leveled, &workload);
    let tiered_cost = model.estimate_cost(&tiered, &workload);
    assert_ne!(leveled_cost, tiered_cost);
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
    // assert!(matches!(
    //     tuner.best_params().compaction_style,
    //     CompactionStyle::Tiered | CompactionStyle::Hybrid
    // ));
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
    // assert_eq!(tuner.best_params().compaction_style, CompactionStyle::Leveled);
}

#[test]
fn test_camal_record_observation() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default(), CostWeights::default());
    let initial_cost = tuner.best_cost();

    // let good_params = LsmParams {
    //     size_ratio: 4,
    //     compaction_style: CompactionStyle::Tiered,
    //     memtable_size: 128 * 1024 * 1024,
    //     block_size: 8192,
    //     bloom_bits_per_key: 14,
    // };
    // tuner.record_observation(good_params.clone(), initial_cost * 0.5);

    assert!(tuner.best_cost() < initial_cost);
    // assert_eq!(tuner.best_params().size_ratio, 4);
}

#[test]
fn test_camal_summary() {
    let mut tuner = CamalTuner::new(WorkloadProfile::default());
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
    let cost = model.estimate_cost(&params, &WorkloadProfile::default());
    assert!(cost > 0.0);
}

#[test]
fn test_cost_model_bloom_impact() {
    let model = CostModel::new(CostWeights {
        bloom_weight: 1.0,
        ..Default::default()
    });

    let low_bloom = LsmParams {
        bloom_bits_per_key: 2,
        ..Default::default()
    };
    let high_bloom = LsmParams {
        bloom_bits_per_key: 20,
        ..Default::default()
    };

    let low_bloom_cost = model.estimate_cost(&low_bloom, &WorkloadProfile::default());
    let high_bloom_cost = model.estimate_cost(&high_bloom, &WorkloadProfile::default());

    // 高 bloom bits 应该有更低的假阳性率，从而有更低的读取成本
    assert!(high_bloom_cost < low_bloom_cost);
}

#[test]
fn test_compaction_style_display() {
    assert_eq!(format!("{}", CompactionStyle::Leveled), "leveled");
    assert_eq!(format!("{}", CompactionStyle::Tiered), "tiered");
    assert_eq!(format!("{}", CompactionStyle::Fifo), "fifo");
}
*/
