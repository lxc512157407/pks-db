//! 自学习引擎持久化快照 DTO（BATCH-42-🔴-1：宪法红线 4「学习状态可序列化可迁移可回滚」）
//!
//! 设计：各学习器的 `snapshot()/restore()` 方法在各自文件内实现（可读私有字段），
//! 本模块只承载**可序列化 DTO**与聚合入口 `SelfLearningSnapshot`（覆盖 `SelfLearningEngine`
//! 全部学习态字段）。落盘/恢复由 pks-engine `learning_persist.rs` 挂在 flush/recover 生命周期。
//!
//! 可回滚 = `restore(Default::default())` 安全降级为冷启动态；roundtrip 测试见文件尾。
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::core::SelfLearningEngine;
use super::es_tune::ConfigObservation;

// ─── 各学习器快照 DTO ─────────────────────────────────────────────

/// ESTune（贝叶斯早停）快照
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct EsTuneSnapshot {
    pub observations: Vec<ConfigObservation>,
    pub best_performance: f32,
    pub early_stop_threshold: f32,
    pub min_segments: usize,
    pub early_stopped_count: u64,
    pub completed_count: u64,
}

/// SEFRQO 单策略统计快照（query_plan.rs StrategyStats 的可序列化镜像）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StrategyStatsSnap {
    pub total_latency: u64,
    pub count: u64,
    pub best_latency: u64,
    pub ewma_latency: f64,
}

/// SEFRQO 查询计划学习器快照
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QueryPlanSnapshot {
    pub strategy_stats: HashMap<u64, HashMap<String, StrategyStatsSnap>>,
    pub insertion_order: Vec<u64>,
    pub max_records: usize,
    pub total_learnings: u64,
    pub ewma_alpha: f32,
}

/// NeurDB 漂移检测器快照
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DriftSnapshot {
    pub accuracy_history: Vec<f32>,
    pub latency_history: Vec<f64>,
    pub data_size_history: Vec<usize>,
    pub accuracy_threshold: f32,
    pub latency_spike_threshold: f64,
    pub window_size: usize,
}

/// ADWIN 自适应窗口检测器快照
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AdwinSnapshot {
    pub window: Vec<f64>,
    pub max_window: usize,
    pub delta: f64,
    pub drift_count: u64,
}

/// DDM 错误率检测器快照
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DdmSnapshot {
    pub n: u64,
    pub p_i: f64,
    pub s_i: f64,
    pub p_min: f64,
    pub s_min: f64,
}

/// λ-Tune 工作负载调参器快照（桶索引不存——恢复时由 rebuild 重建，派生数据）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkloadTunerSnapshot {
    pub history: Vec<WorkloadRecordSnap>,
    pub max_history: usize,
}

/// 单条调参历史（(WorkloadProfile, TuningRecommendation, f32) 的镜像）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkloadRecordSnap {
    pub profile: WorkloadProfileSnap,
    pub recommendation: TuningRecommendationSnap,
    pub actual_perf: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WorkloadProfileSnap {
    pub avg_dim: usize,
    pub avg_k: usize,
    pub filter_ratio: f32,
    pub qps: f32,
    pub total_vectors: usize,
    pub read_ratio: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TuningRecommendationSnap {
    pub ef_search: usize,
    pub nprobe: usize,
    pub batch_size: usize,
    pub cache_size_mb: usize,
    pub algorithm: String,
    pub reason: String,
}

/// Gen-DBA 统一学习器快照（LearningTask 枚举以字符串键承载）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UnifiedLearnerSnapshot {
    pub shared_weights: Vec<f32>,
    pub task_weights: HashMap<String, Vec<f32>>,
    pub learning_rate: f32,
    pub task_train_counts: HashMap<String, u64>,
}

/// MAML 少样本适应器快照
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FewShotSnapshot {
    pub meta_params: Vec<f32>,
    pub inner_lr: f32,
    pub outer_lr: f32,
    pub adapted_count: u64,
    pub meta_train_steps: u64,
}

/// Lethe 可塑性持续学习器快照（知识单元）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LetheSnapshot {
    pub knowledge_units: Vec<KnowledgeUnitSnap>,
    pub max_units: usize,
    pub plasticity_threshold: f32,
    pub distill_strength: f32,
    pub time_step: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct KnowledgeUnitSnap {
    pub task_id: String,
    pub weights: Vec<f32>,
    pub importance: f32,
    pub last_access: u64,
    pub access_count: u64,
}

// ─── 聚合快照（SelfLearningEngine 全量学习态） ────────────────────

