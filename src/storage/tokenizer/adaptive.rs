//! 自适应分词器，融合 AC 自动机 + 共现统计
//!
//! H101 真正修复：使用 RwLock 实现读写分离
//! - tokenize() 使用 read() 锁，支持并发分词
//! - feed_text() 使用 write() 锁更新共现统计
//! - dirty 标志使用 AtomicBool，无锁检查

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;

use super::aho_corasick::AhoCorasick;
use super::char_util::{is_cjk, is_separator};
use super::cooccurrence::CooccurrenceEngine;

const CJK_DICTIONARY: &[&str] = &[
    "人工智能",
    "机器学习",
    "深度学习",
    "神经网络",
    "向量数据库",
    "全文检索",
    "分词器",
    "停用词",
    "倒排索引",
    "相似度",
    "数据存储",
    "查询引擎",
    "执行引擎",
    "事务处理",
    "并发控制",
    "知识库",
    "语义搜索",
    "自然语言",
    "数据库",
    "索引",
    "文档",
    "查询",
    "检索",
    "向量",
    "存储",
    "计算",
    "模型",
    "算法",
    "系统",
    "项目",
    "用户",
    "数据",
    "性能",
    "安全",
    "配置",
    "服务",
    "协议",
    "节点",
    "集群",
];

const STOP_WORDS: &[&str] = &[
    "的", "了", "和", "是", "在", "有", "与", "及", "或", "而", "并", "中", "上", "下", "为", "被",
    "把", "将", "就", "都", "也", "很", "更", "最", "这", "那", "一个", "一种", "我们", "你们",
    "他们", "它们", "the", "a", "an", "and", "or", "but", "is", "are", "was", "were", "be", "been",
    "being", "in", "on", "at", "to", "for", "of", "with", "by", "from", "as", "that", "this",
    "these", "those", "it", "its", "we", "you", "they", "he", "she", "not", "no",
];

/// 自适应分词器，融合 AC 自动机 + 共现统计
///
/// H101 真正修复：使用读写锁分离，tokenize 只需 read() 锁
pub struct AdaptiveTokenizer {
    ac: RwLock<AhoCorasick>,
    cooc: RwLock<CooccurrenceEngine>,
    dirty: AtomicBool, // AC 自动机是否需要重建 fail 链
}

impl Default for AdaptiveTokenizer {
    fn default() -> Self {
        Self::new()
    }
}

impl AdaptiveTokenizer {
    pub fn new() -> Self {
        let mut ac = AhoCorasick::new();
        for word in CJK_DICTIONARY {
            ac.add_word(word);
        }
        AdaptiveTokenizer {
            ac: RwLock::new(ac),
            cooc: RwLock::new(CooccurrenceEngine::new()),
            dirty: AtomicBool::new(true),
        }
    }

    /// 添加词典词到 AC 自动机
    pub fn add_dictionary_word(&self, word: &str) {
        // B109: 锁中毒时记录告警，让运维感知数据不一致风险
        let mut ac = self.ac.write().unwrap_or_else(|e| {
            tracing::error!("B109: AC 自动机写锁中毒，恢复数据可能不一致: {}", e);
            e.into_inner()
        });
        ac.add_word(word);
        self.dirty.store(true, Ordering::Release);
    }

    /// 处理文本更新共现统计
    pub fn feed_text(&self, text: &str) {
        // B109: 锁中毒时记录告警
        let mut cooc = self.cooc.write().unwrap_or_else(|e| {
            tracing::error!("B109: 共现统计写锁中毒，恢复数据可能不一致: {}", e);
            e.into_inner()
        });
        cooc.feed_text(text);
    }

    /// 获取自动发现的词
    pub fn get_discovered_words(&self, min_count: usize) -> Vec<(String, u64)> {
        let cooc = self.cooc.read().unwrap_or_else(|e| e.into_inner());
        cooc.get_discovered_words(min_count)
    }

    /// 自动提升高频 bigram 到词典
    pub fn promote_to_dictionary(&self, min_count: usize) {
        let threshold = 1e-4; // PMI 阈值

        // B78: 在同一个读锁作用域内一次性计算好所有候选词及其 PMI 分数，
        // 避免先释放读锁再重新获取读锁（期间若 feed_text 触发写锁等待，会造成写锁饥饿死锁）
        let candidates: Vec<String> = {
            let cooc = self.cooc.read().unwrap_or_else(|e| e.into_inner());
            cooc.get_discovered_words(min_count)
                .into_iter()
                .filter_map(|(word, _count)| {
                    let chars: Vec<char> = word.chars().collect();
                    if chars.len() == 2 {
                        let a = chars[0];
                        let b = chars[1];
                        if cooc.pmi_score(a, b) >= threshold {
                            return Some(word);
                        }
                    }
                    None
                })
                .collect()
        };

        // 只需获取 ac 写锁添加词典，不再持有 cooc 读锁
        let mut ac = self.ac.write().unwrap_or_else(|e| e.into_inner());
        for word in candidates {
            ac.add_word(&word);
            self.dirty.store(true, Ordering::Release);
        }
    }

    /// 确保 fail 链已构建（内部方法，需要已持有写锁）
    fn ensure_built_locked(ac: &mut AhoCorasick, dirty: &AtomicBool) {
        if dirty.load(Ordering::Acquire) {
            ac.build_fail_links();
            dirty.store(false, Ordering::Release);
        }
    }

    /// 使用 AC 自动机 + 单字回退进行分词
    ///
    /// H101 真正修复：使用 read() 锁，只在需要重建时获取写锁
    pub fn tokenize(&self, text: &str) -> Vec<String> {
        if text.is_empty() {
            return vec![];
        }

        // B108: 输入文本长度上限（1MB），防止超长文本导致内存耗尽或 CPU 过载
        const MAX_TOKENIZE_INPUT: usize = 1024 * 1024;
        if text.len() > MAX_TOKENIZE_INPUT {
            tracing::warn!(
                input_len = text.len(),
                max = MAX_TOKENIZE_INPUT,
                "B108: tokenize 输入超出长度上限，截断处理"
            );
            // 截断到上限而非拒绝，保证可用性
            return self.tokenize_inner(&text[..MAX_TOKENIZE_INPUT]);
        }
        self.tokenize_inner(text)
    }

    /// tokenize 内部实现（无长度检查，由 tokenize 调用前保证）
    fn tokenize_inner(&self, text: &str) -> Vec<String> {

        // 检查是否需要重建 fail 链
        if self.dirty.load(Ordering::Acquire) {
            let mut ac = self.ac.write().unwrap_or_else(|e| e.into_inner());
            Self::ensure_built_locked(&mut ac, &self.dirty);
        }

        // 获取 read 锁进行分词
        let ac = self.ac.read().unwrap_or_else(|e| e.into_inner());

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
                tokens.extend(Self::tokenize_cjk_with_ac(&ac, &seg));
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
        Self::filter_stop_words(tokens)
    }

    fn is_stop_word(token: &str) -> bool {
        STOP_WORDS.contains(&token)
    }

    fn filter_stop_words(tokens: Vec<String>) -> Vec<String> {
        tokens
            .into_iter()
            .filter(|token| !Self::is_stop_word(token.as_str()))
            .collect()
    }

    /// 对 CJK 段进行分词：AC 最长匹配 + bigram 回退（使用外部 AC 引用）
    fn tokenize_cjk_with_ac(ac: &AhoCorasick, seg: &[char]) -> Vec<String> {
        let matches = ac.match_longest(seg);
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
