//! GPTuner 专项覆盖测试（铁律 16/17）
//!
//! 覆盖 src/storage/vector/gptuner.rs 全部 public API：
//! - GPTuner::new / GPTunerConfig::default
//! - recommend（4 数据量级 × 4 修正因子 × RL 初始化 3 路径）
//! - feedback（无 RL / 稳定 / recall_drop / latency_spike 4 路径）
//! - get_best_params（空 / 无 RL / 混合 RL 3 路径）
//! - stats（初始 / 推荐后）
//! - compute_confidence 间接覆盖（数据量 / 维度 / 历史 / RL 4 加法分支 + cap）

use pks_db::storage::vector::{
    DatasetProfile, GPTuner, GPTunerConfig, GPTunerStats, QueryObservation, TunableParam,
    TuningRecommendation,
};

/// 简洁 DatasetProfile 构造器（growth_rate/has_ssd 不影响 recommend 逻辑，固定填充）
fn dp(vc: usize, dim: usize, lat: f32, rec: f32, sel: f32, mem: usize) -> DatasetProfile {
    DatasetProfile {
        vector_count: vc,
        dimensions: dim,
        avg_query_latency_us: lat,
        target_recall: rec,
        filter_selectivity: sel,
        growth_rate: 0,
        has_ssd: true,
        memory_mb: mem,
    }
}

// ═══════════════════════════════════════════════════════════════
// GPTunerConfig::default + GPTuner::new 初始状态
// ═══════════════════════════════════════════════════════════════

/// 验证默认配置的三个字段值（rl_warmup_steps 经 M55 修复为 5）
#[test]
fn config_default_values_match_expected() {
    let cfg = GPTunerConfig::default();
    assert!(cfg.enable_rl_finetune, "默认应启用 RL 微调");
    assert_eq!(cfg.rl_warmup_steps, 5, "M55 修复：warmup 步数应为 5");
    assert!(
        (cfg.prior_weight - 0.7).abs() < f32::EPSILON,
        "经验模型权重默认 0.7"
    );
}

/// 新建 tuner 的 stats 应反映完全空的初始状态
#[test]
fn new_tuner_has_empty_initial_stats() {
    let tuner = GPTuner::new(GPTunerConfig::default());
    let s = tuner.stats();
    assert_eq!(s.recommendation_count, 0, "初始无推荐记录");
    assert!(!s.initialized, "初始未初始化 RL");
    assert!(s.best_params.is_empty(), "初始无最优参数");
    assert!(
        (s.last_confidence - 0.0).abs() < f32::EPSILON,
        "初始置信度为 0"
    );
}

// ═══════════════════════════════════════════════════════════════
// recommend — 4 数据量级基础参数
// ═══════════════════════════════════════════════════════════════

/// 小数据集（≤10K）基础参数 ef=50/M=8/nprobe=4，无修正因子触发
#[test]
fn recommend_small_dataset_base_params() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // dim=64(≤128) sel=0.5(≥0.1) mem=1024(≥512) recall=0.9(≤0.95) 全不触发修正
    let r = t.recommend(&dp(10_000, 64, 100.0, 0.9, 0.5, 1024));
    assert_eq!(r.params.get(&TunableParam::EfSearch), Some(&50));
    assert_eq!(r.params.get(&TunableParam::M), Some(&8));
    assert_eq!(r.params.get(&TunableParam::Nprobe), Some(&4));
}

/// 中数据集（10K~100K）基础参数 ef=100/M=16/nprobe=8
#[test]
fn recommend_medium_dataset_base_params() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(50_000, 64, 100.0, 0.9, 0.5, 1024));
    assert_eq!(r.params.get(&TunableParam::EfSearch), Some(&100));
    assert_eq!(r.params.get(&TunableParam::M), Some(&16));
    assert_eq!(r.params.get(&TunableParam::Nprobe), Some(&8));
}

/// 大数据集（100K~1M）基础参数 ef=200/M=24/nprobe=16
#[test]
fn recommend_large_dataset_base_params() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(500_000, 64, 100.0, 0.9, 0.5, 1024));
    assert_eq!(r.params.get(&TunableParam::EfSearch), Some(&200));
    assert_eq!(r.params.get(&TunableParam::M), Some(&24));
    assert_eq!(r.params.get(&TunableParam::Nprobe), Some(&16));
}

