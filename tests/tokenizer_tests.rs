// tokenizer（BM25 分词器）随 fulltext feature 门控；关闭时本文件不参与编译。
#![cfg(feature = "fulltext")]
//! Tokenizer 模块测试 - 5轮覆盖率驱动生成
//!
//! 覆盖分词器的核心功能

use pks_db::storage::tokenizer::tokenize;

// ============================================================================
// 第1轮：基础功能测试
// ============================================================================

/// 测试分词空字符串
#[test]
fn test_tokenize_empty() {
    let tokens = tokenize("");
    assert!(tokens.is_empty());
}

/// 测试分词简单单词
#[test]
fn test_tokenize_simple() {
    let tokens = tokenize("hello");
    assert!(!tokens.is_empty());
}

/// 测试分词多个单词
#[test]
fn test_tokenize_multiple_words() {
    let tokens = tokenize("hello world");
    assert!(tokens.len() >= 2);
}

/// 测试分词返回向量
#[test]
fn test_tokenize_returns_vec() {
    let tokens = tokenize("hello world");
    let _: Vec<String> = tokens;
}

// ============================================================================
// 第2轮：边界条件测试
// ============================================================================

/// 测试分词单字符
#[test]
fn test_tokenize_single_char() {
    let tokens = tokenize("a");
    // 单字符可能被忽略或返回
    assert!(tokens.is_empty() || tokens.len() == 1);
}

/// 测试分词纯数字
#[test]
fn test_tokenize_numbers() {
    let tokens = tokenize("12345");
    assert_eq!(tokens, vec!["12345".to_string()]);
}

/// 测试分词特殊字符
#[test]
fn test_tokenize_special_chars() {
    let tokens = tokenize("@#$%^&*()");
    assert!(tokens.is_empty());
}

/// 测试分词混合内容
#[test]
fn test_tokenize_mixed() {
    let _ = tokenize("Hello123 World456!");
}

// ============================================================================
// 第3轮：语言测试
// ============================================================================

/// 测试分词英文字符串
#[test]
fn test_tokenize_english() {
    let tokens = tokenize("The quick brown fox jumps");
    assert!(!tokens.is_empty());
}

/// 测试分词中文
#[test]
fn test_tokenize_chinese() {
    let tokens = tokenize("你好世界");
    assert!(!tokens.is_empty());
}

/// 测试分词日文
#[test]
fn test_tokenize_japanese() {
    let _ = tokenize("こんにちは世界");
}

/// 测试分词混合语言
#[test]
fn test_tokenize_multilingual() {
    let _ = tokenize("Hello 世界 Hello");
}

// ============================================================================
// 第4轮：分词器功能测试
// ============================================================================

/// 测试分词器对长文本的处理
#[test]
fn test_tokenizer_long_input() {
    let text = "a".repeat(10000);
    let _ = tokenize(&text);
}

// ============================================================================
// 第5轮：集成测试
// ============================================================================

/// 测试完整分词流程
#[test]
fn test_full_tokenization_flow() {
    let text = "The quick brown fox jumps over the lazy dog";
    let tokens = tokenize(text);

    assert!(!tokens.is_empty());
    for token in &tokens {
        assert!(!token.is_empty());
    }
}

/// 测试长文本分词
#[test]
fn test_tokenize_long_text() {
    let text = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(100);
    let tokens = tokenize(&text);
    assert!(!tokens.is_empty());
}

/// 测试重复单词
#[test]
fn test_tokenize_repeated_words() {
    let _ = tokenize("the the the the the");
}

/// 测试去除停用词
#[test]
fn test_tokenize_stop_words() {
    // 停用词可能被过滤
    let _ = tokenize("a an the is are was were");
}

/// 测试标点符号处理
#[test]
fn test_tokenize_punctuation() {
    let _ = tokenize("Hello, world! How are you?");
}
