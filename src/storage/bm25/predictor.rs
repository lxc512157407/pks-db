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
        if self.window.len() > self.window_size {
            if let Some(old) = self.window.pop_front() {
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
