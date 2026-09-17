use super::adaptive::AdaptiveTokenizer;
use super::aho_corasick::AhoCorasick;
use super::char_util::is_cjk;
use super::cooccurrence::CooccurrenceEngine;
use super::tokenize;
use crate::bm25::TextPostingIndex;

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

// -------- 全角字母小写归一（方案 A 2026-09-17） --------

/// 全角字母（U+FF00 区）走 CJK 分支也必须小写归一，与 latin 分支行为
/// 对齐——全文检索大小写不敏感（主流惯例：ES/Solr/FTS5 均归一）。
/// 回归来源：fulltext_tokenize_fuzz 实跑 panic，token "Ｑ8a" 含原文
/// lowercase 字符集外的 'Ｑ'（fuzz target 曾按"token ⊆ 原文小写集"断言）。
#[test]
fn test_fullwidth_letters_normalized_to_lowercase() {
    let mut tokenizer = AdaptiveTokenizer::new();
    // "Ｑ8a"：全角大写 Q + ASCII——AC 无匹配走 bigram 回退，token 不得残留大写全角
    let tokens = tokenizer.tokenize("Ｑ8a");
    for tok in &tokens {
        assert!(
            tok.chars().all(|c| !c.is_uppercase()),
            "token {tok:?} 残留大写字符（CJK 分支未小写归一）"
        );
    }
}

/// 大小写不敏感检索：全角大写与全角小写形式的文本产出相同 token 流
#[test]
fn test_fullwidth_case_insensitive_token_stream() {
    let mut tokenizer = AdaptiveTokenizer::new();
    let upper = tokenizer.tokenize("ＤＡＴＡ库");
    let lower = tokenizer.tokenize("ｄａｔａ库");
    assert_eq!(
        upper, lower,
        "全角大小写形式必须产出相同 token 流（大小写不敏感检索）"
    );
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
// 2026-09-17 断言修正（tests.rs 死文件复活时发现陈旧）：
// - english："this/is/a" 在 STOP_WORDS 中被过滤（停用词是设计行为）
// - chinese_pure："人工智能" 已入 CJK_DICTIONARY 整词，AC 最长匹配输出
//   整词单 token（test_longest_match_greedy 验证的行为）

#[test]
fn test_tokenize_english() {
    let tokens = tokenize("Hello, World! This is a test.");
    assert_eq!(tokens, vec!["hello", "world", "test"]);
}

#[test]
fn test_tokenize_chinese_pure() {
    let tokens = tokenize("人工智能");
    eprintln!("chinese tokens: {:?}", tokens);
    // 词典整词最长匹配：单 token "人工智能"
    assert!(tokens.contains(&"人工智能".to_string()));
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
    assert!(
        tokens
            .iter()
            .all(|t| !t.contains('\u{FF0C}') && !t.contains('\u{FF01}'))
    );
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
    idx.insert_doc(
        1,
        "第一章：少年初入江湖。主角从小村庄出发，踏上了修仙之路。他天赋异禀，很快引起了各大门派的注意。",
    );
    idx.insert_doc(
        2,
        "第二章：门派试炼。在激烈的竞争中，主角凭借过人的智慧和毅力，通过了重重考验。",
    );
    idx.insert_doc(
        3,
        "第三章：隐藏的秘密。主角发现了一个古老的洞穴，里面藏着上古修士留下的功法秘籍。",
    );
    idx.insert_doc(
        4,
        "第四章：突破瓶颈。经过数月苦修，主角终于突破了修炼瓶颈，实力大增。",
    );
    idx.insert_doc(
        5,
        "第五章：强敌来袭。一个强大的敌人出现了，主角必须全力以赴才能保护身边的人。",
    );

    let results = idx.search("主角修炼突破", 3);
    eprintln!("novel search results: {:?}", results);
    assert!(!results.is_empty());
}
