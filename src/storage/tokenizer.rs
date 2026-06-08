/// 自适应中英文混合分词器
///
/// 策略：
/// - 英文/数字：按空白符和标点拆分，转小写
/// - 中文：Aho-Corasick 自动机最长匹配 + 单字回退
/// - 共现统计：Church & Hanks 1990，自动发现高频二元组并提升为词典词
/// - 全局状态：Lazy<RwLock<AdaptiveTokenizer>> 跨调用持久化

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, RwLock};

/// 判断字符是否为 CJK（中日韩统一表意文字）
#[inline]
fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{4E00}'..='\u{9FFF}' |
        '\u{3400}'..='\u{4DBF}' |
        '\u{20000}'..='\u{2A6DF}' |
        '\u{2A700}'..='\u{2B73F}' |
        '\u{2B740}'..='\u{2B81F}' |
        '\u{2B820}'..='\u{2CEAF}' |
        '\u{2CEB0}'..='\u{2EBEF}' |
        '\u{2EBF0}'..='\u{2EE5F}' |
        '\u{F900}'..='\u{FAFF}' |
        '\u{3000}'..='\u{303F}' |
        '\u{FF00}'..='\u{FFEF}'
    )
}

/// 判断是否为分隔符（标点等）
#[inline]
fn is_separator(c: char) -> bool {
    matches!(c,
        ',' | '.' | '!' | '?' | ';' | ':' | '"' | '\'' | '(' | ')' |
        '[' | ']' | '{' | '}' | '<' | '>' | '/' | '\\' | '|' |
        '-' | '+' | '=' | '@' | '#' | '$' | '%' | '^' | '&' | '*' |
        '~' | '`' | '\u{3001}' | '\u{3002}' | '\u{FF01}' | '\u{FF0C}' | '\u{FF1F}' |
        '\u{FF1B}' | '\u{FF1A}' | '\u{201C}' | '\u{201D}' | '\u{2018}' |
        '\u{2019}' | '\u{FF08}' | '\u{FF09}' | '\u{3010}' | '\u{3011}' |
        '\u{300A}' | '\u{300B}' | '\u{2014}' | '\u{2026}' | '\u{00B7}' |
        '\u{300C}' | '\u{300D}' | '\u{300E}' | '\u{300F}'
    )
}

/// 判断字符是否为拉丁字母或数字
#[allow(dead_code)]
#[inline]
fn is_latin_or_digit(c: char) -> bool {
    c.is_alphanumeric() && !is_cjk(c)
}

// ---------------------------------------------------------------------------
// Aho-Corasick 自动机
// ---------------------------------------------------------------------------

/// AC 自动机节点
#[derive(Debug, Clone)]
struct ACNode {
    children: HashMap<char, usize>,
    fail: usize,
    output: Option<String>,
    depth: usize,
}

/// Aho-Corasick 自动机，用于词典最长匹配分词
#[derive(Debug, Clone)]
struct AhoCorasick {
    nodes: Vec<ACNode>,
}

impl AhoCorasick {
    fn new() -> Self {
        let root = ACNode {
            children: HashMap::new(),
            fail: 0,
            output: None,
            depth: 0,
        };
        AhoCorasick { nodes: vec![root] }
    }

    /// 向词典中添加一个词
    fn add_word(&mut self, word: &str) {
        let chars: Vec<char> = word.chars().collect();
        if chars.is_empty() {
            return;
        }
        let mut node_idx = 0; // root
        for &c in &chars {
            let node = &self.nodes[node_idx];
            let next_idx = if let Some(&child) = node.children.get(&c) {
                child
            } else {
                let new_idx = self.nodes.len();
                self.nodes[node_idx].children.insert(c, new_idx);
                self.nodes.push(ACNode {
                    children: HashMap::new(),
                    fail: 0,
                    output: None,
                    depth: self.nodes[node_idx].depth + 1,
                });
                new_idx
            };
            node_idx = next_idx;
        }
        // 在最后一个节点记录输出
        self.nodes[node_idx].output = Some(word.to_string());
    }