/// 超大数据集（>1M）基础参数 ef=400/M=32/nprobe=32
#[test]
fn recommend_huge_dataset_base_params() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(5_000_000, 64, 100.0, 0.9, 0.5, 1024));
    assert_eq!(r.params.get(&TunableParam::EfSearch), Some(&400));
    assert_eq!(r.params.get(&TunableParam::M), Some(&32));
    assert_eq!(r.params.get(&TunableParam::Nprobe), Some(&32));
}

// ═══════════════════════════════════════════════════════════════
// recommend — 4 修正因子（各自独立触发）
// ═══════════════════════════════════════════════════════════════

/// 高维（>128）使 M 增大 50%：base M=8 → ceil(8*1.5)=12
#[test]
fn recommend_high_dim_increases_m_by_half() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(10_000, 200, 100.0, 0.9, 0.5, 1024));
    assert_eq!(
        r.params.get(&TunableParam::M),
        Some(&12),
        "dim=200 应使 M=8*1.5=12"
    );
}

/// 低过滤选择率（<0.1）使 nprobe 翻倍：base nprobe=4 → ceil(4*2.0)=8
#[test]
fn recommend_low_filter_selectivity_doubles_nprobe() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(10_000, 64, 100.0, 0.9, 0.05, 1024));
    assert_eq!(
        r.params.get(&TunableParam::Nprobe),
        Some(&8),
        "sel=0.05 应使 nprobe=4*2=8"
    );
}

/// 低内存（<512MB）使 M 减半：base M=8 → ceil(8*0.5)=4
#[test]
fn recommend_low_memory_halves_m() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(10_000, 64, 100.0, 0.9, 0.5, 256));
    assert_eq!(
        r.params.get(&TunableParam::M),
        Some(&4),
        "mem=256 应使 M=8*0.5=4"
    );
}

/// 高目标召回率（>0.95）使 ef 增大 50%：base ef=50 → ceil(50*1.5)=75
#[test]
fn recommend_high_target_recall_increases_ef() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(10_000, 64, 100.0, 0.97, 0.5, 1024));
    assert_eq!(
        r.params.get(&TunableParam::EfSearch),
        Some(&75),
        "recall=0.97 应使 ef=50*1.5=75"
    );
}

/// 所有修正因子同时触发：大数据 + 高维 + 低选择率 + 低内存 + 高召回
#[test]
fn recommend_all_factors_combined() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // base (400, 32, 32), dim=1.5, filter=2.0, memory=0.5, recall=1.5
    let r = t.recommend(&dp(5_000_000, 256, 100.0, 0.97, 0.05, 256));
    assert_eq!(
        r.params.get(&TunableParam::EfSearch),
        Some(&600),
        "ef=400*1.5=600"
    );
    assert_eq!(
        r.params.get(&TunableParam::M),
        Some(&24),
        "M=ceil(32*1.5*0.5)=24"
    );
    assert_eq!(
        r.params.get(&TunableParam::Nprobe),
        Some(&64),
        "nprobe=ceil(32*2)=64"
    );
}

// ═══════════════════════════════════════════════════════════════
// recommend — RL 初始化 3 路径
// ═══════════════════════════════════════════════════════════════

/// 首次 recommend 且 enable_rl_finetune=true 时初始化 RL（stats.initialized=true）
#[test]
fn recommend_initializes_rl_on_first_call() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    assert!(!t.stats().initialized, "调用前未初始化");
    t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    assert!(t.stats().initialized, "首次 recommend 后应初始化 RL");
}

/// enable_rl_finetune=false 时永不初始化 RL
#[test]
fn recommend_skips_rl_when_disabled() {
    let cfg = GPTunerConfig {
        enable_rl_finetune: false,
        ..Default::default()
    };
    let mut t = GPTuner::new(cfg);
    t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    assert!(!t.stats().initialized, "禁用 RL 时不应初始化");
}

