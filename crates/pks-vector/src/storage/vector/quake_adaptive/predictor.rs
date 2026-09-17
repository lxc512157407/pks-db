//! LAI v2 查询负载预测器
//!
//! 实现成熟度: [Partial]
//!
//! 论文: LAI v2 (arXiv 2025, UNB)
//! 学习型自适应索引 + 查询负载预测。
//! 核心思想：边查询边建索引，用历史查询预测未来查询并预构建索引。

use std::collections::VecDeque;

/// 查询范围（简化为 [low, high]）
#[derive(Debug, Clone, Copy)]
pub struct QueryRange {
    pub low: f32,
    pub high: f32,
}

/// LAI v2 查询负载预测器
///
/// 记录最近的查询范围，用指数加权移动平均预测下一个查询范围，
/// 预先构建即将被查询的索引区域。比被动自适应索引快 1.2-5.6x。
#[derive(Debug, Clone)]
pub struct QueryWorkloadPredictor {
    pub(crate) recent_queries: VecDeque<QueryRange>,
    pub(crate) window_size: usize,
    pub(crate) predicted_range: Option<QueryRange>,
    pub(crate) prediction_hits: u64,
    pub(crate) total_predictions: u64,
}

impl Default for QueryWorkloadPredictor {
    fn default() -> Self {
        Self {
            recent_queries: VecDeque::new(),
            window_size: 20,
            predicted_range: None,
            prediction_hits: 0,
            total_predictions: 0,
        }
    }
}

impl QueryWorkloadPredictor {
    /// 创建新的预测器
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一个查询范围
    pub fn record_query(&mut self, range: QueryRange) {
        self.recent_queries.push_back(range);
        if self.recent_queries.len() > self.window_size {
            self.recent_queries.pop_front();
        }
    }

    /// 预测下一个查询范围（使用指数加权移动平均 EWMA）
    pub fn predict(&mut self) -> Option<QueryRange> {
        self.total_predictions += 1;

        if self.recent_queries.is_empty() {
            self.predicted_range = None;
            return None;
        }

        let alpha: f32 = 0.3;
        let mut pred_low = 0.0f32;
        let mut pred_high = 0.0f32;
        let mut weight_sum = 0.0f32;

        // BugHunt-12 FIX: EWMA 权重反转 — 最新数据（末尾）应获得最大权重。
        // 原代码对第 i 条（从 0 开始）赋 w=alpha*(1-alpha)^i，
        // 导致最旧数据权重最大、最新数据权重最小。
        // 修正：第 i 条数据的"距最新距离"= len-1-i，
        // 所以权重 = alpha * (1-alpha)^(len-1-i)。
        let n = self.recent_queries.len();
        for (i, q) in self.recent_queries.iter().enumerate() {
            let dist_from_newest = (n - 1 - i) as i32;
            let w = alpha * (1.0 - alpha).powi(dist_from_newest);
            pred_low += q.low * w;
            pred_high += q.high * w;
            weight_sum += w;
        }

        if weight_sum > 0.0 {
            pred_low /= weight_sum;
            pred_high /= weight_sum;
        }

        let range = QueryRange {
            low: pred_low,
            high: pred_high,
        };
        self.predicted_range = Some(range);
        Some(range)
    }

    /// 检查实际查询是否命中预测
    pub fn check_prediction(&mut self, actual: QueryRange) {
        if let Some(ref pred) = self.predicted_range {
            let overlap = actual.low <= pred.high && actual.high >= pred.low;
            if overlap {
                self.prediction_hits += 1;
            }
        }
    }

    /// 获取预测准确率
    pub fn accuracy(&self) -> f32 {
        if self.total_predictions == 0 {
            return 0.0;
        }
        self.prediction_hits as f32 / self.total_predictions as f32
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod predictor_tests {
    use super::*;

    fn qr(low: f32, high: f32) -> QueryRange { QueryRange { low, high } }

    /// 空记录 predict → None
    #[test]
    fn predict_empty_none() {
        let mut p = QueryWorkloadPredictor::new();
        assert!(p.predict().is_none());
    }

    /// window_size=20 滚动淘汰：25 条入列后 recent 只留 20
    #[test]
    fn record_query_rolls_window() {
        let mut p = QueryWorkloadPredictor::new();
        for i in 0..25usize {
            p.record_query(qr(i as f32, i as f32 + 1.0));
        }
        // 旧数据 [0..5) 被淘汰 → 预测偏向 [5..25] 区段
        if let Some(r) = p.predict() {
            assert!(r.low >= 4.9, "最旧 5 条已滚出窗口，low 不应贴近 0：{r:?}");
        } else {
            panic!("25 条记录后 predict 应有值");
        }
    }

    /// BugHunt-12 回归锁：EWMA 最新数据最大权重——最新 3 条 [0,0] [50,50] [100,100]
    /// 预测值应偏向 100（而非对称均值 50）
    #[test]
    fn ewma_weights_newest_heaviest() {
        let mut p = QueryWorkloadPredictor::new();
        p.record_query(qr(0.0, 0.0));
        p.record_query(qr(50.0, 50.0));
        p.record_query(qr(100.0, 100.0));
        let r = p.predict().expect("predict");
        // w(new)=0.3, w(mid)=0.21, w(old)=0.147 → pred=(30+10.5+0)/0.657≈61.6 > 50
        assert!(r.low > 50.0, "EWMA 最新权重最大，预测 {r:?} 应偏 >50");
    }

    /// check_prediction：区间重叠命中计数
    #[test]
    fn check_prediction_overlap_hit() {
        let mut p = QueryWorkloadPredictor::new();
        p.record_query(qr(10.0, 20.0));
        let pred = p.predict().expect("predict");
        p.check_prediction(qr(pred.low, pred.high)); // 完全重叠
        let acc = p.accuracy();
        assert!(acc > 0.99, "完全重叠应命中，accuracy={acc}");
    }

    /// accuracy：零预测分母保护
    #[test]
    fn accuracy_zero_denominator_safe() {
        let p = QueryWorkloadPredictor::new();
        assert_eq!(p.accuracy(), 0.0, "未预测时 accuracy=0");
    }
}