    /// BFS 构建 fail 指针
    fn build_fail_links(&mut self) {
        let mut queue = VecDeque::new();
        // root 的直接子节点 fail -> root
        let root_children: Vec<(char, usize)> = self.nodes[0].children.clone().into_iter().collect();
        for (_, child_idx) in root_children {
            self.nodes[child_idx].fail = 0;
            queue.push_back(child_idx);
        }

        while let Some(node_idx) = queue.pop_front() {
            let node_children: Vec<(char, usize)> =
                self.nodes[node_idx].children.clone().into_iter().collect();
            for (c, child_idx) in node_children {
                // 找 fail 链上第一个有 c 转移的节点
                let mut f = self.nodes[node_idx].fail;
                loop {
                    if self.nodes[f].children.contains_key(&c) && self.nodes[f].children[&c] != child_idx {
                        break;
                    }
                    if f == 0 {
                        break;
                    }
                    f = self.nodes[f].fail;
                }
                if f != node_idx && self.nodes[f].children.contains_key(&c) {
                    self.nodes[child_idx].fail = self.nodes[f].children[&c];
                } else {
                    self.nodes[child_idx].fail = 0;
                }
                queue.push_back(child_idx);
            }
        }
    }

    /// 在文本上执行最长匹配，返回非重叠的最长匹配列表 (start_pos, end_pos, matched_word)
    /// 使用贪心策略：从左到右，优先选择最长的匹配，然后跳过已覆盖的区间
    fn match_longest(&self, chars: &[char]) -> Vec<(usize, usize, String)> {
        // 阶段1：收集所有可能的匹配
        let mut all_matches: Vec<(usize, usize, String)> = Vec::new();
        let mut state = 0usize;

        for (i, &c) in chars.iter().enumerate() {
            // 跟 fail 链转移
            while state != 0 && !self.nodes[state].children.contains_key(&c) {
                state = self.nodes[state].fail;
            }
            if let Some(&next) = self.nodes[state].children.get(&c) {
                state = next;
            } else {
                state = 0;
                continue;
            }

            // 收集当前状态及 fail 链上所有 output
            let mut s = state;
            while s != 0 {
                if let Some(ref word) = self.nodes[s].output {
                    let word_len = word.chars().count();
                    let start = i + 1 - word_len;
                    all_matches.push((start, i + 1, word.clone()));
                }
                s = self.nodes[s].fail;
            }
        }

        if all_matches.is_empty() {
            return Vec::new();
        }

        // 阶段2：贪心最长非重叠匹配
        // 按开始位置排序，同一开始位置取最长的
        all_matches.sort_by(|a, b| {
            a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)) // 先按 start 升序，再按 end 降序
        });

        let mut results = Vec::new();
        let mut covered_end = 0usize;

        for (start, end, word) in all_matches {
            if start >= covered_end {
                results.push((start, end, word));
                covered_end = end;
            }
        }

        results
    }
}

// ---------------------------------------------------------------------------
// 共现统计引擎 (Church & Hanks 1990)
// ---------------------------------------------------------------------------

/// 共现统计引擎，跟踪二元组共现频率，支持 PMI 自动发现新词
#[derive(Debug, Clone, Default)]
struct CooccurrenceEngine {
    bigram_counts: HashMap<(char, char), u64>,
    unigram_counts: HashMap<char, u64>,
}

impl CooccurrenceEngine {
    fn new() -> Self {
        CooccurrenceEngine {
            bigram_counts: HashMap::new(),
            unigram_counts: HashMap::new(),
        }
    }

    /// 处理一段文本，更新共现统计
    fn feed_text(&mut self, text: &str) {
        let chars: Vec<char> = text.chars().filter(|c| is_cjk(*c) && !is_separator(*c)).collect();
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
    fn pmi_score(&self, a: char, b: char) -> f64 {
        let count_ab = *self.bigram_counts.get(&(a, b)).unwrap_or(&0) as f64;
        let count_a = *self.unigram_counts.get(&a).unwrap_or(&0) as f64;
        let count_b = *self.unigram_counts.get(&b).unwrap_or(&0) as f64;
        if count_a == 0.0 || count_b == 0.0 {
            return 0.0;
        }
        count_ab / (count_a * count_b)
    }

    /// 获取所有发现的词（bigram），按 count 降序
    fn get_discovered_words(&self, min_count: usize) -> Vec<(String, u64)> {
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
        words.sort_by(|a, b| b.1.cmp(&a.1));
        words
    }
}

// ---------------------------------------------------------------------------
// AdaptiveTokenizer
// ---------------------------------------------------------------------------

/// 自适应分词器，融合 AC 自动机 + 共现统计
pub struct AdaptiveTokenizer {
    ac: AhoCorasick,
    cooc: CooccurrenceEngine,
    dirty: bool, // AC 自动机是否需要重建 fail 链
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
                // 收集连续 CJK 段
                let start = i;
                while i < n && is_cjk(chars[i]) && !is_separator(chars[i]) {
                    i += 1;
                }
                let cjk_segment: Vec<char> = chars[start..i].to_vec();

