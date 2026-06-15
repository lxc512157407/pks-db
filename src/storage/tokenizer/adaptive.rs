//! 自适应分词器，融合 AC 自动机 + 共现统计

use super::aho_corasick::AhoCorasick;
use super::char_util::{is_cjk, is_separator};
use super::cooccurrence::CooccurrenceEngine;

/// 自适应分词器，融合 AC 自动机 + 共现统计
pub struct AdaptiveTokenizer {
    ac: AhoCorasick,
    cooc: CooccurrenceEngine,
    dirty: bool, // AC 自动机是否需要重建 fail 链
}

impl Default for AdaptiveTokenizer {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveTokenizer {
    pub fn new() -> Self {
        AdaptiveTokenizer {
            ac: AhoCorasick::new(),
            cooc: CooccurrenceEngine::new(),
            dirty: true,
        }
    }

    /// 添加词典词到 AC 自动机
    pub fn add_dictionary_word(&mut self, word: &str) {
        self.ac.add_word(word);
        self.dirty = true;
    }

    /// 处理文本更新共现统计
    pub fn feed_text(&mut self, text: &str) {
        self.cooc.feed_text(text);
    }

    /// 获取自动发现的词
    pub fn get_discovered_words(&self, min_count: usize) -> Vec<(String, u64)> {
        self.cooc.get_discovered_words(min_count)
    }

    /// 自动提升高频 bigram 到词典
    pub fn promote_to_dictionary(&mut self, min_count: usize) {
        let threshold = 1e-4; // PMI 阈值
        let words = self.cooc.get_discovered_words(min_count);
        for (word, _count) in words {
            let chars: Vec<char> = word.chars().collect();
            if chars.len() == 2 {
                let a = chars[0];
                let b = chars[1];
                if self.cooc.pmi_score(a, b) >= threshold {
                    self.ac.add_word(&word);
                    self.dirty = true;
                }
            }
        }
    }

    /// 确保 fail 链已构建
    fn ensure_built(&mut self) {
        if self.dirty {
            self.ac.build_fail_links();
            self.dirty = false;
        }
    }

    /// 使用 AC 自动机 + 单字回退进行分词
    pub fn tokenize(&mut self, text: &str) -> Vec<String> {
        self.ensure_built();
        if text.is_empty() {
            return vec![];
        }

        let chars: Vec<char> = text.chars().collect();
        let mut tokens = Vec::new();
        let mut i = 0;
        let n = chars.len();

        while i < n {
            let c = chars[i];
            if c.is_whitespace() || is_separator(c) {
                i += 1;
            } else if is_cjk(c) {
                // 收集连续 CJK 段并分词
                let start = i;
                while i < n && is_cjk(chars[i]) && !is_separator(chars[i]) {
                    i += 1;
                }
                let seg: Vec<char> = chars[start..i].to_vec();
                tokens.extend(self.tokenize_cjk(&seg));
            } else {
                // 拉丁/其他：按空白和标点拆分
                let start = i;
                while i < n
                    && !is_cjk(chars[i])
                    && !chars[i].is_whitespace()
                    && !is_separator(chars[i])
                {
                    i += 1;
                }
                tokens.extend(Self::tokenize_latin_segment(&chars, start, i));
            }
        }
        tokens
    }

    /// 对 CJK 段进行分词：AC 最长匹配 + bigram 回退
    fn tokenize_cjk(&mut self, seg: &[char]) -> Vec<String> {
        let matches = self.ac.match_longest(seg);
        if matches.is_empty() {
            return Self::emit_bigram_fallback(seg);
        }

        let mut tokens = Vec::new();
        let mut pos = 0;
        for (match_start, match_end, word) in &matches {
            // 匹配前的间隙用 bigram 回退
            while pos < *match_start {
                if pos + 2 <= seg.len() {
                    tokens.push(seg[pos..pos + 2].iter().collect());
                } else {
                    tokens.push(seg[pos].to_string());
                }
                pos += 1;
            }
            tokens.push(word.clone());
            pos = *match_end;
        }
        // 尾部未匹配用 bigram
        tokens.extend(Self::emit_bigram_fallback(&seg[pos..]));
        tokens
    }

    /// 无 AC 匹配时的 bigram 回退分词
    fn emit_bigram_fallback(seg: &[char]) -> Vec<String> {
        let len = seg.len();
        if len == 0 {
            return vec![];
        }
        if len == 1 {
            return vec![seg[0].to_string()];
        }
        if len == 2 {
            return vec![
                seg[0].to_string(),
                seg[1].to_string(),
                seg[0..2].iter().collect(),
            ];
        }
        (0..len - 1)
            .map(|j| seg[j..j + 2].iter().collect())
            .collect()
    }

    /// 提取拉丁/英文段，过滤非字母数字并转小写
    fn tokenize_latin_segment(chars: &[char], start: usize, end: usize) -> Vec<String> {
        let word: String = chars[start..end]
            .iter()
            .filter(|c| c.is_alphanumeric() || **c == '_')
            .collect();
        if word.is_empty() {
            vec![]
        } else {
            vec![word.to_lowercase()]
        }
    }
}