/// 第二次 recommend 不重复初始化 RL（initialized 保持 true，不重置）
#[test]
fn recommend_does_not_reinit_rl_on_second_call() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r1 = t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    let r2 = t.recommend(&dp(100_000, 64, 100.0, 0.9, 0.5, 1024));
    assert!(t.stats().initialized, "仍已初始化");
    assert_eq!(t.stats().recommendation_count, 2, "历史记录 2 条");
    // 两次推荐的基础参数应不同（数据量级不同）
    assert_ne!(
        r1.params.get(&TunableParam::EfSearch),
        r2.params.get(&TunableParam::EfSearch),
        "不同数据量应产生不同 ef"
    );
}

// ═══════════════════════════════════════════════════════════════
// recommend — 推荐结果字段正确性
// ═══════════════════════════════════════════════════════════════

/// rationale 字符串应包含关键指标信息
#[test]
fn recommend_rationale_contains_key_metrics() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(50_000, 128, 200.0, 0.9, 0.3, 2048));
    assert!(r.rationale.contains("维度128"), "rationale 应含维度");
    assert!(r.rationale.contains("ef="), "rationale 应含 ef");
    assert!(r.rationale.contains("M="), "rationale 应含 M");
    assert!(r.rationale.contains("nprobe="), "rationale 应含 nprobe");
}

/// expected_recall 应在 [0.85, 0.99] 范围内且随 ef 增大不减小
#[test]
fn recommend_expected_recall_bounded_and_monotonic() {
    let mut t_small = GPTuner::new(GPTunerConfig::default());
    let r_small = t_small.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024)); // ef=50
    let mut t_huge = GPTuner::new(GPTunerConfig::default());
    let r_huge = t_huge.recommend(&dp(5_000_000, 64, 100.0, 0.97, 0.5, 1024)); // ef=600

    assert!(r_small.expected_recall >= 0.85 && r_small.expected_recall <= 0.99);
    assert!(r_huge.expected_recall >= 0.85 && r_huge.expected_recall <= 0.99);
    assert!(
        r_huge.expected_recall >= r_small.expected_recall,
        "更大 ef 应有更高或相等 expected_recall"
    );
}

/// expected_latency_us 应为正且受 ef 抑制（ef 越大延迟越低）
#[test]
fn recommend_expected_latency_decreases_with_ef() {
    let mut t_s = GPTuner::new(GPTunerConfig::default());
    let r_s = t_s.recommend(&dp(1000, 64, 1000.0, 0.9, 0.5, 1024)); // ef=50
    let mut t_h = GPTuner::new(GPTunerConfig::default());
    let r_h = t_h.recommend(&dp(1000, 64, 1000.0, 0.97, 0.5, 1024)); // ef=75
    assert!(r_s.expected_latency_us > 0.0, "延迟应为正");
    assert!(
        r_h.expected_latency_us <= r_s.expected_latency_us,
        "ef 更大应延迟更低或相等"
    );
}

// ═══════════════════════════════════════════════════════════════
// feedback — 4 路径
// ═══════════════════════════════════════════════════════════════

/// 无 RL（禁用）时 feedback 恒返回 None
#[test]
fn feedback_returns_none_without_rl() {
    let cfg = GPTunerConfig {
        enable_rl_finetune: false,
        ..Default::default()
    };
    let mut t = GPTuner::new(cfg);
    t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    let result = t.feedback(QueryObservation {
        latency_us: 999.0,
        recall: 0.1,
        query_count: 10,
    });
    assert!(result.is_none(), "无 RL 时 feedback 应返回 None");
}

/// 有 RL 且观测值稳定（recall 未降、延迟未飙）时返回 None
#[test]
fn feedback_returns_none_when_stable() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // ef=50 → expected_recall=0.95, expected_latency=100*0.9=90
    let r = t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    let stable = QueryObservation {
        latency_us: r.expected_latency_us, // 等于预期，不飙
        recall: r.expected_recall,         // 等于预期，不降
        query_count: 50,
    };
    assert!(t.feedback(stable).is_none(), "稳定观测不应触发调整");
}

/// recall 低于预期的 90% 时触发 RL 微调，返回 Some 且 rationale 含 "recall"
#[test]
fn feedback_returns_some_on_recall_drop() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // ef=50 → expected_recall=0.95, 阈值=0.95*0.9=0.855
    t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    let drop_obs = QueryObservation {
        latency_us: 50.0, // 不飙
        recall: 0.80,     // < 0.855 触发
        query_count: 100,
    };
    let result = t.feedback(drop_obs);
    assert!(result.is_some(), "recall 下降应触发微调");
    let new_rec = result.unwrap();
    assert!(new_rec.rationale.contains("recall"), "理由应含 recall");
    assert!(new_rec.confidence < 1.0, "微调后置信度应打折（*0.9）");
}

