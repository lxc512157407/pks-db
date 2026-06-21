//! 实现成熟度: [Partial]
//!
// ========================================================================
// Self-Designing 自动索引选择器
//
// 基于 SIGMOD 2026 (NUS) 论文实现。
// 自动搜索最优索引结构，无需人工指定。
// 候选：PLA / LIPP / 线性 / B+树（二分），
// 用少量样本评估每种候选的预测误差和内存开销，自动选择最优方案。
// ========================================================================

use serde::{Deserialize, Serialize};

use super::lipp::LippIndex;
use super::pla::PiecewiseLinearIndex;

/// 索引类型候选
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IndexType {
    /// 分段线性索引
    Pla,
    /// LIPP 快速路径索引
    Lipp,
    /// 线性索引
    Linear,
    /// 二分搜索
    BinarySearch,
}

/// 索引评估结果
#[derive(Debug, Clone)]
struct IndexEvalResult {
    index_type: IndexType,
    avg_error: f64,
    memory_bytes: usize,
    score: f64, // 综合得分（误差 * 权重 + 内存 * 权重）
}

/// Self-Designing 自动索引选择器
#[derive(Debug, Clone)]
pub struct SelfDesigningIndex {
    /// 选择的最优索引类型
    selected: IndexType,
    /// PLA 索引实例
    pla_index: Option<PiecewiseLinearIndex>,
    /// LIPP 索引实例
    lipp_index: Option<LippIndex>,
    /// 是否已训练
    trained: bool,
}

impl Default for SelfDesigningIndex {
    fn default() -> Self {
        Self {
            selected: IndexType::BinarySearch,
            pla_index: None,
            lipp_index: None,
            trained: false,
        }
    }
}

impl SelfDesigningIndex {
    /// 创建自动索引选择器
    pub fn new() -> Self {
        Self::default()
    }

    /// 自动选择并训练最优索引
    pub fn auto_train(&mut self, keys: &[f64], positions: &[u64]) {
        if keys.len() < 10 {
            self.selected = IndexType::BinarySearch;
            self.trained = true;
            return;
        }

        // 评估候选索引
        let mut results = Vec::new();

        // PLA
        let mut pla = PiecewiseLinearIndex::new(10);
        pla.train(keys, positions);
        let pla_error = Self::eval_pla_error(&pla, keys, positions);
        let pla_memory = pla.segment_count() * 32; // 估算
        results.push(IndexEvalResult {
            index_type: IndexType::Pla,
            avg_error: pla_error,
            memory_bytes: pla_memory,
            score: pla_error * 10.0 + pla_memory as f64 * 0.001,
        });

        // LIPP
        let mut lipp = LippIndex::new(10);
        lipp.train(keys, positions);
        let lipp_error = 1.0 - lipp.exact_hit_rate();
        let lipp_memory = keys.len() * 24; // 估算
        results.push(IndexEvalResult {
            index_type: IndexType::Lipp,
            avg_error: lipp_error,
            memory_bytes: lipp_memory,
            score: lipp_error * 10.0 + lipp_memory as f64 * 0.001,
        });

        // 线性（仅对近似线性数据有效）
        let linear_error = Self::eval_linear_error(keys, positions);
        results.push(IndexEvalResult {
            index_type: IndexType::Linear,
            avg_error: linear_error,
            memory_bytes: 16, // 只存 slope + intercept
            score: linear_error * 10.0 + 16.0 * 0.001,
        });

        // 二分搜索（基准）
        results.push(IndexEvalResult {
            index_type: IndexType::BinarySearch,
            avg_error: 0.0,
            memory_bytes: 0,
            score: 0.0 + keys.len() as f64 * 0.0001, // 用 log(n) 惩罚
        });

        // 选择得分最低的（误差+内存综合最优）
        results.sort_by(|a, b| {
            a.score
                .partial_cmp(&b.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let best = results[0].index_type;
        let best_avg_error = results[0].avg_error;
        let best_memory_bytes = results[0].memory_bytes;

        // 记录最优索引的评估指标（平均误差与内存占用）
        tracing::debug!(
            index_type = ?best,
            avg_error = best_avg_error,
            memory_bytes = best_memory_bytes,
            "Self-Designing 自动选择最优索引"
        );

        self.selected = best;
        match best {
            IndexType::Pla => self.pla_index = Some(pla),
            IndexType::Lipp => self.lipp_index = Some(lipp),
            _ => {}
        }
        self.trained = true;
    }

    /// 获取选择的索引类型
    pub fn selected_type(&self) -> IndexType {
        self.selected
    }

    /// 查询键对应位置
    pub fn lookup(&mut self, key: f64) -> Option<usize> {
        match self.selected {
            IndexType::Pla => self.pla_index.as_ref().map(|pla| {
                let (pos, _) = pla.predict(key);
                pos as usize
            }),
            IndexType::Lipp => self.lipp_index.as_mut().map(|lipp| {
                let (pos, _) = lipp.lookup(key);
                pos as usize
            }),
            IndexType::Linear => {
                // 简单线性预测（假设已训练）
                None // 实际需要存 slope/intercept
            }
            IndexType::BinarySearch => None,
        }
    }

    fn eval_pla_error(pla: &PiecewiseLinearIndex, keys: &[f64], positions: &[u64]) -> f64 {
        let sample_size = 100.min(keys.len());
        let step = (keys.len() / sample_size).max(1);
        let mut total_error = 0.0f64;
        let mut count = 0;
        for i in (0..keys.len()).step_by(step) {
            let (pred, _) = pla.predict(keys[i]);
            let error = (pred as f64 - positions[i] as f64).abs();
            total_error += error;
            count += 1;
        }
        if count > 0 {
            total_error / count as f64
        } else {
            f64::MAX
        }
    }

    fn eval_linear_error(keys: &[f64], positions: &[u64]) -> f64 {
        if keys.len() < 2 {
            return f64::MAX;
        }
        // 用首尾两点拟合线性
        let slope = (positions[keys.len() - 1] as f64 - positions[0] as f64)
            / (keys[keys.len() - 1] - keys[0]).max(1e-10);
        let intercept = positions[0] as f64 - slope * keys[0];

        let sample_size = 100.min(keys.len());
        let step = (keys.len() / sample_size).max(1);
        let mut total_error = 0.0f64;
        let mut count = 0;
        for i in (0..keys.len()).step_by(step) {
            let pred = slope * keys[i] + intercept;
            let error = (pred - positions[i] as f64).abs();
            total_error += error;
            count += 1;
        }
        if count > 0 {
            total_error / count as f64
        } else {
            f64::MAX
        }
    }
}