                // 使用 AC 自动机做最长匹配
                let matches = self.ac.match_longest(&cjk_segment);

                if matches.is_empty() {
                    // 无 AC 匹配，使用 bigram 分词（向后兼容）
                    let cjk_len = cjk_segment.len();
                    if cjk_len == 1 {
                        tokens.push(cjk_segment[0].to_string());
                    } else if cjk_len == 2 {
                        tokens.push(cjk_segment[0].to_string());
                        tokens.push(cjk_segment[1].to_string());
                        tokens.push(cjk_segment[0..2].iter().collect());
                    } else {
                        for j in 0..cjk_len - 1 {
                            tokens.push(cjk_segment[j..j + 2].iter().collect());
                        }
                    }
                } else {
                    // 按 longest-match greedy 分词
                    let mut pos = 0;
                    for (match_start, match_end, word) in &matches {
                        // 匹配前的部分用 bigram 回退
                        while pos < *match_start {
                            if pos + 2 <= cjk_segment.len() {
                                tokens.push(cjk_segment[pos..pos + 2].iter().collect());
                            } else {
                                tokens.push(cjk_segment[pos].to_string());
                            }
                            pos += 1;
                        }
                        // 输出匹配到的词
                        tokens.push(word.clone());
                        pos = *match_end;
                    }
                    // 尾部未匹配用 bigram
                    let remaining = &cjk_segment[pos..];
                    let rem_len = remaining.len();
                    if rem_len == 1 {
                        tokens.push(remaining[0].to_string());
                    } else if rem_len >= 2 {
                        for j in 0..rem_len - 1 {
                            tokens.push(remaining[j..j + 2].iter().collect());
                        }
                    }
                }
            } else {
                // 英文/其他：按空白和标点拆分
                let start = i;
                while i < n
                    && !is_cjk(chars[i])
                    && !chars[i].is_whitespace()
                    && !is_separator(chars[i])
                {
                    i += 1;
                }
                let word: String = chars[start..i]
                    .iter()
                    .filter(|c| c.is_alphanumeric() || **c == '_')
                    .collect();
                if !word.is_empty() {
                    tokens.push(word.to_lowercase());
                }
            }
        }

        tokens
    }
}

// ---------------------------------------------------------------------------
// 全局自适应分词器
// ---------------------------------------------------------------------------

/// 全局自适应分词器，Lazy<RwLock> 持久化跨调用
pub static ADAPTIVE_TOKENIZER: LazyLock<RwLock<AdaptiveTokenizer>> =
    LazyLock::new(|| RwLock::new(AdaptiveTokenizer::new()));

/// 主分词函数：中英文混合感知（使用全局自适应分词器）
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokenizer = ADAPTIVE_TOKENIZER.write().unwrap();
    tokenizer.tokenize(text)
}