/// 延迟超过预期的 1.5 倍时触发 RL 微调，返回 Some 且 rationale 含 "延迟"
#[test]
fn feedback_returns_some_on_latency_spike() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // ef=50 → expected_latency=100*0.9=90, 阈值=90*1.5=135
    t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    let spike_obs = QueryObservation {
        latency_us: 200.0, // > 135 触发
        recall: 0.95,      // 不降（>= 0.855）
        query_count: 100,
    };
    let result = t.feedback(spike_obs);
    assert!(result.is_some(), "延迟飙升应触发微调");
    let new_rec = result.unwrap();
    assert!(new_rec.rationale.contains("延迟"), "理由应含延迟");
}

/// feedback 触发微调后历史记录应增加
#[test]
fn feedback_appends_history_on_adjustment() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    assert_eq!(t.stats().recommendation_count, 1);
    t.feedback(QueryObservation {
        latency_us: 200.0,
        recall: 0.80,
        query_count: 100,
    });
    assert_eq!(t.stats().recommendation_count, 2, "微调应追加历史记录");
}

// ═══════════════════════════════════════════════════════════════
// get_best_params — 3 路径
// ═══════════════════════════════════════════════════════════════

/// 无推荐记录时 get_best_params 返回空
#[test]
fn get_best_params_empty_without_any_recommend() {
    let t = GPTuner::new(GPTunerConfig::default());
    assert!(t.get_best_params().is_empty(), "无历史时应返回空参数");
}

/// 禁用 RL 时 get_best_params 返回最近一次推荐的原始参数
#[test]
fn get_best_params_returns_last_rec_params_without_rl() {
    let cfg = GPTunerConfig {
        enable_rl_finetune: false,
        ..Default::default()
    };
    let mut t = GPTuner::new(cfg);
    let r = t.recommend(&dp(50_000, 64, 100.0, 0.9, 0.5, 1024));
    let best = t.get_best_params();
    assert_eq!(
        best.get(&TunableParam::EfSearch),
        r.params.get(&TunableParam::EfSearch)
    );
    assert_eq!(best.get(&TunableParam::M), r.params.get(&TunableParam::M));
    assert_eq!(
        best.get(&TunableParam::Nprobe),
        r.params.get(&TunableParam::Nprobe)
    );
}

/// 有 RL 时 get_best_params 返回经验模型与 RL 的加权混合（prior_weight 默认 0.7）。
/// 注意 warmup(5) 会探索性调整 RL 参数，混合值是 prior 与 RL 当前值的加权，
/// 因此只验证参数个数与值域合理性，不断言确切值。
#[test]
fn get_best_params_merges_prior_and_rl() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    t.recommend(&dp(50_000, 64, 100.0, 0.9, 0.5, 1024));
    let best = t.get_best_params();
    assert_eq!(best.len(), 3, "应返回 3 个可调参数");
    // 混合值应在 RL 参数范围内（LiTuneConfig EfSearch [10, 500]）
    let ef = *best.get(&TunableParam::EfSearch).unwrap_or(&0);
    assert!(ef >= 10 && ef <= 500, "混合 ef 应在 [10, 500]，实际 {}", ef);
}

// ═══════════════════════════════════════════════════════════════
// stats — 状态反映
// ═══════════════════════════════════════════════════════════════

/// recommend 后 stats 应反映 initialized=true 和 last_confidence
#[test]
fn stats_reflects_state_after_recommend() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r = t.recommend(&dp(50_000, 64, 100.0, 0.9, 0.5, 1024));
    let s = t.stats();
    assert!(s.initialized, "应已初始化");
    assert_eq!(s.recommendation_count, 1, "应有 1 条记录");
    assert!(
        (s.last_confidence - r.confidence).abs() < f32::EPSILON,
        "last_confidence 应等于推荐置信度"
    );
}

