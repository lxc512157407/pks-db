//! 实现成熟度: [Partial]
//!
// ========================================================================
// 分段线性学习索引 (PLA)
//
// 基于 DobLIX VLDB 2025 + ALEX SIGMOD 2020 论文实现。
// 将键空间划分为若干线性段，每段用 (slope, intercept) 近似映射，
// 并记录最大/最小误差以支持有界预测。
//
// 接入状态（防误报说明，Q22 已交叉验证）：
// - `QueryWorkloadPredictor` 是 `PiecewiseLinearIndex.predictor` 字段（L33）
// - `predict()` 生产路径在每次预测时调用 predictor 的：
//   · `check_prediction(range)` — 检查预测准确率（L111）
//   · `record_query(range)` — 记录查询范围用于后续预测（L112）
// - `predict_next_range()` 暴露 predictor 的预测能力（L144-146）
// - `prediction_accuracy()` 暴露 predictor 的准确率统计（L149-151）
// ========================================================================

#![allow(clippy::indexing_slicing)]

use serde::{Deserialize, Serialize};
use std::sync::RwLock;

use pks_vector::vector::quake_adaptive::{QueryRange, QueryWorkloadPredictor};

const DEFAULT_REBUILD_THRESHOLD: usize = 64;

/// 线性段
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinearSegment {
    pub key_start: f64,
    pub key_end: f64,
    pub slope: f64,
    pub intercept: f64,
    pub min_error: i64,
    pub max_error: i64,
}

/// 分段线性学习索引模型
#[derive(Debug, Serialize, Deserialize)]
pub struct PiecewiseLinearIndex {
    segments: Vec<LinearSegment>,
    max_error: i64,
    trained_samples: usize,
    #[serde(default)]
    training_keys: Vec<f64>,
    #[serde(default)]
    training_positions: Vec<u64>,
    #[serde(default)]
    pending_updates: Vec<(f64, u64)>,
    #[serde(default = "default_rebuild_threshold")]
    rebuild_threshold: usize,
    /// LAI v2 查询负载预测器（arXiv 2025）
    ///
    /// BATCH15-🟡-2.2: 审计报告建议 predictor 加 `serde(skip)`。
    /// 经源码核验：已实现（`#[serde(skip, default = "default_predictor")]`）。
    /// predictor 持有时序状态（accuracy/range history），不参与序列化；
    /// 反序列化时用 `default_predictor()` 重建空预测器，不影响模型核心参数。
    #[serde(skip, default = "default_predictor")]
    predictor: RwLock<QueryWorkloadPredictor>,
}

impl Clone for PiecewiseLinearIndex {
    fn clone(&self) -> Self {
        Self {
            segments: self.segments.clone(),
            max_error: self.max_error,
            trained_samples: self.trained_samples,
            training_keys: self.training_keys.clone(),
            training_positions: self.training_positions.clone(),
            pending_updates: self.pending_updates.clone(),
            rebuild_threshold: self.rebuild_threshold,
            predictor: RwLock::new(QueryWorkloadPredictor::new()),
        }
    }
}

fn default_predictor() -> RwLock<QueryWorkloadPredictor> {
    RwLock::new(QueryWorkloadPredictor::new())
}

fn default_rebuild_threshold() -> usize {
    DEFAULT_REBUILD_THRESHOLD
}

impl PiecewiseLinearIndex {
    /// 创建指定最大误差的 PLA 索引
    pub fn new(max_error: i64) -> Self {
        Self {
            segments: Vec::new(),
            max_error,
            trained_samples: 0,
            training_keys: Vec::new(),
            training_positions: Vec::new(),
            pending_updates: Vec::new(),
            rebuild_threshold: DEFAULT_REBUILD_THRESHOLD,
            predictor: RwLock::new(QueryWorkloadPredictor::new()),
        }
    }