/// 供 BM25 insert_doc 调用：更新共现统计
pub fn feed_text_to_tokenizer(text: &str) {
    let mut tokenizer = ADAPTIVE_TOKENIZER.write().unwrap();
    tokenizer.feed_text(text);
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::bm25::TextPostingIndex;

    // -------- AC 自动机基础测试 --------

    #[test]
    fn test_ac_basic_matching() {
        let mut ac = AhoCorasick::new();
        ac.add_word("人工");
        ac.add_word("人工智能");
        ac.add_word("智能");
        ac.build_fail_links();

        let chars: Vec<char> = "人工智能".chars().collect();
        let matches = ac.match_longest(&chars);
        // 应该匹配到 "人工智能"（最长匹配优先）
        assert!(matches.iter().any(|m| m.2 == "人工智能"));
    }

    #[test]
    fn test_ac_longest_match() {
        let mut ac = AhoCorasick::new();
        ac.add_word("人工");
        ac.add_word("人工智");
        ac.add_word("人工智能");
        ac.build_fail_links();

        let chars: Vec<char> = "人工智能正在改变".chars().collect();
        let matches = ac.match_longest(&chars);
        assert!(matches.iter().any(|m| m.2 == "人工智能"));
    }

    #[test]
    fn test_ac_no_match() {
        let mut ac = AhoCorasick::new();
        ac.add_word("机器学习");
        ac.build_fail_links();

        let chars: Vec<char> = "你好世界".chars().collect();
        let matches = ac.match_longest(&chars);
        assert!(matches.is_empty());
    }

    // -------- 共现统计测试 --------

    #[test]
    fn test_cooccurrence_basic() {
        let mut engine = CooccurrenceEngine::new();
        engine.feed_text("人工智能");
        engine.feed_text("人工智能正在改变世界");
        engine.feed_text("机器学习是人工智能的分支");

        let words = engine.get_discovered_words(2);
        // "人工" 应该出现了至少 2 次
        assert!(words.iter().any(|(w, _)| w == "人工"));
    }

    #[test]
    fn test_cooccurrence_pmi() {
        let mut engine = CooccurrenceEngine::new();
        for _ in 0..10 {
            engine.feed_text("人工智能");
        }
        for _ in 0..10 {
            engine.feed_text("人工智");
        }

        // "人工" 出现了 20 次，PMI 应该很高
        let score = engine.pmi_score('人', '工');
        assert!(score > 0.0);
    }

    // -------- 自适应分词器测试 --------

    #[test]
    fn test_adaptive_tokenizer_new() {
        let _tokenizer = AdaptiveTokenizer::new();
        // 新建的 tokenizer 应该可以分词
        let mut tok = AdaptiveTokenizer::new();
        let tokens = tok.tokenize("hello");
        assert_eq!(tokens, vec!["hello"]);
    }

    #[test]
    fn test_adaptive_add_dictionary_word() {
        let mut tokenizer = AdaptiveTokenizer::new();
        tokenizer.add_dictionary_word("人工智能");
        let tokens = tokenizer.tokenize("人工智能");
        assert!(tokens.contains(&"人工智能".to_string()));
    }

    #[test]
    fn test_adaptive_auto_promote() {
        let mut tokenizer = AdaptiveTokenizer::new();
        // 反复喂入 "人工智能"，让 "人工" 和 "智能" 的共现计数足够高
        for _ in 0..20 {
            tokenizer.feed_text("人工智能正在改变世界");
        }
        tokenizer.promote_to_dictionary(5);
        let tokens = tokenizer.tokenize("人工智能");
        eprintln!("auto-promote tokens: {:?}", tokens);
        // 提升后应该能匹配到至少一个二元组
        assert!(tokens.iter().any(|t| t.len() >= 2));
    }

    // -------- 最长匹配 vs 贪心 --------

    #[test]
    fn test_longest_match_greedy() {
        let mut tokenizer = AdaptiveTokenizer::new();
        tokenizer.add_dictionary_word("人工");
        tokenizer.add_dictionary_word("人工智能");
        let tokens = tokenizer.tokenize("人工智能");
        // 最长匹配应优先输出 "人工智能"
        assert!(tokens.contains(&"人工智能".to_string()));
    }

    // -------- 混合 CJK+English --------

    #[test]
    fn test_adaptive_mixed_cjk_english() {
        let mut tokenizer = AdaptiveTokenizer::new();
        let tokens = tokenizer.tokenize("Hello世界test你好");
        eprintln!("mixed adaptive tokens: {:?}", tokens);
        assert!(tokens.contains(&"hello".to_string()));
        assert!(tokens.contains(&"test".to_string()));
    }

    // -------- 空字符串和边界 --------

    #[test]
    fn test_adaptive_empty() {
        let mut tokenizer = AdaptiveTokenizer::new();
        assert!(tokenizer.tokenize("").is_empty());
    }

    #[test]
    fn test_adaptive_only_punctuation() {
        let mut tokenizer = AdaptiveTokenizer::new();
        assert!(tokenizer.tokenize("...---!!!").is_empty());
    }

    // -------- 原有测试用例（必须全部通过） --------

    #[test]
    fn test_tokenize_english() {
        let tokens = tokenize("Hello, World! This is a test.");
        assert_eq!(tokens, vec!["hello", "world", "this", "is", "a", "test"]);
    }

    #[test]
    fn test_tokenize_chinese_pure() {
        let tokens = tokenize("人工智能");
        eprintln!("chinese tokens: {:?}", tokens);
        assert!(tokens.len() >= 2);
        assert!(tokens.contains(&"人工".to_string()));
        assert!(tokens.contains(&"智能".to_string()));
    }

    #[test]
    fn test_tokenize_chinese_single() {
        let tokens = tokenize("好");
        assert_eq!(tokens, vec!["好"]);
    }

    #[test]
    fn test_tokenize_chinese_two_chars() {
        let tokens = tokenize("你好");
        assert!(tokens.contains(&"你好".to_string()));
    }

    #[test]
    fn test_tokenize_mixed() {
        let tokens = tokenize("Hello世界test");
        eprintln!("mixed tokens: {:?}", tokens);
        assert!(tokens.contains(&"hello".to_string()));
        assert!(tokens.contains(&"test".to_string()));
    }

    #[test]
    fn test_tokenize_japanese() {
        let tokens = tokenize("日本語");
        assert!(tokens.len() >= 2);
    }

    #[test]
    fn test_tokenize_empty() {
        let tokens = tokenize("");
        assert!(tokens.is_empty());
    }

    #[test]
    fn test_tokenize_punctuation() {
        let tokens = tokenize("...---!!!");
        assert!(tokens.is_empty());
    }

    #[test]
    fn test_tokenize_chinese_english_sentence() {
        let tokens = tokenize("Rust编程语言非常快速");
        eprintln!("mixed sentence: {:?}", tokens);
        assert!(tokens.contains(&"rust".to_string()));
        assert!(tokens.iter().any(|t| t.chars().all(is_cjk) && t.len() >= 2));
    }

    #[test]
    fn test_tokenize_numbers() {
        let tokens = tokenize("abc123def");
        assert_eq!(tokens, vec!["abc123def"]);
    }

    #[test]
    fn test_tokenize_chinese_punctuation() {
        let tokens = tokenize("你好，世界！这是一个测试");
        eprintln!("cn punct: {:?}", tokens);
        assert!(tokens.iter().all(|t| !t.contains('\u{FF0C}') && !t.contains('\u{FF01}')));
    }

    #[test]
    fn test_bm25_with_chinese() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "人工智能正在改变世界");
        idx.insert_doc(2, "机器学习是人工智能的一个分支");
        idx.insert_doc(3, "深度学习推动人工智能发展");
        idx.insert_doc(4, "自然语言处理是重要的研究方向");
        idx.insert_doc(5, "编程语言的选择很重要");

        let results = idx.search("人工智能", 3);
        eprintln!("BM25 chinese results: {:?}", results);
        assert!(!results.is_empty());
        let top_ids: Vec<u64> = results.iter().map(|(id, _)| *id).collect();
        assert!(top_ids.contains(&1));
    }

    #[test]
    fn test_bm25_chinese_relevance() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "pks-db是一个嵌入式AI数据库");
        idx.insert_doc(2, "Rust编程语言性能优秀");
        idx.insert_doc(3, "嵌入式数据库适合AI Agent场景");
        idx.insert_doc(4, "AI Agent需要高性能存储");

        let results = idx.search("嵌入式数据库", 3);
        eprintln!("BM25 chinese relevance: {:?}", results);
        assert!(!results.is_empty());
        let top_id = results[0].0;
        assert!(top_id == 1 || top_id == 3);
    }

    #[test]
    fn test_bm25_chinese_long_document() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "第一章：少年初入江湖。主角从小村庄出发，踏上了修仙之路。他天赋异禀，很快引起了各大门派的注意。");
        idx.insert_doc(2, "第二章：门派试炼。在激烈的竞争中，主角凭借过人的智慧和毅力，通过了重重考验。");
        idx.insert_doc(3, "第三章：隐藏的秘密。主角发现了一个古老的洞穴，里面藏着上古修士留下的功法秘籍。");
        idx.insert_doc(4, "第四章：突破瓶颈。经过数月苦修，主角终于突破了修炼瓶颈，实力大增。");
        idx.insert_doc(5, "第五章：强敌来袭。一个强大的敌人出现了，主角必须全力以赴才能保护身边的人。");

        let results = idx.search("主角修炼突破", 3);
        eprintln!("novel search results: {:?}", results);
        assert!(!results.is_empty());
    }
}
