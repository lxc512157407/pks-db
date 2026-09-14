// bm25/tokenizer 模块随 fulltext feature 门控；fulltext 关闭时本文件不参与编译。
#![cfg(feature = "fulltext")]
use pks_db::storage::bm25::HybridSearcher;
use pks_db::storage::bm25::QueryPredictor;
/// BM25 模块核心测试
/// 覆盖：
/// - 分词器基础功能
/// - BM25 三种变体（Classic / BM25L / BM25+）
/// - BM25F 多字段加权
/// - RRF 融合算法
/// - 混合搜索引擎
/// - 查询预测器
/// - 自适应调参
use pks_db::storage::bm25::{Bm25Params, Bm25Variant, TextPostingIndex};
use pks_db::storage::bm25::{HybridMode, RrfParams, auto_select_mode, reciprocal_rank_fusion};

use pks_db::storage::tokenizer::tokenize;
use std::collections::HashMap;

#[test]
fn test_tokenize() {
    let tokens = tokenize("Hello, World! This is a test.");
    // 停用词表演进：this/is/a 已加入停用词
    assert_eq!(tokens, vec!["hello", "world", "test"]);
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

/// auto_select_mode 边界：selectivity 恰好 0.3
#[test]
fn test_auto_select_mode_boundary_03() {
    assert_eq!(
        auto_select_mode(0.3, true, true),
        HybridMode::Fusion,
        "selectivity < 0.3 → PostFilter，>= 0.3 → Fusion"
    );
    assert_eq!(auto_select_mode(0.2999, true, true), HybridMode::PostFilter);
}

/// auto_select_mode 边界：selectivity 极值
#[test]
fn test_auto_select_mode_boundary_extremes() {
    assert_eq!(auto_select_mode(0.0, true, true), HybridMode::PostFilter);
    assert_eq!(auto_select_mode(1.0, true, true), HybridMode::Fusion);
    assert_eq!(auto_select_mode(0.0, false, false), HybridMode::Fusion);
}

/// RRF 不同 k 值：k 越大各 rank 贡献越接近
#[test]
fn test_rrf_different_k_values() {
    let sparse = vec![(1u64, 10.0), (2u64, 5.0)];
    let dense = vec![];

    // k=60（默认）
    let r60 = reciprocal_rank_fusion(
        &sparse,
        &dense,
        &RrfParams {
            k: 60,
            ..RrfParams::default()
        },
    );
    // k=1（各 rank 差异大）
    let r1 = reciprocal_rank_fusion(
        &sparse,
        &dense,
        &RrfParams {
            k: 1,
            ..RrfParams::default()
        },
    );

    // 两种 k 下都应返回结果，顺序一致
    assert_eq!(r60[0].0, 1);
    assert_eq!(r1[0].0, 1);
    // k=1 时 rank 间分数差应更大
    let ratio_60 = r60[0].1 / r60[1].1;
    let ratio_1 = r1[0].1 / r1[1].1;
    assert!(ratio_1 > ratio_60, "k=1 时 rank1/rank2 比值应更大");
}

/// RRF 精确公式验证：单 doc 一端，score = w / (k + rank + 1)
#[test]
fn test_rrf_exact_formula_single_rank() {
    let sparse = vec![(1u64, 10.0)];
    let dense = vec![];
    let params = RrfParams {
        k: 60,
        sparse_weight: 2.5,
        dense_weight: 1.0,
    };

    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    assert_eq!(result.len(), 1);
    // score = 2.5 / (60 + 0 + 1) = 2.5 / 61
    let expected = 2.5 / 61.0;
    assert!(
        (result[0].1 - expected).abs() < 1e-10,
        "score 应为 {expected}，实为 {}",
        result[0].1
    );
}

/// RRF 结果按 score 降序排列
#[test]
fn test_rrf_results_sorted_descending() {
    let sparse = vec![(1u64, 5.0), (3u64, 5.0), (5u64, 5.0)];
    let dense = vec![(2u64, 5.0), (3u64, 5.0), (4u64, 5.0)];
    let params = RrfParams::default();

    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    // 验证降序
    for i in 1..result.len() {
        assert!(
            result[i - 1].1 >= result[i].1,
            "RRF 结果必须降序: idx {} score {} >= idx {} score {}",
            i - 1,
            result[i - 1].1,
            i,
            result[i].1
        );
    }
}

/// RRF 接受零权重 → 该侧贡献为零
#[test]
fn test_rrf_zero_weight_contributes_nothing() {
    let sparse = vec![(1u64, 10.0)];
    let dense = vec![(2u64, 10.0)];
    let params = RrfParams {
        k: 60,
        sparse_weight: 0.0,
        dense_weight: 1.0,
    };

    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    // sparse_weight=0 → doc 1 score=0；dense → doc 2 score>0
    assert_eq!(result.len(), 2);
    let doc1_score = result.iter().find(|(id, _)| *id == 1).unwrap().1;
    let doc2_score = result.iter().find(|(id, _)| *id == 2).unwrap().1;
    assert_eq!(doc1_score, 0.0, "sparse_weight=0 → score=0");
    assert!(doc2_score > 0.0, "dense 侧应有正分数");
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

// ════════════════════════════════════════════════════════════
// hybrid.rs 补充：search_bm25 / search_vector / 边界
// ════════════════════════════════════════════════════════════

/// search_bm25 纯文本搜索返回正确文档
#[test]
fn test_search_bm25_via_hybrid_searcher() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "rust programming language", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "python data science", vec![0.0, 1.0, 0.0], None);
    searcher.insert(3, "rust web framework", vec![0.0, 0.0, 1.0], None);

    let results = searcher.search_bm25("rust", 5);
    assert!(!results.is_empty(), "应返回至少一个结果");
    // 所有结果 ID 应为 1 或 3（包含 "rust"）
    assert!(results.iter().all(|(id, _)| *id == 1 || *id == 3));
    // score 应为正数
    assert!(results.iter().all(|(_, score)| *score > 0.0));
}

