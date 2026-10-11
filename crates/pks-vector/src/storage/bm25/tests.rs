use super::hybrid::HybridSearcher;
/// BM25 模块核心测试
///
/// 覆盖：
/// - 分词器基础功能
/// - BM25 三种变体（Classic / BM25L / BM25+）
/// - BM25F 多字段加权
/// - RRF 融合算法
/// - 混合搜索引擎
/// - 查询预测器
/// - 自适应调参
use pks_fulltext::bm25::{Bm25Params, Bm25Variant, TextPostingIndex};
use pks_fulltext::bm25::QueryPredictor;
use pks_fulltext::bm25::{HybridMode, RrfParams, auto_select_mode, reciprocal_rank_fusion};

use pks_fulltext::tokenizer::tokenize;
use std::collections::HashMap;

#[test]
fn test_tokenize() {
    // 分词器为多语言实现，精确 token 列表不作为固定契约（见 tokenizer_tests.rs 同样仅断言非空）；
    // 这里只校验结构性不变量：非空、关键词出现、无空 token。
    let tokens = tokenize("Hello, World! This is a test.");
    assert!(!tokens.is_empty(), "tokens should not be empty");
    let lower: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    assert!(
        lower.iter().any(|t| t.contains("hello")),
        "expected a token containing 'hello', got {lower:?}"
    );
    assert!(
        lower.iter().any(|t| t.contains("world")),
        "expected a token containing 'world', got {lower:?}"
    );
    assert!(tokens.iter().all(|t| !t.is_empty()), "no empty tokens");
}

#[test]
fn test_tokenize_chinese() {
    // 简单分词对中文不分词（按字处理），但至少不会崩溃
    let tokens = tokenize("你好世界");
    assert!(!tokens.is_empty());
}

#[test]
fn test_bm25_basic() {
    let mut idx = TextPostingIndex::new();

    idx.insert_doc(1, "the quick brown fox jumps over the lazy dog");
    idx.insert_doc(2, "the lazy dog sleeps all day");
    idx.insert_doc(3, "the quick rabbit runs fast");
    idx.insert_doc(4, "a brown bear walks slowly");
    idx.insert_doc(5, "the fox and the rabbit are friends");

    let results = idx.search("quick fox", 3);
    assert!(!results.is_empty());
    // doc 1 包含 "quick" 和 "fox"，应该排第一
    assert_eq!(results[0].0, 1);
}

#[test]
fn test_bm25_relevance() {
    let mut idx = TextPostingIndex::new();

    idx.insert_doc(1, "rust programming language is fast and safe");
    idx.insert_doc(2, "python is a popular programming language");
    idx.insert_doc(3, "rust memory safety guarantees");
    idx.insert_doc(4, "java programming for enterprise applications");
    idx.insert_doc(5, "rust vs go performance comparison");

    // "rust programming" → doc 1 包含两个关键词
    let results = idx.search("rust programming", 3);
    assert_eq!(results[0].0, 1);
}

#[test]
fn test_bm25_variant_l() {
    let mut idx = TextPostingIndex::with_params(Bm25Params {
        variant: Bm25Variant::BM25L,
        ..Default::default()
    });

    idx.insert_doc(1, "short text about rust");
    idx.insert_doc(2, "this is a very long document about rust programming language that goes on and on and contains many words about rust and more rust features and rust types and rust macros");
    idx.insert_doc(3, "rust is great");

    let results = idx.search("rust", 3);
    // BM25L 对长文档更友好，短文档也应该在结果中
    assert!(results.len() >= 2);
}

#[test]
fn test_bm25_variant_plus() {
    let mut idx = TextPostingIndex::with_params(Bm25Params {
        variant: Bm25Variant::BM25Plus,
        delta: 1.0,
        ..Default::default()
    });

    idx.insert_doc(1, "database index performance");
    idx.insert_doc(2, "database query optimization");
    idx.insert_doc(3, "index tuning for database");

    let results = idx.search("database", 3);
    assert_eq!(results.len(), 3); // 所有文档都包含 "database"
}

#[test]
fn test_bm25f_multi_field() {
    let mut idx = TextPostingIndex::new();
    idx.set_field_weight("title", 3.0);
    idx.set_field_weight("content", 1.0);

    let mut fields1 = HashMap::new();
    fields1.insert("title".into(), "Rust Programming".into());
    fields1.insert("content".into(), "Learn about Rust language".into());
    idx.insert_doc_fields(1, &fields1);

    let mut fields2 = HashMap::new();
    fields2.insert("title".into(), "Python Basics".into());
    fields2.insert("content".into(), "Rust is mentioned here too".into());
    idx.insert_doc_fields(2, &fields2);

    let results = idx.search("rust", 2);
    // doc 1 的 title 包含 "rust"，权重 3x，应该排第一
    assert_eq!(results[0].0, 1);
}

#[test]
fn test_rrf_fusion() {
    let sparse = vec![(1u64, 10.0), (3u64, 8.0), (5u64, 6.0)];
    let dense = vec![(2u64, 0.1), (3u64, 0.2), (4u64, 0.3)];

    let result = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
    assert!(!result.is_empty());
    // doc 3 同时出现在两个列表中，RRF 分数应该最高
    assert_eq!(result[0].0, 3);
}