/// `SelfLearningEngine` 的完整可序列化快照。
/// 引擎含两份 AdwinDetector/DdmDetector 字段（历史兼容：`adwin_detector`/`ddm_detector`
/// 与 `adwin`/`ddm`）——快照各存一份，恢复各写各的，保持与内存态逐字段一致。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SelfLearningSnapshot {
    pub estune: EsTuneSnapshot,
    pub query_plan: QueryPlanSnapshot,
    pub drift: DriftSnapshot,
    pub adwin_detector: AdwinSnapshot,
    pub ddm_detector: DdmSnapshot,
    pub workload_tuner: WorkloadTunerSnapshot,
    pub unified_learner: UnifiedLearnerSnapshot,
    pub few_shot: FewShotSnapshot,
    pub lethe: LetheSnapshot,
    pub adwin: AdwinSnapshot,
    pub ddm: DdmSnapshot,
    pub cached_few_shot_pred: f32,
    pub feedback_counter: u64,
}

impl SelfLearningSnapshot {
    /// 全字段是否为默认冷启动态（空库不落盘判据）
    pub fn is_empty(&self) -> bool {
        *self == SelfLearningSnapshot::default()
    }
}

/// 导出完整学习态快照（`SelfLearningEngine::self_learning_snapshot` 的实现体）
pub(crate) fn snapshot_of(e: &SelfLearningEngine) -> SelfLearningSnapshot {
    SelfLearningSnapshot {
        estune: e.estune.snapshot(),
        query_plan: e.query_learner.snapshot(),
        drift: e.drift_detector.snapshot(),
        adwin_detector: e.adwin_detector.snapshot(),
        ddm_detector: e.ddm_detector.snapshot(),
        workload_tuner: e.workload_tuner.snapshot(),
        unified_learner: e.unified_learner.snapshot(),
        few_shot: e.few_shot.snapshot(),
        lethe: e.lethe.snapshot(),
        adwin: e.adwin.snapshot(),
        ddm: e.ddm.snapshot(),
        cached_few_shot_pred: e.cached_few_shot_pred,
        feedback_counter: e.feedback_counter,
    }
}

/// 从快照恢复学习态（`SelfLearningEngine::restore_self_learning` 的实现体）。
/// 字段级覆盖——快照缺失（旧版本件）时对应学习器保持当前态（冷启动），不整体失败。
pub(crate) fn restore_from(e: &mut SelfLearningEngine, snap: &SelfLearningSnapshot) {
    e.estune.restore(&snap.estune);
    e.query_learner.restore(&snap.query_plan);
    e.drift_detector.restore(&snap.drift);
    e.adwin_detector.restore(&snap.adwin_detector);
    e.ddm_detector.restore(&snap.ddm_detector);
    e.workload_tuner.restore(&snap.workload_tuner);
    e.unified_learner.restore(&snap.unified_learner);
    e.few_shot.restore(&snap.few_shot);
    e.lethe.restore(&snap.lethe);
    e.adwin.restore(&snap.adwin);
    e.ddm.restore(&snap.ddm);
    e.cached_few_shot_pred = snap.cached_few_shot_pred;
    e.feedback_counter = snap.feedback_counter;
}

// ────────────────── roundtrip 覆盖测试 ──────────────────

#[cfg(test)]
mod snapshot_roundtrip_tests {
    use super::*;

    /// 喂出非平凡学习态的引擎（多模块各喂几口）
    fn warmed_engine() -> SelfLearningEngine {
        use super::super::core::QueryOutcome;
        let mut e = SelfLearningEngine::new();
        for i in 0..20u64 {
            e.feedback_query(QueryOutcome {
                dim: 64,
                k: 10,
                has_filter: true,
                filter_count: 2,
                strategy: "hnsw",
                latency_us: 100 + i,
                result_count: 5,
                accuracy: 0.95,
                total_vectors: 10_000,
            });
        }
        e
    }

    /// 红线 4 三性验证：可序列化（JSON 往返）+ 可迁移（恢复到新引擎等值）+ 可回滚（降级安全）
    #[test]
    fn snapshot_json_roundtrip_preserves_state() {
        let mut e = warmed_engine();
        let snap = e.self_learning_snapshot();
        assert!(!snap.is_empty(), "喂过数据的引擎快照不应为空");

        let json = serde_json::to_string(&snap).expect("可序列化");
        let back: SelfLearningSnapshot = serde_json::from_str(&json).expect("可反序列化");
        assert_eq!(back, snap, "JSON 往返守恒");

        let mut fresh = SelfLearningEngine::new();
        fresh.restore_self_learning(&back);
        assert_eq!(
            fresh.self_learning_snapshot(),
            snap,
            "恢复到新引擎 = 状态迁移"
        );
    }

    /// 降级安全：默认快照恢复 = 冷启动等价（可回滚）
    #[test]
    fn restore_default_is_cold_start() {
        let mut e = warmed_engine();
        e.restore_self_learning(&SelfLearningSnapshot::default());
        assert!(
            e.self_learning_snapshot().is_empty(),
            "默认快照恢复后应等价冷启动"
        );
    }
}