// ═══════════════════════════════════════════════════════════════
// compute_confidence — 间接覆盖各加法分支（通过 recommend 的 confidence 字段）
// ═══════════════════════════════════════════════════════════════

/// 小数据集 + 常见维度（32~256）：confidence = 0.5 + 0.1 = 0.6（首次无历史无 RL）
#[test]
fn confidence_small_data_common_dims_base() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // vector_count=1000(≤100K 不加), dim=64(in [32,256] 加 0.1), 首次无历史无 RL
    let r = t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    assert!(
        (r.confidence - 0.6).abs() < 0.001,
        "小数据+常见维度首次置信度应为 0.6，实际 {}",
        r.confidence
    );
}

/// 大数据集（>100K）置信度加 0.2
#[test]
fn confidence_large_data_adds_bonus() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // vector_count=500K(>100K 加 0.2), dim=64(in range 加 0.1), 首次无历史无 RL
    let r = t.recommend(&dp(500_000, 64, 100.0, 0.9, 0.5, 1024));
    assert!(
        (r.confidence - 0.8).abs() < 0.001,
        "大数据+常见维度首次置信度应为 0.8（0.5+0.2+0.1），实际 {}",
        r.confidence
    );
}

/// 第二次 recommend 时 history 非空（+0.15）且 RL 已初始化（+0.05）
#[test]
fn confidence_second_recommend_adds_history_and_rl_bonus() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024)); // 首次 0.6
    let r2 = t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024)); // 二次
    // 0.5 + 0(小数据) + 0.1(常见维度) + 0.15(历史非空) + 0.05(RL is_some) = 0.8
    assert!(
        (r2.confidence - 0.8).abs() < 0.001,
        "二次推荐置信度应为 0.8（+0.15历史+0.05RL），实际 {}",
        r2.confidence
    );
}

/// 置信度上限为 1.0（所有加分项叠加后不超过 1.0）
#[test]
fn confidence_capped_at_one() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    t.recommend(&dp(500_000, 64, 100.0, 0.9, 0.5, 1024)); // 首次 0.8
    let r2 = t.recommend(&dp(500_000, 64, 100.0, 0.9, 0.5, 1024)); // 二次
    // 0.5 + 0.2(大数据) + 0.1(常见维度) + 0.15(历史) + 0.05(RL) = 1.0
    assert!(
        (r2.confidence - 1.0).abs() < 0.001,
        "全部加分叠加应 cap 在 1.0，实际 {}",
        r2.confidence
    );
}

/// 非常见维度（<32 或 >256）不加分
#[test]
fn confidence_uncommon_dims_no_bonus() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // dim=16(<32 不加), 小数据(不加), 首次无历史无 RL
    let r = t.recommend(&dp(1000, 16, 100.0, 0.9, 0.5, 1024));
    assert!(
        (r.confidence - 0.5).abs() < 0.001,
        "非常见维度首次置信度应为 0.5（仅 base），实际 {}",
        r.confidence
    );
}

// ═══════════════════════════════════════════════════════════════
// push_history — MAX_HISTORY 边界
// ═══════════════════════════════════════════════════════════════

/// 历史记录上限 1000，超过后自动淘汰最旧记录
#[test]
fn history_caps_at_max_entries() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    // 推荐 1002 次，验证不超过 MAX_HISTORY=1000
    for _ in 0..1002 {
        t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    }
    assert!(
        t.stats().recommendation_count <= 1000,
        "历史记录不应超过 1000，实际 {}",
        t.stats().recommendation_count
    );
    assert_eq!(
        t.stats().recommendation_count,
        1000,
        "应恰好为 1000（1002 次 - 2 次淘汰）"
    );
}

// ═══════════════════════════════════════════════════════════════
// TuningRecommendation 结构完整性
// ═══════════════════════════════════════════════════════════════

/// 推荐结果应可 Clone 且 Clone 后字段相等
#[test]
fn recommendation_is_cloneable_and_equal() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let r1 = t.recommend(&dp(1000, 64, 100.0, 0.9, 0.5, 1024));
    let r2 = r1.clone();
    assert_eq!(r1.params, r2.params);
    assert!((r1.confidence - r2.confidence).abs() < f32::EPSILON);
    assert_eq!(r1.rationale, r2.rationale);
}
