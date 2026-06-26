/// 鑷€傚簲涓嫳鏂囨贩鍚堝垎璇嶅櫒
///
/// 绛栫暐锛?/// - 鑻辨枃/鏁板瓧锛氭寜绌虹櫧绗﹀拰鏍囩偣鎷嗗垎锛岃浆灏忓啓
/// - 涓枃锛欰ho-Corasick 鑷姩鏈烘渶闀垮尮閰?+ 鍗曞瓧鍥為€€
/// - 鍏辩幇缁熻锛欳hurch & Hanks 1990锛岃嚜鍔ㄥ彂鐜伴珮棰戜簩鍏冪粍骞舵彁鍗囦负璇嶅吀璇?/// - 鍏ㄥ眬鐘舵€侊細Lazy<RwLock<AdaptiveTokenizer>> 璺ㄨ皟鐢ㄦ寔涔呭寲

use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, RwLock};

/// 鍒ゆ柇瀛楃鏄惁涓?CJK锛堜腑鏃ラ煩缁熶竴琛ㄦ剰鏂囧瓧锛?#[inline]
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

/// 鍒ゆ柇鏄惁涓哄垎闅旂锛堟爣鐐圭瓑锛?#[inline]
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

/// 鍒ゆ柇瀛楃鏄惁涓烘媺涓佸瓧姣嶆垨鏁板瓧
#[allow(dead_code)]
#[inline]
fn is_latin_or_digit(c: char) -> bool {
    c.is_alphanumeric() && !is_cjk(c)
}

// ---------------------------------------------------------------------------
// Aho-Corasick 鑷姩鏈?// ---------------------------------------------------------------------------

/// AC 鑷姩鏈鸿妭鐐?#[derive(Debug, Clone)]
struct ACNode {
    children: HashMap<char, usize>,
    fail: usize,
    output: Option<String>,
    depth: usize,
}

