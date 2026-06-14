//! 共现统计引擎 (Church & Hanks 1990)
//!
//! 跟踪二元组共现频率，支持 PMI 自动发现新词

use std::collections::HashMap;

use super::char_util::{is_cjk, is_separator};

/// 共现统计引擎，跟踪二元组共现频率，支持 PMI 自动发现新词
#[derive(Debug, Clone, Default)]
pub(super) struct CooccurrenceEngine {
    bigram_counts: HashMap<(char, char), u64>,
    unigram_counts: HashMap<char, u64>,
}

impl CooccurrenceEngine {
    pub(super) fn new() -> Self {
        CooccurrenceEngine {
            bigram_counts: HashMap::new(),
            unigram_counts: HashMap::new(),
        }
    }

    /// 处理一段文本，更新共现统计
    pub(super) fn feed_text(&mut self, text: &str) {
        let chars: Vec<char> = text
            .chars()
            .filter(|c| is_cjk(*c) && !is_separator(*c))
            .collect();
        if chars.len() < 2 {
            return;
        }
        for i in 0..chars.len() {
            *self.unigram_counts.entry(chars[i]).or_insert(0) += 1;
            if i + 1 < chars.len() {
                *self
                    .bigram_counts
                    .entry((chars[i], chars[i + 1]))
                    .or_insert(0) += 1;
            }
        }
    }

    /// 计算 PMI-like 得分: count(ab) / (count(a) * count(b))
    /// 值越高表示 ab 越可能是一个词
    pub(super) fn pmi_score(&self, a: char, b: char) -> f64 {
        let count_ab = *self.bigram_counts.get(&(a, b)).unwrap_or(&0) as f64;
        let count_a = *self.unigram_counts.get(&a).unwrap_or(&0) as f64;
        let count_b = *self.unigram_counts.get(&b).unwrap_or(&0) as f64;
        if count_a == 0.0 || count_b == 0.0 {
            return 0.0;
        }
        count_ab / (count_a * count_b)
    }

    /// 获取所有发现的词（bigram），按 count 降序
    pub(super) fn get_discovered_words(&self, min_count: usize) -> Vec<(String, u64)> {
        let mut words: Vec<(String, u64)> = self
            .bigram_counts
            .iter()
            .filter(|(_, &cnt)| cnt >= min_count as u64)
            .map(|(&(a, b), &cnt)| {
                let mut s = String::with_capacity(4);
                s.push(a);
                s.push(b);
                (s, cnt)
            })
            .collect();
        words.sort_by_key(|b| std::cmp::Reverse(b.1));
        words
    }
}