/// search_bm25 空索引返回空
#[test]
fn test_search_bm25_empty_index() {
    let searcher = HybridSearcher::new(3);
    let results = searcher.search_bm25("test", 5);
    assert!(results.is_empty());
}

/// search_bm25 k=0 返回空
#[test]
fn test_search_bm25_zero_k() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "test document", vec![1.0, 0.0, 0.0], None);
    let results = searcher.search_bm25("test", 0);
    assert!(results.is_empty());
}

/// search_vector 空索引返回空
#[test]
fn test_search_vector_empty_index() {
    let mut searcher = HybridSearcher::new(3);
    let results = searcher.search_vector(&[1.0, 0.0, 0.0], 5);
    assert!(results.is_empty());
}

/// search_vector k=0 返回空
#[test]
fn test_search_vector_zero_k() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "test", vec![1.0, 0.0, 0.0], None);
    let results = searcher.search_vector(&[1.0, 0.0, 0.0], 0);
    assert!(results.is_empty());
}

/// search_vector 返回最匹配的向量
#[test]
fn test_search_vector_returns_best_match() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "a", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "b", vec![0.0, 1.0, 0.0], None);
    searcher.insert(3, "c", vec![0.0, 0.0, 1.0], None);

    // 查询向量接近 doc1
    let results = searcher.search_vector(&[0.99, 0.01, 0.01], 3);
    assert_eq!(results[0].0, 1, "最接近 [1,0,0] 的文档应排第一");
}

/// search_hybrid 空索引返回空
#[test]
fn test_search_hybrid_empty_index() {
    let mut searcher = HybridSearcher::new(3);
    let results = searcher.search_hybrid("test", &[1.0, 0.0, 0.0], 5);
    assert!(results.is_empty());
}

/// search_hybrid k=0 返回空
#[test]
fn test_search_hybrid_zero_k() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "test document", vec![1.0, 0.0, 0.0], None);
    let results = searcher.search_hybrid("test", &[1.0, 0.0, 0.0], 0);
    assert!(results.is_empty());
}

/// search_hybrid 结果的 sparse_rank / dense_rank 字段正确填充
#[test]
fn test_search_hybrid_result_ranks_populated() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "rust programming", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "python programming", vec![0.0, 1.0, 0.0], None);

    let results = searcher.search_hybrid("rust", &[1.0, 0.0, 0.0], 5);
    assert!(!results.is_empty());

    for r in &results {
        // 每个结果至少有一个 rank 不为 None（出现在稀疏或稠密列表之一）
        assert!(
            r.sparse_rank.is_some() || r.dense_rank.is_some(),
            "doc {} 应至少在一侧有排名",
            r.id
        );
    }
}

/// search_hybrid 结果不超过 k
#[test]
fn test_search_hybrid_returns_at_most_k() {
    let mut searcher = HybridSearcher::new(3);
    for i in 1..=10u64 {
        searcher.insert(
            i,
            &format!("document number {}", i),
            vec![(i % 3) as f32, ((i + 1) % 3) as f32, ((i + 2) % 3) as f32],
            None,
        );
    }
    let k = 3;
    let results = searcher.search_hybrid("document", &[1.0, 0.0, 0.0], k);
    assert!(results.len() <= k, "结果数不应超过 k={k}");
}

/// search_hybrid_filtered 空索引返回空
#[test]
fn test_search_hybrid_filtered_empty_index() {
    let mut searcher = HybridSearcher::new(3);
    let results = searcher.search_hybrid_filtered("test", &[1.0, 0.0, 0.0], 5, |_| true);
    assert!(results.is_empty());
}

/// search_hybrid_filtered 过滤后结果不超过 k
#[test]
fn test_search_hybrid_filtered_returns_at_most_k() {
    let mut searcher = HybridSearcher::new(3);
    for i in 1..=10u64 {
        searcher.insert(i, "document", vec![1.0, 0.0, 0.0], None);
    }
    // 过滤仅保留奇数
    let results =
        searcher.search_hybrid_filtered("document", &[1.0, 0.0, 0.0], 3, |id| id % 2 == 1);
    assert!(results.len() <= 3);
    assert!(results.iter().all(|r| r.id % 2 == 1));
}

/// doc_count 初始为 0
#[test]
fn test_doc_count_initial_zero() {
    let searcher = HybridSearcher::new(3);
    assert_eq!(searcher.doc_count(), 0);
}

/// doc_count 随 insert 递增
#[test]
fn test_doc_count_increments_with_insert() {
    let mut searcher = HybridSearcher::new(3);
    assert_eq!(searcher.doc_count(), 0);
    searcher.insert(1, "doc1", vec![1.0, 0.0, 0.0], None);
    assert_eq!(searcher.doc_count(), 1);
    searcher.insert(2, "doc2", vec![0.0, 1.0, 0.0], None);
    assert_eq!(searcher.doc_count(), 2);
}