/// Aho-Corasick 鑷姩鏈猴紝鐢ㄤ簬璇嶅吀鏈€闀垮尮閰嶅垎璇?#[derive(Debug, Clone)]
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

    /// 鍚戣瘝鍏镐腑娣诲姞涓€涓瘝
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
        // 鍦ㄦ渶鍚庝竴涓妭鐐硅褰曡緭鍑?        self.nodes[node_idx].output = Some(word.to_string());
    }

    /// BFS 鏋勫缓 fail 鎸囬拡
    fn build_fail_links(&mut self) {
        let mut queue = VecDeque::new();
        // root 鐨勭洿鎺ュ瓙鑺傜偣 fail -> root
        let root_children: Vec<(char, usize)> = self.nodes[0].children.clone().into_iter().collect();
        for (_, child_idx) in root_children {
            self.nodes[child_idx].fail = 0;
            queue.push_back(child_idx);
        }

        while let Some(node_idx) = queue.pop_front() {
            let node_children: Vec<(char, usize)> =
                self.nodes[node_idx].children.clone().into_iter().collect();
            for (c, child_idx) in node_children {
                // 鎵?fail 閾句笂绗竴涓湁 c 杞Щ鐨勮妭鐐?                let mut f = self.nodes[node_idx].fail;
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

    /// 鍦ㄦ枃鏈笂鎵ц鏈€闀垮尮閰嶏紝杩斿洖闈為噸鍙犵殑鏈€闀垮尮閰嶅垪琛?(start_pos, end_pos, matched_word)
    /// 浣跨敤璐績绛栫暐锛氫粠宸﹀埌鍙筹紝浼樺厛閫夋嫨鏈€闀跨殑鍖归厤锛岀劧鍚庤烦杩囧凡瑕嗙洊鐨勫尯闂?    fn match_longest(&self, chars: &[char]) -> Vec<(usize, usize, String)> {
        // 闃舵1锛氭敹闆嗘墍鏈夊彲鑳界殑鍖归厤
        let mut all_matches: Vec<(usize, usize, String)> = Vec::new();
        let mut state = 0usize;

        for (i, &c) in chars.iter().enumerate() {
            // 璺?fail 閾捐浆绉?            while state != 0 && !self.nodes[state].children.contains_key(&c) {
                state = self.nodes[state].fail;
            }
            if let Some(&next) = self.nodes[state].children.get(&c) {
                state = next;
            } else {
                state = 0;
                continue;
            }

            // 鏀堕泦褰撳墠鐘舵€佸強 fail 閾句笂鎵€鏈?output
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

        // 闃舵2锛氳椽蹇冩渶闀块潪閲嶅彔鍖归厤
        // 鎸夊紑濮嬩綅缃帓搴忥紝鍚屼竴寮€濮嬩綅缃彇鏈€闀跨殑
        all_matches.sort_by(|a, b| {
            a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)) // 鍏堟寜 start 鍗囧簭锛屽啀鎸?end 闄嶅簭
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
// 鍏辩幇缁熻寮曟搸 (Church & Hanks 1990)
// ---------------------------------------------------------------------------

/// 鍏辩幇缁熻寮曟搸锛岃窡韪簩鍏冪粍鍏辩幇棰戠巼锛屾敮鎸?PMI 鑷姩鍙戠幇鏂拌瘝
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

    /// 澶勭悊涓€娈垫枃鏈紝鏇存柊鍏辩幇缁熻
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

    /// 璁＄畻 PMI-like 寰楀垎: count(ab) / (count(a) * count(b))
    /// 鍊艰秺楂樿〃绀?ab 瓒婂彲鑳芥槸涓€涓瘝
    fn pmi_score(&self, a: char, b: char) -> f64 {
        let count_ab = *self.bigram_counts.get(&(a, b)).unwrap_or(&0) as f64;
        let count_a = *self.unigram_counts.get(&a).unwrap_or(&0) as f64;
        let count_b = *self.unigram_counts.get(&b).unwrap_or(&0) as f64;
        if count_a == 0.0 || count_b == 0.0 {
            return 0.0;
        }
        count_ab / (count_a * count_b)
    }

    /// 鑾峰彇鎵€鏈夊彂鐜扮殑璇嶏紙bigram锛夛紝鎸?count 闄嶅簭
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

/// 鑷€傚簲鍒嗚瘝鍣紝铻嶅悎 AC 鑷姩鏈?+ 鍏辩幇缁熻
pub struct AdaptiveTokenizer {
    ac: AhoCorasick,
    cooc: CooccurrenceEngine,
    dirty: bool, // AC 鑷姩鏈烘槸鍚﹂渶瑕侀噸寤?fail 閾?}

impl AdaptiveTokenizer {
    pub fn new() -> Self {
        AdaptiveTokenizer {
            ac: AhoCorasick::new(),
            cooc: CooccurrenceEngine::new(),
            dirty: true,
        }
    }

    /// 娣诲姞璇嶅吀璇嶅埌 AC 鑷姩鏈?    pub fn add_dictionary_word(&mut self, word: &str) {
        self.ac.add_word(word);
        self.dirty = true;
    }

    /// 澶勭悊鏂囨湰鏇存柊鍏辩幇缁熻
    pub fn feed_text(&mut self, text: &str) {
        self.cooc.feed_text(text);
    }

    /// 鑾峰彇鑷姩鍙戠幇鐨勮瘝
    pub fn get_discovered_words(&self, min_count: usize) -> Vec<(String, u64)> {
        self.cooc.get_discovered_words(min_count)
    }

    /// 鑷姩鎻愬崌楂橀 bigram 鍒拌瘝鍏?    pub fn promote_to_dictionary(&mut self, min_count: usize) {
        let threshold = 1e-4; // PMI 闃堝€?        let words = self.cooc.get_discovered_words(min_count);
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

    /// 纭繚 fail 閾惧凡鏋勫缓
    fn ensure_built(&mut self) {
        if self.dirty {
            self.ac.build_fail_links();
            self.dirty = false;
        }
    }

    /// 浣跨敤 AC 鑷姩鏈?+ 鍗曞瓧鍥為€€杩涜鍒嗚瘝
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
                // 鏀堕泦杩炵画 CJK 娈?                let start = i;
                while i < n && is_cjk(chars[i]) && !is_separator(chars[i]) {
                    i += 1;
                }
                let cjk_segment: Vec<char> = chars[start..i].to_vec();

                // 浣跨敤 AC 鑷姩鏈哄仛鏈€闀垮尮閰?                let matches = self.ac.match_longest(&cjk_segment);

                if matches.is_empty() {
                    // 鏃?AC 鍖归厤锛屼娇鐢?bigram 鍒嗚瘝锛堝悜鍚庡吋瀹癸級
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
                    // 鎸?longest-match greedy 鍒嗚瘝
                    let mut pos = 0;
                    for (match_start, match_end, word) in &matches {
                        // 鍖归厤鍓嶇殑閮ㄥ垎鐢?bigram 鍥為€€
                        while pos < *match_start {
                            if pos + 2 <= cjk_segment.len() {
                                tokens.push(cjk_segment[pos..pos + 2].iter().collect());
                            } else {
                                tokens.push(cjk_segment[pos].to_string());
                            }
                            pos += 1;
                        }
                        // 杈撳嚭鍖归厤鍒扮殑璇?                        tokens.push(word.clone());
                        pos = *match_end;
                    }
                    // 灏鹃儴鏈尮閰嶇敤 bigram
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
                // 鑻辨枃/鍏朵粬锛氭寜绌虹櫧鍜屾爣鐐规媶鍒?                let start = i;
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
// 鍏ㄥ眬鑷€傚簲鍒嗚瘝鍣?// ---------------------------------------------------------------------------

/// 鍏ㄥ眬鑷€傚簲鍒嗚瘝鍣紝Lazy<RwLock> 鎸佷箙鍖栬法璋冪敤
pub static ADAPTIVE_TOKENIZER: LazyLock<RwLock<AdaptiveTokenizer>> =
    LazyLock::new(|| RwLock::new(AdaptiveTokenizer::new()));

/// 涓诲垎璇嶅嚱鏁帮細涓嫳鏂囨贩鍚堟劅鐭ワ紙浣跨敤鍏ㄥ眬鑷€傚簲鍒嗚瘝鍣級
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokenizer = ADAPTIVE_TOKENIZER.write().unwrap();
    tokenizer.tokenize(text)
}

/// 渚?BM25 insert_doc 璋冪敤锛氭洿鏂板叡鐜扮粺璁?pub fn feed_text_to_tokenizer(text: &str) {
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

    // -------- AC 鑷姩鏈哄熀纭€娴嬭瘯 --------

    #[test]
    fn test_ac_basic_matching() {
        let mut ac = AhoCorasick::new();
        ac.add_word("浜哄伐");
        ac.add_word("浜哄伐鏅鸿兘");
        ac.add_word("鏅鸿兘");
        ac.build_fail_links();

        let chars: Vec<char> = "浜哄伐鏅鸿兘".chars().collect();
        let matches = ac.match_longest(&chars);
        // 搴旇鍖归厤鍒?"浜哄伐鏅鸿兘"锛堟渶闀垮尮閰嶄紭鍏堬級
        assert!(matches.iter().any(|m| m.2 == "浜哄伐鏅鸿兘"));
    }

    #[test]
    fn test_ac_longest_match() {
        let mut ac = AhoCorasick::new();
        ac.add_word("浜哄伐");
        ac.add_word("浜哄伐鏅?);
        ac.add_word("浜哄伐鏅鸿兘");
        ac.build_fail_links();

        let chars: Vec<char> = "浜哄伐鏅鸿兘姝ｅ湪鏀瑰彉".chars().collect();
        let matches = ac.match_longest(&chars);
        assert!(matches.iter().any(|m| m.2 == "浜哄伐鏅鸿兘"));
    }

    #[test]
    fn test_ac_no_match() {
        let mut ac = AhoCorasick::new();
        ac.add_word("鏈哄櫒瀛︿範");
        ac.build_fail_links();

        let chars: Vec<char> = "浣犲ソ涓栫晫".chars().collect();
        let matches = ac.match_longest(&chars);
        assert!(matches.is_empty());
    }

    // -------- 鍏辩幇缁熻娴嬭瘯 --------

    #[test]
    fn test_cooccurrence_basic() {
        let mut engine = CooccurrenceEngine::new();
        engine.feed_text("浜哄伐鏅鸿兘");
        engine.feed_text("浜哄伐鏅鸿兘姝ｅ湪鏀瑰彉涓栫晫");
        engine.feed_text("鏈哄櫒瀛︿範鏄汉宸ユ櫤鑳界殑鍒嗘敮");

        let words = engine.get_discovered_words(2);
        // "浜哄伐" 搴旇鍑虹幇浜嗚嚦灏?2 娆?        assert!(words.iter().any(|(w, _)| w == "浜哄伐"));
    }

    #[test]
    fn test_cooccurrence_pmi() {
        let mut engine = CooccurrenceEngine::new();
        for _ in 0..10 {
            engine.feed_text("浜哄伐鏅鸿兘");
        }
        for _ in 0..10 {
            engine.feed_text("浜哄伐鏅?);
        }

        // "浜哄伐" 鍑虹幇浜?20 娆★紝PMI 搴旇寰堥珮
        let score = engine.pmi_score('浜?, '宸?);
        assert!(score > 0.0);
    }

    // -------- 鑷€傚簲鍒嗚瘝鍣ㄦ祴璇?--------

    #[test]
    fn test_adaptive_tokenizer_new() {
        let _tokenizer = AdaptiveTokenizer::new();
        // 鏂板缓鐨?tokenizer 搴旇鍙互鍒嗚瘝
        let mut tok = AdaptiveTokenizer::new();
        let tokens = tok.tokenize("hello");
        assert_eq!(tokens, vec!["hello"]);
    }

    #[test]
    fn test_adaptive_add_dictionary_word() {
        let mut tokenizer = AdaptiveTokenizer::new();
        tokenizer.add_dictionary_word("浜哄伐鏅鸿兘");
        let tokens = tokenizer.tokenize("浜哄伐鏅鸿兘");
        assert!(tokens.contains(&"浜哄伐鏅鸿兘".to_string()));
    }

    #[test]
    fn test_adaptive_auto_promote() {
        let mut tokenizer = AdaptiveTokenizer::new();
        // 鍙嶅鍠傚叆 "浜哄伐鏅鸿兘"锛岃 "浜哄伐" 鍜?"鏅鸿兘" 鐨勫叡鐜拌鏁拌冻澶熼珮
        for _ in 0..20 {
            tokenizer.feed_text("浜哄伐鏅鸿兘姝ｅ湪鏀瑰彉涓栫晫");
        }
        tokenizer.promote_to_dictionary(5);
        let tokens = tokenizer.tokenize("浜哄伐鏅鸿兘");
        eprintln!("auto-promote tokens: {:?}", tokens);
        // 鎻愬崌鍚庡簲璇ヨ兘鍖归厤鍒拌嚦灏戜竴涓簩鍏冪粍
        assert!(tokens.iter().any(|t| t.len() >= 2));
    }

    // -------- 鏈€闀垮尮閰?vs 璐績 --------

    #[test]
    fn test_longest_match_greedy() {
        let mut tokenizer = AdaptiveTokenizer::new();
        tokenizer.add_dictionary_word("浜哄伐");
        tokenizer.add_dictionary_word("浜哄伐鏅鸿兘");
        let tokens = tokenizer.tokenize("浜哄伐鏅鸿兘");
        // 鏈€闀垮尮閰嶅簲浼樺厛杈撳嚭 "浜哄伐鏅鸿兘"
        assert!(tokens.contains(&"浜哄伐鏅鸿兘".to_string()));
    }

    // -------- 娣峰悎 CJK+English --------

    #[test]
    fn test_adaptive_mixed_cjk_english() {
        let mut tokenizer = AdaptiveTokenizer::new();
        let tokens = tokenizer.tokenize("Hello涓栫晫test浣犲ソ");
        eprintln!("mixed adaptive tokens: {:?}", tokens);
        assert!(tokens.contains(&"hello".to_string()));
        assert!(tokens.contains(&"test".to_string()));
    }

    // -------- 绌哄瓧绗︿覆鍜岃竟鐣?--------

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

    // -------- 鍘熸湁娴嬭瘯鐢ㄤ緥锛堝繀椤诲叏閮ㄩ€氳繃锛?--------

    #[test]
    fn test_tokenize_english() {
        let tokens = tokenize("Hello, World! This is a test.");
        assert_eq!(tokens, vec!["hello", "world", "this", "is", "a", "test"]);
    }

    #[test]
    fn test_tokenize_chinese_pure() {
        let tokens = tokenize("浜哄伐鏅鸿兘");
        eprintln!("chinese tokens: {:?}", tokens);
        assert!(tokens.len() >= 2);
        assert!(tokens.contains(&"浜哄伐".to_string()));
        assert!(tokens.contains(&"鏅鸿兘".to_string()));
    }

    #[test]
    fn test_tokenize_chinese_single() {
        let tokens = tokenize("濂?);
        assert_eq!(tokens, vec!["濂?]);
    }

    #[test]
    fn test_tokenize_chinese_two_chars() {
        let tokens = tokenize("浣犲ソ");
        assert!(tokens.contains(&"浣犲ソ".to_string()));
    }

    #[test]
    fn test_tokenize_mixed() {
        let tokens = tokenize("Hello涓栫晫test");
        eprintln!("mixed tokens: {:?}", tokens);
        assert!(tokens.contains(&"hello".to_string()));
        assert!(tokens.contains(&"test".to_string()));
    }

    #[test]
    fn test_tokenize_japanese() {
        let tokens = tokenize("鏃ユ湰瑾?);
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
        let tokens = tokenize("Rust缂栫▼璇█闈炲父蹇€?);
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
        let tokens = tokenize("浣犲ソ锛屼笘鐣岋紒杩欐槸涓€涓祴璇?);
        eprintln!("cn punct: {:?}", tokens);
        assert!(tokens.iter().all(|t| !t.contains('\u{FF0C}') && !t.contains('\u{FF01}')));
    }

    #[test]
    fn test_bm25_with_chinese() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "浜哄伐鏅鸿兘姝ｅ湪鏀瑰彉涓栫晫");
        idx.insert_doc(2, "鏈哄櫒瀛︿範鏄汉宸ユ櫤鑳界殑涓€涓垎鏀?);
        idx.insert_doc(3, "娣卞害瀛︿範鎺ㄥ姩浜哄伐鏅鸿兘鍙戝睍");
        idx.insert_doc(4, "鑷劧璇█澶勭悊鏄噸瑕佺殑鐮旂┒鏂瑰悜");
        idx.insert_doc(5, "缂栫▼璇█鐨勯€夋嫨寰堥噸瑕?);

        let results = idx.search("浜哄伐鏅鸿兘", 3);
        eprintln!("BM25 chinese results: {:?}", results);
        assert!(!results.is_empty());
        let top_ids: Vec<u64> = results.iter().map(|(id, _)| *id).collect();
        assert!(top_ids.contains(&1));
    }

    #[test]
    fn test_bm25_chinese_relevance() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "pks-db鏄竴涓祵鍏ュ紡AI鏁版嵁搴?);
        idx.insert_doc(2, "Rust缂栫▼璇█鎬ц兘浼樼");
        idx.insert_doc(3, "宓屽叆寮忔暟鎹簱閫傚悎AI Agent鍦烘櫙");
        idx.insert_doc(4, "AI Agent闇€瑕侀珮鎬ц兘瀛樺偍");

        let results = idx.search("宓屽叆寮忔暟鎹簱", 3);
        eprintln!("BM25 chinese relevance: {:?}", results);
        assert!(!results.is_empty());
        let top_id = results[0].0;
        assert!(top_id == 1 || top_id == 3);
    }

    #[test]
    fn test_bm25_chinese_long_document() {
        let mut idx = TextPostingIndex::new();
        idx.insert_doc(1, "绗竴绔狅細灏戝勾鍒濆叆姹熸箹銆備富瑙掍粠灏忔潙搴勫嚭鍙戯紝韪忎笂浜嗕慨浠欎箣璺€備粬澶╄祴寮傜锛屽緢蹇紩璧蜂簡鍚勫ぇ闂ㄦ淳鐨勬敞鎰忋€?);
        idx.insert_doc(2, "绗簩绔狅細闂ㄦ淳璇曠偧銆傚湪婵€鐑堢殑绔炰簤涓紝涓昏鍑€熻繃浜虹殑鏅烘収鍜屾瘏鍔涳紝閫氳繃浜嗛噸閲嶈€冮獙銆?);
        idx.insert_doc(3, "绗笁绔狅細闅愯棌鐨勭瀵嗐€備富瑙掑彂鐜颁簡涓€涓彜鑰佺殑娲炵┐锛岄噷闈㈣棌鐫€涓婂彜淇＋鐣欎笅鐨勫姛娉曠绫嶃€?);
        idx.insert_doc(4, "绗洓绔狅細绐佺牬鐡堕銆傜粡杩囨暟鏈堣嫤淇紝涓昏缁堜簬绐佺牬浜嗕慨鐐肩摱棰堬紝瀹炲姏澶у銆?);
        idx.insert_doc(5, "绗簲绔狅細寮烘晫鏉ヨ銆備竴涓己澶х殑鏁屼汉鍑虹幇浜嗭紝涓昏蹇呴』鍏ㄥ姏浠ヨ荡鎵嶈兘淇濇姢韬竟鐨勪汉銆?);

        let results = idx.search("涓昏淇偧绐佺牬", 3);
        eprintln!("novel search results: {:?}", results);
        assert!(!results.is_empty());
    }
}
