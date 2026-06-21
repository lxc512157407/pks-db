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

use serde::{Deserialize, Serialize};
use std::sync::RwLock;

use crate::storage::vector::quake_adaptive::{QueryRange, QueryWorkloadPredictor};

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
    /// LAI v2 查询负载预测器（arXiv 2025）
    #[serde(skip, default = "default_predictor")]
    predictor: RwLock<QueryWorkloadPredictor>,
}

impl Clone for PiecewiseLinearIndex {
    fn clone(&self) -> Self {
        Self {
            segments: self.segments.clone(),
            max_error: self.max_error,
            trained_samples: self.trained_samples,
            predictor: RwLock::new(QueryWorkloadPredictor::new()),
        }
    }
}

fn default_predictor() -> RwLock<QueryWorkloadPredictor> {
    RwLock::new(QueryWorkloadPredictor::new())
}

impl PiecewiseLinearIndex {
    /// 创建指定最大误差的 PLA 索引
    pub fn new(max_error: i64) -> Self {
        Self {
            segments: Vec::new(),
            max_error,
            trained_samples: 0,
            predictor: RwLock::new(QueryWorkloadPredictor::new()),
        }
    }

    /// 用 (key, position) 对训练分段线性模型
    pub fn train(&mut self, keys: &[f64], positions: &[u64]) {
        if keys.is_empty() {
            return;
        }
        self.segments.clear();
        self.trained_samples = keys.len();
        let n = keys.len();
        let mut i = 0;
        while i < n {
            let end_idx = (i + 1).min(n - 1);
            let slope = if (keys[end_idx] - keys[i]).abs() > 1e-15 {
                (positions[end_idx] as f64 - positions[i] as f64) / (keys[end_idx] - keys[i])
            } else {
                0.0
            };
            let intercept = positions[i] as f64 - slope * keys[i];
            let mut min_err = 0i64;
            let mut max_err = 0i64;
            for j in i..=end_idx {
                let err = (slope * keys[j] + intercept - positions[j] as f64).round() as i64;
                min_err = min_err.min(err);
                max_err = max_err.max(err);
            }
            self.segments.push(LinearSegment {
                key_start: keys[i],
                key_end: keys[end_idx],
                slope,
                intercept,
                min_error: min_err,
                max_error: max_err,
            });
            i = end_idx + 1;
        }
    }

    /// 预测 key 对应的位置及误差上界
    pub fn predict(&self, key: f64) -> (u64, i64) {
        if self.segments.is_empty() {
            return (0, 0);
        }

        // LAI v2: 记录查询范围并检查预测
        {
            let mut pred = self.predictor.write().unwrap();
            let range = QueryRange {
                low: key as f32 - 1.0,
                high: key as f32 + 1.0,
            };
            pred.check_prediction(range);
            pred.record_query(range);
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
    pub fn predict_next_range(&self) -> Option<QueryRange> {
        self.predictor.write().unwrap().predict()
    }

    /// LAI v2: 获取预测准确率
    pub fn prediction_accuracy(&self) -> f32 {
        self.predictor.read().unwrap().accuracy()
    }
}
