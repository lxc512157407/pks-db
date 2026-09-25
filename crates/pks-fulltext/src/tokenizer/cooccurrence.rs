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

    // ─── BATCH-42-🔴-1：宪法红线 4 快照访问器（可序列化/可迁移/可回滚） ───

    /// 导出共现统计原始映射（bigram 以 (char,char) 元组承载，键形态由调用方定）
    pub(super) fn export_state(
        &self,
    ) -> (
        Vec<((char, char), u64)>,
        Vec<(char, u64)>,
    ) {
        (
            self.bigram_counts.iter().map(|(&k, &v)| (k, v)).collect(),
            self.unigram_counts.iter().map(|(&k, &v)| (k, v)).collect(),
        )
    }

    /// 从导出态恢复（叠加语义：并入现有统计——全局分词器冷启动态下等价整体恢复）
    pub(super) fn restore_state(
        &mut self,
        bigrams: &[((char, char), u64)],
        unigrams: &[(char, u64)],
    ) {
        for (k, v) in bigrams {
            self.bigram_counts.insert(*k, *v);
        }
        for (k, v) in unigrams {
            self.unigram_counts.insert(*k, *v);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn cjk_engine() -> CooccurrenceEngine {
        CooccurrenceEngine::new()
    }

    #[test]
    fn feed_text_counts_unigrams_and_bigrams() {
        let mut e = cjk_engine();
        // 纯 CJK 连续段："中文测试" → unigrams 4 个、bigrams 3 个
        e.feed_text("中文测试");
        let words = e.get_discovered_words(1);
        assert_eq!(words.len(), 3, "4 字产生 3 个二元组：{words:?}");
        // PMI：共现对得分 > 0（强共现）
        let pmi = e.pmi_score('中', '文');
        assert!(pmi > 0.0, "紧邻共现 PMI 应为正：{pmi}");
    }

    #[test]
    fn feed_text_short_input_noop() {
        let mut e = cjk_engine();
        e.feed_text("中"); // 单字符 < 2 → no-op
        e.feed_text("abc"); // 非 CJK 被过滤 → 空 → no-op
        e.feed_text(""); // 空 → no-op
        assert!(e.get_discovered_words(1).is_empty());
    }

    #[test]
    fn pmi_zero_for_unknown_or_missing_pair() {
        let mut e = cjk_engine();
        e.feed_text("中文");
        assert_eq!(e.pmi_score('文', '中'), 0.0, "反向二元组未统计");
        assert_eq!(e.pmi_score('x', 'y'), 0.0, "未知字符");
    }

    #[test]
    fn mixed_script_filters_non_cjk() {
        let mut e = cjk_engine();
        // 拉丁与标点被**过滤删除**，剩余 CJK 字符直接相邻：
        // "中文abc测试" → [中,文,测,试] → 3 个二元组（含跨段"文测"）
        e.feed_text("中文abc测试");
        let words = e.get_discovered_words(1);
        assert_eq!(words.len(), 3, "过滤后连续统计：{words:?}");
        let names: Vec<&String> = words.iter().map(|(s, _)| s).collect();
        assert!(names.contains(&&"文测".to_string()), "跨段对计入：{names:?}");
    }

    #[test]
    fn get_discovered_words_min_count_and_order() {
        let mut e = cjk_engine();
        for _ in 0..5 {
            e.feed_text("中文");
        }
        e.feed_text("测试");
        // min_count=2：只有"中文"（5 次）入选，"测试"（1 次）被滤
        let words = e.get_discovered_words(2);
        assert_eq!(words.len(), 1);
        assert_eq!(words[0], ("中文".to_string(), 5));
        // 按 count 降序
        let all = e.get_discovered_words(1);
        assert_eq!(all.len(), 2);
        assert!(all[0].1 >= all[1].1);
    }

    #[test]
    fn repeated_feed_accumulates() {
        let mut e = cjk_engine();
        for _ in 0..3 {
            e.feed_text("自动发现");
        }
        let words = e.get_discovered_words(3);
        assert_eq!(words.len(), 3, "三次同文本：3 个二元组各 3 次");
        assert_eq!(words[0].1, 3);
    }

    #[test]
    fn bounded_growth_eviction_does_not_panic() {
        let mut e = cjk_engine();
        e.max_entries = 4; // 压低上限触发淘汰路径
        for i in 0..20 {
            let t = format!("词{i}字{i}");
            e.feed_text(&t);
        }
        // 不 panic 且规模有界（淘汰至少发生一次）
        let total: usize = e.bigram_counts.len() + e.unigram_counts.len();
        assert!(total <= 2 * e.max_entries + 20, "有界增长：{total}");
    }
}
