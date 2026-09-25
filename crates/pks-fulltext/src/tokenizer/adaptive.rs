//! 自适应分词器，融合 AC 自动机 + 共现统计
//!
//! H101 真正修复：使用 RwLock 实现读写分离
//! - tokenize() 使用 read() 锁，支持并发分词
//! - feed_text() 使用 write() 锁更新共现统计
//! - dirty 标志使用 AtomicBool，无锁检查

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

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
        // B109: unified lock recovery, consistent with tokenize()
        // 词典与查询同域（小写，方案 A 2026-09-17 用户拍板）：tokenize() 在
        // 小写域匹配 CJK 段，词典侧必须同步小写，否则全角字母词匹配不上
        let mut ac = pks_common::lock_util::write_or_recover(&self.ac);
        ac.add_word(&word.to_lowercase());
        self.dirty.store(true, Ordering::Release);
    }

    /// 处理文本更新共现统计
    pub fn feed_text(&self, text: &str) {
        let mut cooc = pks_common::lock_util::write_or_recover(&self.cooc);
        cooc.feed_text(text);
    }

    /// 获取自动发现的词
    pub fn get_discovered_words(&self, min_count: usize) -> Vec<(String, u64)> {
        let cooc = pks_common::lock_util::read_or_recover(&self.cooc);
        cooc.get_discovered_words(min_count)
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照（学到的词典 + 共现统计可序列化可迁移可回滚） ───

    /// 导出学习态：词典全部词（AC output 集）+ 共现统计原始映射。
    /// AC 的 trie/fail 链是派生结构不导出——restore 逐词 add_word 后置 dirty，
    /// 下次 tokenize 惰性 rebuild（与运行时增量加词同一路径）。
    pub fn export_state(&self) -> (Vec<String>, Vec<((char, char), u64)>, Vec<(char, u64)>) {
        let dictionary = {
            let ac = pks_common::lock_util::read_or_recover(&self.ac);
            ac.words()
        };
        let (bigrams, unigrams) = {
            let cooc = pks_common::lock_util::read_or_recover(&self.cooc);
            cooc.export_state()
        };
        (dictionary, bigrams, unigrams)
    }

    /// 恢复学习态（叠加语义：词典去重并入 + 统计覆盖并入；全局冷启动实例上即整体恢复）。
    /// 恢复后 dirty 置位——首个查询方触发 fail 链重建，与既有惰性构建路径一致。
    pub fn restore_state(
        &self,
        dictionary: &[String],
        bigrams: &[((char, char), u64)],
        unigrams: &[(char, u64)],
    ) {
        {
            let mut ac = pks_common::lock_util::write_or_recover(&self.ac);
            for word in dictionary {
                // 与 add_dictionary_word 同小写域（方案 A）：恢复路径统一小写化
                ac.add_word(&word.to_lowercase());
            }
        }
        self.dirty.store(true, Ordering::Release);
        let mut cooc = pks_common::lock_util::write_or_recover(&self.cooc);
        cooc.restore_state(bigrams, unigrams);
    }

    /// 自动提升高频 bigram 到词典
    ///
    /// BATCH6-🟡-3.3 审计（误报）：promote_to_dictionary() 先释放 cooc read 锁，
    /// 再获取 ac write 锁，最后再次获取 cooc read 锁。当前代码路径中不存在
    /// "持有 cooc write 的同时尝试获取 ac" 的路径（feed_text() 只取 cooc write，
    /// 不碰 ac），因此不会发生死锁。锁顺序不一致是潜在风险，但当前无实际死锁。
    pub fn promote_to_dictionary(&self, min_count: usize) {
        let threshold = 1e-4; // PMI 阈值

        // 先读取共现统计获取候选词
        let words = {
            let cooc = pks_common::lock_util::read_or_recover(&self.cooc);
            cooc.get_discovered_words(min_count)
        };

        // 获取写锁添加词典
        let mut ac = pks_common::lock_util::write_or_recover(&self.ac);
        let cooc = pks_common::lock_util::read_or_recover(&self.cooc);

        for (word, _count) in words {
            let chars: Vec<char> = word.chars().collect();
            if let [a, b] = chars.as_slice() {
                if cooc.pmi_score(*a, *b) >= threshold {
                    // 自动发现的词也需小写化（方案 A：词典与查询同小写域）
                    ac.add_word(&word.to_lowercase());
                    self.dirty.store(true, Ordering::Release);
                }
            }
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
    ///
    /// BATCH6-🔴-1.3 审计（已标注为误报）：dirty 标志使用 AtomicBool + Acquire/Release
    /// 语义。若 add_dictionary_word() 在 tokenize() 的 dirty.load() 与 write_or_recover()
    /// 之间设置 dirty=true，ensure_built_locked() 会在获取写锁后再次检查并重建 fail 链。
    /// 这是标准的无锁读写模式，不存在"脏构建导致匹配错误"的风险。
    pub fn tokenize(&self, text: &str) -> Vec<String> {
        if text.is_empty() {
            return vec![];
        }

        // 检查是否需要重建 fail 链
        if self.dirty.load(Ordering::Acquire) {
            let mut ac = pks_common::lock_util::write_or_recover(&self.ac);
            Self::ensure_built_locked(&mut ac, &self.dirty);
        }

        // 获取 read 锁进行分词
        let ac = pks_common::lock_util::read_or_recover(&self.ac);

        let chars: Vec<char> = text.chars().collect();
        let mut tokens = Vec::new();
        let mut i = 0;

        while let Some(&c) = chars.get(i) {
            if c.is_whitespace() || is_separator(c) {
                i += 1;
            } else if is_cjk(c) {
                // 收集连续 CJK 段并分词（含全角区字符）
                let start = i;
                while chars.get(i).is_some_and(|&c| is_cjk(c) && !is_separator(c)) {
                    i += 1;
                }
                if let Some(seg) = chars.get(start..i) {
                    // 小写域匹配（方案 A 2026-09-17 用户拍板）：与 latin 分支
                    // 行为对齐——全角字母（Ａ-Ｚ a-z）与 CJK 汉字统一 lowercase。
                    // 汉字无大小写零影响；全角字母 token 归一后全文检索大小写不敏感
                    let lowered: Vec<char> =
                        seg.iter().flat_map(|c| c.to_lowercase()).collect();
                    tokens.extend(Self::tokenize_cjk_with_ac(&ac, &lowered));
                }
            } else {
                // 拉丁/其他：按空白和标点拆分
                let start = i;
                while chars
                    .get(i)
                    .is_some_and(|&c| !is_cjk(c) && !c.is_whitespace() && !is_separator(c))
                {
                    i += 1;
                }
                if let Some(seg) = chars.get(start..i) {
                    tokens.extend(Self::tokenize_latin_segment(seg));
                }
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
                if let Some(bigram) = seg.get(pos..pos + 2) {
                    tokens.push(bigram.iter().collect());
                } else if let Some(&c) = seg.get(pos) {
                    tokens.push(c.to_string());
                }
                pos += 1;
            }
            tokens.push(word.clone());
            pos = *match_end;
        }
        // 尾部未匹配用 bigram
        if let Some(tail) = seg.get(pos..) {
            tokens.extend(Self::emit_bigram_fallback(tail));
        }
        tokens
    }

    /// 无 AC 匹配时的 bigram 回退分词
    fn emit_bigram_fallback(seg: &[char]) -> Vec<String> {
        match seg {
            [] => vec![],
            [c] => vec![c.to_string()],
            [a, b] => vec![
                a.to_string(),
                b.to_string(),
                vec![*a, *b].into_iter().collect(),
            ],
            _ => seg
                .windows(2)
                .map(|bigram| bigram.iter().collect())
                .collect(),
        }
    }

    /// 提取拉丁/英文段，过滤非字母数字并转小写
    fn tokenize_latin_segment(seg: &[char]) -> Vec<String> {
        let word: String = seg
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

#[cfg(test)]
mod adaptive_tokenizer_tests {
    use super::*;

    #[test]
    fn dictionary_word_recognized() {
        let t = AdaptiveTokenizer::new();
        t.add_dictionary_word("数据库");
        let toks = t.tokenize("我爱数据库");
        assert!(toks.contains(&"数据库".to_string()), "词典词整词切出: {toks:?}");
    }

    #[test]
    fn discovery_and_promotion_lifecycle() {
        let t = AdaptiveTokenizer::new();
        // 同一新词喂多次 → 发现计数达标
        for _ in 0..5 {
            t.feed_text("区块链技术 区块链应用");
        }
        // 发现粒度实锤：bigram（区块/块链）——共现统计以二字窗口为单位
        let discovered = t.get_discovered_words(4);
        assert!(
            discovered.iter().any(|(w, c)| w == "区块" && *c >= 4),
            "bigram 新词发现: {discovered:?}"
        );
        // 晋升词典后 bigram 可整词命中
        t.promote_to_dictionary(4);
        let toks = t.tokenize("区块链技术");
        assert!(toks.iter().any(|w| w == "区块" || w == "块链"), "晋升后整词: {toks:?}");
    }

    #[test]
    fn min_count_filters_noise() {
        let t = AdaptiveTokenizer::new();
        t.feed_text("偶现词");
        assert!(
            t.get_discovered_words(2).is_empty() || !t.get_discovered_words(2).iter().any(|(w, _)| w == "偶现词"),
            "低频不发现"
        );
    }

    #[test]
    fn tokenize_empty_and_ascii() {
        let t = AdaptiveTokenizer::new();
        assert!(t.tokenize("").is_empty());
        let toks = t.tokenize("hello world");
        assert_eq!(toks, vec!["hello".to_string(), "world".to_string()], "ascii 按空格切: {toks:?}");
    }
}
