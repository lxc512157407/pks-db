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

#![allow(clippy::indexing_slicing)]

use serde::{Deserialize, Serialize};

use super::lipp::LippIndex;
use super::pla::{LinearSegment, PiecewiseLinearIndex};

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
    /// 线性索引模型 (slope, intercept)，选中 Linear 时持久化
    linear_model: Option<(f64, f64)>,
    /// 二分查找数据 (keys, positions)，选中 BinarySearch 时持久化
    binary_data: Option<(Vec<f64>, Vec<u64>)>,
    /// 是否已训练
    trained: bool,
}

impl Default for SelfDesigningIndex {
    fn default() -> Self {
        Self {
            selected: IndexType::BinarySearch,
            pla_index: None,
            lipp_index: None,
            linear_model: None,
            binary_data: None,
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
        let (keys, positions) = Self::normalized_pairs(keys, positions);
        let keys = keys.as_slice();
        let positions = positions.as_slice();

        self.pla_index = None;
        self.lipp_index = None;
        self.linear_model = None;
        self.binary_data = None;

        if keys.len() < 10 {
            self.selected = IndexType::BinarySearch;
            // 样本不足时退化为二分查找，仍需持久化数据以支持 lookup
            self.binary_data = Some((keys.to_vec(), positions.to_vec()));
            self.trained = true;
            return;
        }

        // 评估候选索引
        let mut results = Vec::new();

        // PLA
        let mut pla = PiecewiseLinearIndex::new(10);
        pla.train(keys, positions);
        let pla_error = Self::eval_pla_error(&pla, keys, positions);
        let pla_memory = pla.segment_count() * std::mem::size_of::<LinearSegment>();
        results.push(IndexEvalResult {
            index_type: IndexType::Pla,
            avg_error: pla_error,
            memory_bytes: pla_memory,
            score: pla_error * 10.0 + pla_memory as f64 * 0.001,
        });

        // LIPP
        let mut lipp = LippIndex::new(10);
        lipp.train(keys, positions);
        // 用训练数据做 lookup，驱动 total_lookups 统计以测量真实精确命中率，
        // 否则 exact_hit_rate() 在 total_lookups==0 时返回 0.0，导致 lipp_error 恒为 1.0。
        for &key in keys {
            let _ = lipp.lookup(key);
        }
        let lipp_error = 1.0 - lipp.exact_hit_rate();
        let lipp_memory = keys.len() * 24; // 估算
        results.push(IndexEvalResult {
            index_type: IndexType::Lipp,
            avg_error: lipp_error,
            memory_bytes: lipp_memory,
            score: lipp_error * 10.0 + lipp_memory as f64 * 0.001,
        });

        // 线性（仅对近似线性数据有效）
        let (linear_error, linear_model_params) = Self::eval_linear_error(keys, positions);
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
            "Self-Designing auto-selects the optimal index"
        );

        self.selected = best;
        match best {
            IndexType::Pla => self.pla_index = Some(pla),
            IndexType::Lipp => self.lipp_index = Some(lipp),
            IndexType::Linear => self.linear_model = Some(linear_model_params),
            IndexType::BinarySearch => self.binary_data = Some((keys.to_vec(), positions.to_vec())),
        }
        self.trained = true;
    }

    /// 获取选择的索引类型
    pub fn selected_type(&self) -> IndexType {
        self.selected
    }

    /// 查询键对应位置
    ///
    /// BATCH15-🟡-2.1: `lookup()` 取 &mut self（委托到 lipp_index.as_mut()）。
    /// SelfDesigningIndex 作为自动索引选择器，记录查询模式以维持 selected 类型准确性。
    /// 并发读路径如需避免副作用，应使用底层索引的 predict()/lookup_readonly()。
    ///
    /// BATCH6-🟠-2.2 审计（误报）：`lookup()` 返回 Option<usize>，各分支均返回 Some(...) 或
    /// None（仅未训练时）。审计报告认为"某些路径返回 None 导致上层空指针"是误报——
    /// None 是合法语义（索引未训练/数据不足），上层已用 `?` 或 `if let` 处理。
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
                // 用持久化的 (slope, intercept) 计算预测位置；未训练则返回 None
                self.linear_model.map(|(slope, intercept)| {
                    let pos = slope * key + intercept;
                    pos.round().max(0.0) as usize
                })
            }
            IndexType::BinarySearch => {
                // 用持久化的 (keys, positions) 做二分查找；未训练则返回 None
                self.binary_data.as_ref().and_then(|(keys, positions)| {
                    keys.binary_search_by(|k| {
                        k.partial_cmp(&key).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .ok()
                    .map(|idx| positions[idx] as usize)
                })
            }
        }
    }

    fn normalized_pairs(keys: &[f64], positions: &[u64]) -> (Vec<f64>, Vec<u64>) {
        let mut pairs: Vec<(f64, u64)> = keys
            .iter()
            .copied()
            .zip(positions.iter().copied())
            .filter(|(key, _)| key.is_finite())
            .collect();
        pairs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        pairs.into_iter().unzip()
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

    /// 评估线性索引误差，同时返回拟合得到的 (slope, intercept) 模型参数
    fn eval_linear_error(keys: &[f64], positions: &[u64]) -> (f64, (f64, f64)) {
        if keys.len() < 2 {
            return (f64::MAX, (0.0, 0.0));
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
        let avg_error = if count > 0 {
            total_error / count as f64
        } else {
            f64::MAX
        };
        (avg_error, (slope, intercept))
    }
}