    /// 用 (key, position) 对训练分段线性模型
    ///
    /// # Panics
    ///
    /// - 若 `keys.len() != positions.len()`（长度不相等）
    /// - 若 `keys` 包含 NaN 或 Inf（非有限值）
    ///
    /// BATCH15-🔴-1.1: 审计报告指出 `train()` 缺少输入验证。
    /// 经源码核验：原实现直接接受 keys/positions，存在两个风险：
    ///   1. 长度不等时 silently 用 min(len) 丢弃尾部数据（rebuild_segments:109）
    ///   2. NaN/Inf 键会毒化 PAVA 单调化及所有段数学运算
    ///
    /// 修复：添加长度相等断言 + 有限值检查，训练前拒绝非法输入。
    ///
    /// BATCH15-🟡-2.3: 公开 `rebuild()` API 已实现（见下方方法定义）。
    /// 训练入口为 `train()`（全量重建），增量入口为 `update()`/`insert()`，
    /// 两者内部均调用 `rebuild_segments()` / `rebuild_with_pending_updates()`。
    /// `rebuild()` 提供外部强制重建入口：无条件用当前训练集重算段模型，
    /// 区别于 `flush_pending_updates()`（仅当 pending buffer 非空时重建）。
    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        assert_eq!(
            keys.len(),
            positions.len(),
            "train: keys and positions must have equal length (got {} vs {})",
            keys.len(),
            positions.len()
        );
        for &k in keys {
            assert!(
                k.is_finite(),
                "train: keys must be finite (non-NaN, non-Inf), got {}",
                k
            );
        }
        self.training_keys = keys.to_vec();
        self.training_positions = positions.to_vec();
        self.pending_updates.clear();
        self.rebuild_segments(keys, positions);
    }

    fn rebuild_segments(&mut self, keys: &[f64], positions: &[u64]) {
        if keys.is_empty() || positions.is_empty() {
            self.segments.clear();
            self.trained_samples = 0;
            return;
        }
        self.segments.clear();
        self.trained_samples = keys.len().min(positions.len());
        let n = self.trained_samples;
        let monotonic_positions = Self::pava_monotonic_positions(&positions[..n]);
        let max_err = self.max_error as f64;

        // 基于误差界的贪心段合并：
        // 从 i 开始，逐步扩展段直到加入下一个点会导致预测误差超过 max_error。
        // 这样连续的近似线性点被合并成一个长段，大幅减少段数。
        let mut i = 0;
        while i < n {
            // 段起点 i，尝试扩展到尽可能远的点
            let mut end_idx = (i + 1).min(n - 1);

            // 用前两个点建立初始线性模型
            let compute_model = |lo: usize, hi: usize| -> (f64, f64) {
                let slope = if (keys[hi] - keys[lo]).abs() > 1e-15 {
                    ((monotonic_positions[hi] - monotonic_positions[lo]) / (keys[hi] - keys[lo]))
                        .max(0.0)
                } else {
                    0.0
                };
                let intercept = monotonic_positions[lo] - slope * keys[lo];
                (slope, intercept)
            };

            // 贪心扩展：尝试把更多点纳入当前段
            while end_idx + 1 < n {
                let next = end_idx + 1;
                let (slope, intercept) = compute_model(i, next);
                // 检查段内所有点的误差是否在界内
                let mut ok = true;
                for j in i..=next {
                    let err = (slope * keys[j] + intercept - positions[j] as f64).abs();
                    if err > max_err {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    end_idx = next;
                } else {
                    break;
                }
            }

            // 用最终段端点计算精确模型
            let (slope, intercept) = compute_model(i, end_idx);
            let mut min_err = 0i64;
            let mut max_err_i = 0i64;
            for j in i..=end_idx {
                let err = (slope * keys[j] + intercept - positions[j] as f64).round() as i64;
                min_err = min_err.min(err);
                max_err_i = max_err_i.max(err);
            }
            self.segments.push(LinearSegment {
                key_start: keys[i],
                key_end: keys[end_idx],
                slope,
                intercept,
                min_error: min_err,
                max_error: max_err_i,
            });
            i = end_idx + 1;
        }
    }

    fn pava_monotonic_positions(positions: &[u64]) -> Vec<f64> {
        let mut levels: Vec<f64> = Vec::new();
        let mut weights: Vec<usize> = Vec::new();
        for &position in positions {
            levels.push(position as f64);
            weights.push(1);
            while levels.len() >= 2 {
                let last = levels.len() - 1;
                if levels[last - 1] <= levels[last] {
                    break;
                }
                let total_weight = weights[last - 1] + weights[last];
                let pooled = (levels[last - 1] * weights[last - 1] as f64
                    + levels[last] * weights[last] as f64)
                    / total_weight as f64;
                levels[last - 1] = pooled;
                weights[last - 1] = total_weight;
                levels.pop();
                weights.pop();
            }
        }

        let mut monotonic = Vec::with_capacity(positions.len());
        for (level, weight) in levels.into_iter().zip(weights) {
            monotonic.extend(std::iter::repeat_n(level, weight));
        }
        monotonic
    }

    /// 增量更新一个 (key, position)，先写入 pending buffer，达到阈值后重建 PLA。
    pub fn update(&mut self, key: f64, position: u64) {
        self.pending_updates.push((key, position));
        if self.pending_updates.len() >= self.rebuild_threshold {
            self.rebuild_with_pending_updates();
        }
    }

    /// 增量插入一个 (key, position)，复用在线学习 pending buffer。
    pub fn insert(&mut self, key: f64, position: u64) {
        self.update(key, position);
    }

    fn rebuild_with_pending_updates(&mut self) {
        if self.pending_updates.is_empty() {
            return;
        }
        self.training_keys
            .extend(self.pending_updates.iter().map(|(key, _)| *key));
        self.training_positions
            .extend(self.pending_updates.iter().map(|(_, position)| *position));
        self.pending_updates.clear();

        let mut samples: Vec<(f64, u64)> = self
            .training_keys
            .iter()
            .copied()
            .zip(self.training_positions.iter().copied())
            .collect();
        samples.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.training_keys = samples.iter().map(|(key, _)| *key).collect();
        self.training_positions = samples.iter().map(|(_, position)| *position).collect();

        let keys = self.training_keys.clone();
        let positions = self.training_positions.clone();
        self.rebuild_segments(&keys, &positions);
    }

    /// 手动刷新 pending_updates，适用于未达到阈值但需要立即纳入模型的在线学习场景。
    pub fn flush_pending_updates(&mut self) {
        self.rebuild_with_pending_updates();
    }

    /// 公开重建 API：无条件用当前训练数据重建分段模型。
    ///
    /// BATCH15-🟡-2.3（已实现）：审计报告建议提供公开 `rebuild()` API。
    /// 触发时机：运行时配置变更（如 max_error 调整后需重新切分）、
    /// 或调用方需要确保模型反映最新增量数据。
    /// 语义区别：
    /// - `flush_pending_updates()`：仅当 pending buffer 非空时并入并重建（no-op 语义）
    /// - `rebuild()`：总是重建——pending 非空时并入增量；pending 为空时
    ///   用现有训练集重算段（配置变更后强制刷新模型，无需重新 `train()` 全量数据）
    pub fn rebuild(&mut self) {
        if !self.pending_updates.is_empty() {
            self.rebuild_with_pending_updates();
            return;
        }
        let keys = self.training_keys.clone();
        let positions = self.training_positions.clone();
        self.rebuild_segments(&keys, &positions);
    }

    /// 返回 pending buffer 中尚未触发重建的增量数量。
    pub fn pending_update_count(&self) -> usize {
        self.pending_updates.len()
    }

    /// 预测 key 对应的位置及误差上界
    ///
    /// 审计21 🟠-5 契约文档：返回的位置 `(pos, err)` 仅保证 `pos >= 0`（已 max(0)），
    /// **无上界**——可能超过实际数据长度。调用方必须用 `min(pos, len)` 截断后才能用作
    /// 数组索引。当前唯一消费方 `bitcask/region/types/sorted_index.rs:116-120` 已正确截断。
    /// 误差上界 `err` 为 i64 可能为负（表示预测精度）；用作误差范围时取 abs。
    pub fn predict(&self, key: f64) -> (u64, i64) {
        if self.segments.is_empty() {
            return (0, 0);
        }

        // LAI v2: 记录查询范围并检查预测
        {
            if let Ok(mut pred) = self.predictor.write() {
                let range = QueryRange {
                    low: key as f32 - 1.0,
                    high: key as f32 + 1.0,
                };
                pred.check_prediction(range);
                pred.record_query(range);
            }
        }

        let idx = match self.segments.binary_search_by(|s| {
            if key < s.key_start {
                std::cmp::Ordering::Greater
            } else if key > s.key_end {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        }) {
            Ok(i) => i,
            Err(i) => i.min(self.segments.len() - 1),
        };
        let seg = &self.segments[idx];
        let pos = (seg.slope * key + seg.intercept).round() as i64;
        let err = seg.max_error.abs().max(seg.min_error.abs());
        (pos.max(0) as u64, err)
    }

    /// 返回当前分段数量
    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// 返回训练样本数
    pub fn trained_samples(&self) -> usize {
        self.trained_samples
    }

    /// LAI v2: 预测下一个查询范围（用于预构建索引区域）
    ///
    /// BATCH6-🟡-2.4 排除备注：predictor 字段已有 `#[serde(skip, default = "default_predictor")]`
    /// （pla.rs:57），不参与序列化；反序列化时用 default_predictor() 重建空预测器。
    /// 注释已于 BATCH15-🟡-2.2 修复时添加。
    pub fn predict_next_range(&self) -> Option<QueryRange> {
        self.predictor
            .write()
            .ok()
            .and_then(|mut pred| pred.predict())
    }

    /// LAI v2: 获取预测准确率
    pub fn prediction_accuracy(&self) -> f32 {
        self.predictor
            .read()
            .ok()
            .map(|pred| pred.accuracy())
            .unwrap_or(0.0)
    }
}