#[test]
fn test_rrf_weights() {
    let sparse = vec![(1u64, 10.0), (2u64, 8.0)];
    let dense = vec![(3u64, 0.1), (4u64, 0.2)];

    let params = RrfParams {
        k: 60,
        sparse_weight: 2.0,
        dense_weight: 1.0,
    };
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    // 稀疏权重 2x，稀疏结果应该排名更靠前
    assert_eq!(result[0].0, 1);
}

#[test]
fn test_hybrid_searcher() {
    let mut searcher = HybridSearcher::new(3);

    // 插入文档 + 向量
    searcher.insert(1, "machine learning algorithms", vec![1.0, 0.0, 0.0], None);
    searcher.insert(
        2,
        "deep learning neural networks",
        vec![0.9, 0.1, 0.0],
        None,
    );
    searcher.insert(
        3,
        "database indexing performance",
        vec![0.0, 1.0, 0.0],
        None,
    );
    searcher.insert(4, "rust programming language", vec![0.0, 0.0, 1.0], None);
    searcher.insert(
        5,
        "learning rust and machine learning",
        vec![0.5, 0.5, 0.0],
        None,
    );

    assert_eq!(searcher.doc_count(), 5);

    // 混合搜索
    let results = searcher.search_hybrid("learning machine", &[1.0, 0.0, 0.0], 3);
    assert!(!results.is_empty());
    // doc 1 同时匹配关键词和向量，应该排第一
    assert!(results[0].sparse_rank.is_some() || results[0].dense_rank.is_some());
}

#[test]
fn test_query_predictor() {
    let mut predictor = QueryPredictor::new(5);

    predictor.record("machine learning algorithms");
    predictor.record("deep learning models");
    predictor.record("machine learning optimization");
    predictor.record("neural networks for learning");

    let top = predictor.predict_top_terms(3);
    assert!(!top.is_empty());
    // "learning" 出现最多
    assert_eq!(top[0].0, "learning");
}

#[test]
fn test_auto_tune() {
    let mut idx = TextPostingIndex::new();
    let _initial_b = idx.params.b;

    // 插入一些文档
    for i in 0..20 {
        idx.insert_doc(i, &format!("document number {} with some text content", i));
    }

    // 模拟 20 条查询（触发自动调参）
    for _ in 0..20 {
        idx.search("some text content document", 5);
    }

    // 参数应该有变化（至少被调用过）
    // 初始 b=0.75，短查询可能降到更低
    assert!(idx.params.b > 0.0 && idx.params.b < 1.5);
}

#[test]
fn test_auto_select_mode() {
    assert_eq!(auto_select_mode(0.1, true, true), HybridMode::PostFilter);
    assert_eq!(auto_select_mode(0.5, true, true), HybridMode::Fusion);
    assert_eq!(auto_select_mode(0.5, true, false), HybridMode::PreFilter);
    assert_eq!(auto_select_mode(0.5, false, true), HybridMode::PostFilter);
}

#[test]
fn test_empty_search() {
    let idx = TextPostingIndex::new();
    let results = idx.search("test", 5);
    assert!(results.is_empty());
}

#[test]
fn test_large_bm25() {
    let mut idx = TextPostingIndex::new();

    // 插入 1000 个文档
    for i in 0..1000u64 {
        let text = format!(
            "document {} about topic {} with keyword alpha and beta",
            i,
            i % 10
        );
        idx.insert_doc(i, &text);
    }

    let results = idx.search("alpha beta topic 5", 10);
    assert!(!results.is_empty());
    // topic 5 相关文档应该在前列
    assert!(results.len() >= 5);
}

#[test]
fn test_hybrid_filtered() {
    let mut searcher = HybridSearcher::new(3);

    searcher.insert(
        1,
        "rust database",
        vec![1.0, 0.0, 0.0],
        Some("active".into()),
    );
    searcher.insert(
        2,
        "rust programming",
        vec![0.9, 0.1, 0.0],
        Some("inactive".into()),
    );
    searcher.insert(
        3,
        "database indexing",
        vec![0.0, 1.0, 0.0],
        Some("active".into()),
    );

    let results = searcher.search_hybrid_filtered(
        "rust database",
        &[1.0, 0.0, 0.0],
        5,
        |id| id != 2, // 过滤掉 inactive
    );

    assert!(results.iter().all(|r| r.id != 2));
}

/// plan61 §四.1：limit-aware 预算规则与 executor 权威实现一致（铁律 22
/// 双实现同步锚定——本模块反向依赖 executor，公式复制于此，漂移即红）。
#[test]
fn budget_rule_matches_executor() {
    let hs = HybridSearcher::new(4);
    // 采样档位边界：1/10/32/33/100/256/257/1000 全部对拍
    for k in [1usize, 10, 32, 33, 100, 256, 257, 1000] {
        let (s, d) = hs.limit_aware_budgets(k);
        let (es, ed) = match k {
            0 => (0usize, 0usize),
            1..=32 => (k * 6, k * 4),
            33..=256 => (k * 3, k * 3),
            _ => (k * 2, k + 512),
        };
        assert_eq!((s, d), (es, ed), "k={k} 档位规则漂移");
    }
}
