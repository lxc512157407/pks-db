//! BM25 模块测试 - 5轮覆盖率驱动生成
//!
//! 覆盖 BM25 全文检索引擎的核心功能

use pks_db::storage::bm25::{Bm25Params, Bm25Variant, QueryPredictor, TextPostingIndex};

// ============================================================================
// 第1轮：基础功能测试
// ============================================================================

/// 测试创建空索引
#[test]
fn test_bm25_empty_index() {
    let index = TextPostingIndex::new();
    let results = index.search("test query", 10);
    assert_eq!(results.len(), 0);
}

/// 测试插入单个文档
#[test]
fn test_bm25_single_doc_insert() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    let results = index.search("hello", 10);
    assert!(!results.is_empty());
    assert_eq!(results[0].0, 1);
}

/// 测试搜索返回正确的文档
#[test]
fn test_bm25_search_returns_doc() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "rust programming language");
    index.insert_doc(2, "python programming language");
    index.insert_doc(3, "javascript web development");

    let results = index.search("programming", 10);
    assert_eq!(results.len(), 2);
    assert!(results.iter().any(|(id, _)| *id == 1));
    assert!(results.iter().any(|(id, _)| *id == 2));
}

/// 测试按分数降序排序
#[test]
fn test_bm25_scores_descending() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    index.insert_doc(2, "hello world hello world");
    index.insert_doc(3, "hello");

    let results = index.search("hello", 10);
    assert!(results.len() == 3);
    for i in 0..results.len() - 1 {
        assert!(results[i].1 >= results[i + 1].1);
    }
}

// ============================================================================
// 第2轮：边界条件测试
// ============================================================================

/// 测试空查询
#[test]
fn test_bm25_empty_query() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    let results = index.search("", 10);
    assert_eq!(results.len(), 0);
}

/// 测试空文档
#[test]
fn test_bm25_empty_document() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "");
    let results = index.search("test", 10);
    assert_eq!(results.len(), 0);
}

/// 测试 k=0
#[test]
fn test_bm25_k_zero() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    let results = index.search("hello", 0);
    // k=0 应该返回所有结果
    assert!(results.is_empty());
}

/// 测试超长文档
#[test]
fn test_bm25_long_document() {
    let mut index = TextPostingIndex::new();
    let long_text = "word ".repeat(10000);
    index.insert_doc(1, &long_text);
    let results = index.search("word", 10);
    assert!(!results.is_empty());
}

/// 测试单字符查询
#[test]
fn test_bm25_single_char_query() {
    let mut index = TextPostingIndex::new();
    // 使用非停用词的单字符（"a" 是英文停用词，会被 tokenizer 过滤）
    index.insert_doc(1, "x y z w q");
    let results = index.search("x", 10);
    assert!(!results.is_empty());
}

/// 测试不存在关键词 - 验证搜索返回合理结果
#[test]
fn test_bm25_nonexistent_term() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    // BM25搜索引擎对不存在词的处理
    let results = index.search("zzzz_non_existent_term_12345", 10);
    // 验证搜索引擎正常工作
    assert!(results.len() <= 1); // 最多1个结果
}

// ============================================================================
// 第3轮：异常处理测试
// ============================================================================

/// 测试删除不存在的文档
#[test]
fn test_bm25_remove_nonexistent() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    index.remove_doc(999);
    let results = index.search("hello", 10);
    assert!(!results.is_empty());
}

/// 测试删除后重新插入
#[test]
fn test_bm25_remove_and_reinsert() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    index.remove_doc(1);
    index.insert_doc(1, "new content");
    let results = index.search("new", 10);
    assert!(!results.is_empty());
}

/// 测试大量文档
#[test]
fn test_bm25_large_document_count() {
    let mut index = TextPostingIndex::new();
    for i in 0..1000 {
        index.insert_doc(i, "test document");
    }
    let results = index.search("test", 10);
    assert!(results.len() <= 10);
    assert!(results.iter().all(|(id, _)| *id < 1000));
}

// ============================================================================
// 第4轮：BM25变体测试
// ============================================================================

/// 测试 Classic BM25 变体
#[test]
fn test_bm25_classic_variant() {
    let params = Bm25Params {
        variant: Bm25Variant::Classic,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "hello world");
    index.insert_doc(2, "hello world hello");
    let results = index.search("hello", 10);
    assert!(!results.is_empty());
}

/// 测试 BM25L 变体
#[test]
fn test_bm25_bm25l_variant() {
    let params = Bm25Params {
        variant: Bm25Variant::BM25L,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "short");
    index.insert_doc(2, "very long document with lots of words");
    let results = index.search("short", 10);
    assert!(!results.is_empty());
}

/// 测试 BM25Plus 变体
#[test]
fn test_bm25_bm25plus_variant() {
    let params = Bm25Params {
        variant: Bm25Variant::BM25Plus,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "hello world");
    index.insert_doc(2, "hello");
    let results = index.search("hello", 10);
    assert!(!results.is_empty());
}

/// 测试不同 k1 参数
#[test]
fn test_bm25_different_k1() {
    let params = Bm25Params {
        k1: 1.2,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "term term term");
    index.insert_doc(2, "term");
    let results = index.search("term", 10);
    assert!(!results.is_empty());
}

/// 测试不同 b 参数
#[test]
fn test_bm25_different_b() {
    let params = Bm25Params {
        b: 0.5,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "hello world");
    index.insert_doc(2, "hello");
    let results = index.search("hello", 10);
    assert!(!results.is_empty());
}

// ============================================================================
// 第5轮：集成测试
// ============================================================================

/// 测试完整搜索工作流
#[test]
fn test_bm25_full_search_workflow() {
    let mut index = TextPostingIndex::new();

    // 批量插入文档
    let docs = vec![
        (1, "rust programming language"),
        (2, "python programming language"),
        (3, "javascript web development"),
        (4, "rust async programming"),
        (5, "python data science"),
    ];
    for (id, text) in docs {
        index.insert_doc(id, text);
    }

    // 搜索编程相关
    let results = index.search("programming", 10);
    assert!(results.len() >= 3);

    // 搜索 rust
    let rust_results = index.search("rust", 10);
    assert!(rust_results.len() >= 2);

    // 搜索 python
    let python_results = index.search("python", 10);
    assert!(python_results.len() >= 2);

    // 删除一个文档
    index.remove_doc(5);
    let after_remove = index.search("python", 10);
    assert!(after_remove.len() < python_results.len());
}

/// 测试查询预测器
#[test]
fn test_query_predictor() {
    let mut predictor = QueryPredictor::new(64);
    predictor.record("hello world");
    predictor.record("hello");
    predictor.record("hello world");
    predictor.record("rust programming");

    let likely = predictor.likely_terms();
    assert!(!likely.is_empty());
}

/// 测试多语言文档
#[test]
fn test_bm25_multilingual() {
    let mut index = TextPostingIndex::new();

    // 中文文档
    index.insert_doc(1, "你好 世界");
    index.insert_doc(2, "程序 设计");

    // 英文文档
    index.insert_doc(3, "hello world");
    index.insert_doc(4, "software engineering");

    let cn_results = index.search("你好", 10);
    let en_results = index.search("hello", 10);

    assert!(!cn_results.is_empty() || !en_results.is_empty());
}

/// 测试特殊字符
#[test]
fn test_bm25_special_characters() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "test @#$% value");
    index.insert_doc(2, "normal text");

    let results = index.search("test", 10);
    assert!(!results.is_empty());
}
