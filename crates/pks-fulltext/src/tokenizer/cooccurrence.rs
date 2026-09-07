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
    /// 审计22 🟡-2：无界增长防护上限（约 100K 独立词/二元组）。
    /// 语料极大时 oldest 条目被丢弃，保持内存 bounded。
    max_entries: usize,
}

impl CooccurrenceEngine {
    pub(super) fn new() -> Self {
        CooccurrenceEngine {
            bigram_counts: HashMap::with_capacity(4096),
            unigram_counts: HashMap::with_capacity(4096),
            max_entries: 100_000,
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
            let Some(&cur) = chars.get(i) else {
                break;
            };
            if self.unigram_counts.len() >= self.max_entries
                && !self.unigram_counts.contains_key(&cur)
            {
                self.evict_oldest_unigram();
            }
            *self.unigram_counts.entry(cur).or_insert(0) += 1;
            if let Some(&next) = chars.get(i + 1) {
                let key = (cur, next);
                if self.bigram_counts.len() >= self.max_entries
                    && !self.bigram_counts.contains_key(&key)
                {
                    self.evict_oldest_bigram();
                }
                *self
                    .bigram_counts
                    .entry(key)
                    .or_insert(0) += 1;
            }
        }
    }

    /// 计算标准 PMI（Pointwise Mutual Information）得分
    ///
    /// H102 修复：之前用 count(ab)/(count(a)*count(b)) 缺少 log2 和总词频归一化，
    /// 不是真正的 PMI。标准 PMI = log2( P(ab) / (P(a) * P(b)) )，
    /// 其中 P(x) = count(x) / total。total 用 unigram 总频数近似。
    /// 值越高表示 ab 越可能是一个词。
    pub(super) fn pmi_score(&self, a: char, b: char) -> f64 {
        let count_ab = *self.bigram_counts.get(&(a, b)).unwrap_or(&0) as f64;
        let count_a = *self.unigram_counts.get(&a).unwrap_or(&0) as f64;
        let count_b = *self.unigram_counts.get(&b).unwrap_or(&0) as f64;
        if count_ab == 0.0 || count_a == 0.0 || count_b == 0.0 {
            return 0.0;
        }
        // total = unigram 总频数（PMI 的归一化基数）
        let total: f64 = self.unigram_counts.values().map(|&c| c as f64).sum();
        if total == 0.0 {
            return 0.0;
        }
        let p_ab = count_ab / total;
        let p_a = count_a / total;
        let p_b = count_b / total;
        // PMI 可能为负（ab 共现频率低于独立预期），此处返回原始值
        (p_ab / (p_a * p_b)).ln() / std::f64::consts::LN_2
    }

    /// 获取所有发现的词（bigram），按 count 降序
    pub(super) fn get_discovered_words(&self, min_count: usize) -> Vec<(String, u64)> {
        let mut words: Vec<(String, u64)> = self
            .bigram_counts
            .iter()
            .filter(|&(_, &cnt)| cnt >= min_count as u64)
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

    /// 达到上限时淘汰 unigram 中任意一个非目标键，保持 bounded growth。
    fn evict_oldest_unigram(&mut self) {
        if let Some((&k, _)) = self.unigram_counts.iter().next() {
            self.unigram_counts.remove(&k);
        }
    }

    /// 达到上限时淘汰 bigram 中任意一个非目标键，保持 bounded growth。
    fn evict_oldest_bigram(&mut self) {
        if let Some((&k, _)) = self.bigram_counts.iter().next() {
            self.bigram_counts.remove(&k);
        }
    }
}
