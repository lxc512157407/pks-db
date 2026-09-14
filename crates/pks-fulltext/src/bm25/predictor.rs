//! 实现成熟度: [Partial]
//!
/// 查询负载预测器（简化 LAI）
///
/// 基于最近 N 条查询的 term 频率预测下一条查询
/// 参考：Das & Ray, arXiv:2508.03471（查询负载预测 + 自适应索引）
///
/// 用途：
/// - 预测热门 term（用于预取索引）
/// - 为自适应调参提供依据
use std::collections::{HashMap, VecDeque};

use super::super::tokenizer::tokenize;

/// 查询负载预测：基于最近 N 条查询的 term 频率预测下一条查询
pub struct QueryPredictor {
    /// term → 出现次数
    term_freq: HashMap<String, u32>,
    /// 最近 N 条查询
    window: VecDeque<Vec<String>>,
    /// 窗口大小
    window_size: usize,
}

impl QueryPredictor {
    /// 创建新的查询预测器
    pub fn new(window_size: usize) -> Self {
        Self {
            term_freq: HashMap::new(),
            window: VecDeque::new(),
            window_size,
        }
    }

    /// 记录一条查询
    pub fn record(&mut self, query: &str) {
        let tokens = tokenize(query);
        for token in &tokens {
            *self.term_freq.entry(token.clone()).or_insert(0) += 1;
        }
        self.window.push_back(tokens);
        if self.window.len() > self.window_size
            && let Some(old) = self.window.pop_front()
        {
            for token in &old {
                if let Some(count) = self.term_freq.get_mut(token) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        self.term_freq.remove(token);
                    }
                }
            }
        }
    }

    /// 预测热门 term（按频率降序）
    pub fn predict_top_terms(&self, k: usize) -> Vec<(String, u32)> {
        let mut terms: Vec<(String, u32)> = self
            .term_freq
            .iter()
            .map(|(t, &c)| (t.clone(), c))
            .collect();
        // 先按频率降序，再按 term 字典序，保证确定性输出（同频 term 顺序固定）
        terms.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        terms.truncate(k);
        terms
    }

    /// 预测下一个查询可能包含的 term（用于预取索引）
    pub fn likely_terms(&self) -> Vec<String> {
        self.predict_top_terms(5)
            .into_iter()
            .map(|(t, _)| t)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_predictor_empty() {
        let p = QueryPredictor::new(10);
        assert!(p.predict_top_terms(5).is_empty());
        assert!(p.likely_terms().is_empty());
    }

    #[test]
    fn record_accumulates_term_freq() {
        let mut p = QueryPredictor::new(100);
        p.record("hello world");
        p.record("hello again");
        let top = p.predict_top_terms(10);
        // hello 出现 2 次居首
        assert_eq!(top[0], ("hello".to_string(), 2));
        let names: Vec<&str> = top.iter().map(|(t, _)| t.as_str()).collect();
        assert!(names.contains(&"world") && names.contains(&"again"));
    }

    #[test]
    fn window_evicts_old_queries() {
        // 窗口=2：第 3 条进来时第 1 条被逐出，其 term 频率回落
        let mut p = QueryPredictor::new(2);
        p.record("alpha");
        p.record("beta");
        assert!(p.predict_top_terms(10).iter().any(|(t, _)| t == "alpha"));

        p.record("gamma"); // alpha 被逐出
        let top = p.predict_top_terms(10);
        assert!(!top.iter().any(|(t, _)| t == "alpha"), "逐出后 term 应消失");
        assert!(top.iter().any(|(t, _)| t == "beta"));
        assert!(top.iter().any(|(t, _)| t == "gamma"));
    }

    #[test]
    fn top_terms_sorted_desc_then_lexicographic() {
        let mut p = QueryPredictor::new(100);
        p.record("banana apple"); // apple:1 banana:1
        p.record("apple"); // apple:2 → 首位
        let top = p.predict_top_terms(10);
        assert_eq!(top[0].0, "apple");
        assert_eq!(top[0].1, 2);
        // 同频 term（banana:1）按字典序排后
        assert_eq!(top[1].0, "banana");
    }

    #[test]
    fn top_k_truncates() {
        let mut p = QueryPredictor::new(100);
        p.record("x y z");
        assert_eq!(p.predict_top_terms(2).len(), 2);
        assert_eq!(p.likely_terms().len(), 3, "likely_terms 固定 top5（不足则全量）");
    }

    #[test]
    fn record_empty_query_no_crash() {
        let mut p = QueryPredictor::new(5);
        p.record("");
        p.record("   ");
        assert!(p.predict_top_terms(5).is_empty());
    }

    #[test]
    fn freq_counts_are_per_window_not_global() {
        // 逐出后同 term 再出现 → 从 0 重新计数（非全局累计）
        let mut p = QueryPredictor::new(1);
        p.record("term");
        p.record("other"); // term 逐出
        p.record("term");  // 重新进入窗口
        let top = p.predict_top_terms(10);
        let term_count = top.iter().find(|(t, _)| t == "term").map(|(_, c)| *c);
        assert_eq!(term_count, Some(1), "逐出后重新计数应为 1");
    }
}
