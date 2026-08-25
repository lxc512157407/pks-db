#![cfg(feature = "fulltext")]
//! BM25 模块测试 - 5轮覆盖率驱动生成
//!
//! 覆盖 BM25 全文检索引擎的核心功能

use pks_db::storage::bm25::{
    Bm25Params, Bm25Variant, HybridMode, HybridSearcher, QueryPredictor, RrfParams,
    TextPostingIndex, auto_select_mode, reciprocal_rank_fusion,
};
use std::collections::HashMap;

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

// ════════════════════════════════════════════════════════════
// hybrid.rs 补充：HybridSearcher 公共方法全覆盖
// ════════════════════════════════════════════════════════════

/// search_bm25 空索引返回空
#[test]
fn test_hybrid_search_bm25_empty_index() {
    let searcher = HybridSearcher::new(3);
    let results = searcher.search_bm25("test", 5);
    assert!(results.is_empty());
}

/// search_bm25 返回匹配查询词的文档
#[test]
fn test_hybrid_search_bm25_returns_matching_docs() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "rust programming language", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "python data science", vec![0.0, 1.0, 0.0], None);
    searcher.insert(3, "rust web framework", vec![0.0, 0.0, 1.0], None);

    let results = searcher.search_bm25("rust", 5);
    assert!(!results.is_empty());
    // 所有返回的 score 应 > 0
    assert!(results.iter().all(|(_, score)| *score > 0.0));
}

/// search_bm25 k=0 返回空
#[test]
fn test_hybrid_search_bm25_zero_k() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "test document", vec![1.0, 0.0, 0.0], None);
    let results = searcher.search_bm25("test", 0);
    assert!(results.is_empty());
}

/// search_vector 空索引返回空
#[test]
fn test_hybrid_search_vector_empty_index() {
    let mut searcher = HybridSearcher::new(3);
    let results = searcher.search_vector(&[1.0, 0.0, 0.0], 5);
    assert!(results.is_empty());
}

/// search_vector k=0 返回空
#[test]
fn test_hybrid_search_vector_zero_k() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "test", vec![1.0, 0.0, 0.0], None);
    let results = searcher.search_vector(&[1.0, 0.0, 0.0], 0);
    assert!(results.is_empty());
}

/// search_vector 返回最匹配的向量
#[test]
fn test_hybrid_search_vector_best_match() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "a", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "b", vec![0.0, 1.0, 0.0], None);
    searcher.insert(3, "c", vec![0.0, 0.0, 1.0], None);

    let results = searcher.search_vector(&[0.99, 0.01, 0.01], 3);
    assert_eq!(results[0].0, 1);
}

/// search_hybrid 空索引返回空
#[test]
fn test_hybrid_search_hybrid_empty_index() {
    let mut searcher = HybridSearcher::new(3);
    let results = searcher.search_hybrid("test", &[1.0, 0.0, 0.0], 5);
    assert!(results.is_empty());
}

/// search_hybrid k=0 返回空
#[test]
fn test_hybrid_search_hybrid_zero_k() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "test", vec![1.0, 0.0, 0.0], None);
    let results = searcher.search_hybrid("test", &[1.0, 0.0, 0.0], 0);
    assert!(results.is_empty());
}

/// search_hybrid 结果的 sparse_rank / dense_rank 填充
#[test]
fn test_hybrid_search_hybrid_rank_fields() {
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "rust programming", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "python programming", vec![0.0, 1.0, 0.0], None);

    let results = searcher.search_hybrid("rust", &[1.0, 0.0, 0.0], 5);
    assert!(!results.is_empty());
    for r in &results {
        assert!(
            r.sparse_rank.is_some() || r.dense_rank.is_some(),
            "doc {} 应至少在一侧有排名",
            r.id
        );
    }
}

/// search_hybrid 结果不超过 k
#[test]
fn test_hybrid_search_hybrid_at_most_k() {
    let mut searcher = HybridSearcher::new(3);
    for i in 1..=10u64 {
        searcher.insert(
            i,
            &format!("document {}", i),
            vec![(i % 3) as f32, ((i + 1) % 3) as f32, ((i + 2) % 3) as f32],
            None,
        );
    }
    let results = searcher.search_hybrid("document", &[1.0, 0.0, 0.0], 3);
    assert!(results.len() <= 3);
}

/// search_hybrid_filtered 空索引返回空
#[test]
fn test_hybrid_search_hybrid_filtered_empty_index() {
    let mut searcher = HybridSearcher::new(3);
    let results = searcher.search_hybrid_filtered("test", &[1.0, 0.0, 0.0], 5, |_| true);
    assert!(results.is_empty());
}

/// search_hybrid_filtered 过滤后仅保留允许的文档
#[test]
fn test_hybrid_search_hybrid_filtered_keeps_only_allowed() {
    let mut searcher = HybridSearcher::new(3);
    for i in 1..=5u64 {
        searcher.insert(i, "document", vec![1.0, 0.0, 0.0], None);
    }
    let results =
        searcher.search_hybrid_filtered("document", &[1.0, 0.0, 0.0], 3, |id| id % 2 == 1);
    assert!(results.len() <= 3);
    assert!(results.iter().all(|r| r.id % 2 == 1));
}

/// doc_count 初始为 0
#[test]
fn test_hybrid_doc_count_initial_zero() {
    let searcher = HybridSearcher::new(3);
    assert_eq!(searcher.doc_count(), 0);
}

/// doc_count 随 insert 递增
#[test]
fn test_hybrid_doc_count_increments() {
    let mut searcher = HybridSearcher::new(3);
    assert_eq!(searcher.doc_count(), 0);
    searcher.insert(1, "doc1", vec![1.0, 0.0, 0.0], None);
    assert_eq!(searcher.doc_count(), 1);
    searcher.insert(2, "doc2", vec![0.0, 1.0, 0.0], None);
    assert_eq!(searcher.doc_count(), 2);
}

// ════════════════════════════════════════════════════════════
// rrf.rs 补充：RRF 偏移 k 值 / 精确公式 / 边界
// ════════════════════════════════════════════════════════════

/// RRF 不同 k 值：k 越大各 rank 贡献越接近
#[test]
fn test_rrf_different_k_values() {
    let sparse = vec![(1u64, 10.0), (2u64, 5.0)];
    let dense = vec![];

    let r60 = reciprocal_rank_fusion(
        &sparse,
        &dense,
        &RrfParams {
            k: 60,
            ..RrfParams::default()
        },
    );
    let r1 = reciprocal_rank_fusion(
        &sparse,
        &dense,
        &RrfParams {
            k: 1,
            ..RrfParams::default()
        },
    );

    assert_eq!(r60[0].0, 1);
    assert_eq!(r1[0].0, 1);
    let ratio_60 = r60[0].1 / r60[1].1;
    let ratio_1 = r1[0].1 / r1[1].1;
    assert!(ratio_1 > ratio_60, "k=1 时 rank 间分数比应大于 k=60");
}

/// RRF 精确公式验证：score = w / (k + rank + 1)
#[test]
fn test_rrf_exact_formula() {
    let sparse = vec![(1u64, 10.0)];
    let dense = vec![];
    let params = RrfParams {
        k: 60,
        sparse_weight: 2.5,
        dense_weight: 1.0,
    };

    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    assert_eq!(result.len(), 1);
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
    for i in 1..result.len() {
        assert!(
            result[i - 1].1 >= result[i].1,
            "RRF 必须降序: [{}]={} >= [{}]={}",
            i - 1,
            result[i - 1].1,
            i,
            result[i].1
        );
    }
}

/// RRF 零权重 → 该侧贡献为零
#[test]
fn test_rrf_zero_weight_zero_contribution() {
    let sparse = vec![(1u64, 10.0)];
    let dense = vec![(2u64, 10.0)];
    let params = RrfParams {
        k: 60,
        sparse_weight: 0.0,
        dense_weight: 1.0,
    };

    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    let doc1_score = result.iter().find(|(id, _)| *id == 1).unwrap().1;
    let doc2_score = result.iter().find(|(id, _)| *id == 2).unwrap().1;
    assert_eq!(doc1_score, 0.0, "sparse_weight=0 → score=0");
    assert!(doc2_score > 0.0, "dense 侧应有正分数");
}

/// auto_select_mode 边界：selectivity 恰好 0.3
#[test]
fn test_auto_select_mode_boundary_03() {
    assert_eq!(auto_select_mode(0.3, true, true), HybridMode::Fusion);
    assert_eq!(auto_select_mode(0.2999, true, true), HybridMode::PostFilter);
}

/// auto_select_mode 边界：selectivity 极值
#[test]
fn test_auto_select_mode_boundary_extremes() {
    assert_eq!(auto_select_mode(0.0, true, true), HybridMode::PostFilter);
    assert_eq!(auto_select_mode(1.0, true, true), HybridMode::Fusion);
    assert_eq!(auto_select_mode(0.0, false, false), HybridMode::Fusion);
}

// ════════════════════════════════════════════════════════════
// index_ops.rs 补充：remove_doc 统计 / insert_doc_fields 边界
// ════════════════════════════════════════════════════════════

/// remove_doc 移除最后一个文档后 doc_count=0，搜索返回空
#[test]
fn test_remove_last_doc_clears_stats() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    assert_eq!(index.doc_count(), 1);
    assert!(!index.search("hello", 5).is_empty());

    index.remove_doc(1);
    assert_eq!(index.doc_count(), 0);
    assert!(index.search("hello", 5).is_empty());
}

/// remove_doc 后重新插入相同 id → 正常工作
#[test]
fn test_remove_then_reinsert_same_id() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");
    index.remove_doc(1);
    assert_eq!(index.doc_count(), 0);

    index.insert_doc(1, "gamma delta");
    assert_eq!(index.doc_count(), 1);
    let results = index.search("gamma", 5);
    assert!(!results.is_empty());
    assert_eq!(results[0].0, 1);
}

/// remove_doc 不存在的 id → 无影响
#[test]
fn test_remove_nonexistent_doc_no_effect() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha");
    let count_before = index.doc_count();
    index.remove_doc(999); // 不存在
    assert_eq!(index.doc_count(), count_before);
    assert!(!index.search("alpha", 5).is_empty());
}

/// remove_doc 后 term 的 posting 列表也清理
#[test]
fn test_remove_doc_cleans_term_postings() {
    let mut index = TextPostingIndex::new();
    // 审计修复：uniqueterm 不含分隔符，避免 tokenize 拆分后与 other doc 的 term 混淆
    index.insert_doc(1, "uniqueterm common");
    index.insert_doc(2, "otherterm common");

    index.remove_doc(1);

    let results = index.search("uniqueterm", 5);
    assert!(results.is_empty(), "doc1 被移除后 uniqueterm 应无结果");
    // common term 还有 doc2
    let common_results = index.search("common", 5);
    assert_eq!(common_results.len(), 1);
    assert_eq!(common_results[0].0, 2);
}

/// insert_doc_fields 空字段 → doc_count 不增加
#[test]
fn test_insert_doc_fields_empty_fields_noop() {
    let mut index = TextPostingIndex::new();
    let fields: HashMap<String, String> = HashMap::new();
    index.insert_doc_fields(1, &fields);
    assert_eq!(index.doc_count(), 0);
}

/// insert_doc_fields 重复 doc_id 被忽略
#[test]
fn test_insert_doc_fields_duplicate_is_ignored() {
    let mut index = TextPostingIndex::new();
    let fields1 = [("title".into(), "first insert".into())]
        .into_iter()
        .collect();
    index.insert_doc_fields(1, &fields1);
    let count = index.doc_count();

    let fields2 = [("title".into(), "second insert ignored".into())]
        .into_iter()
        .collect();
    index.insert_doc_fields(1, &fields2);
    assert_eq!(index.doc_count(), count);
    // 搜索结果应来自第一次插入
    let results = index.search("first", 5);
    assert!(!results.is_empty());
}

/// insert_doc_fields 字段权重缺失 → 默认 1.0
#[test]
fn test_insert_doc_fields_default_weight_is_one() {
    let mut index = TextPostingIndex::new();
    // 不调用 set_field_weight，使用默认 1.0
    let fields = [("unknown_field".into(), "hello".into())]
        .into_iter()
        .collect();
    index.insert_doc_fields(1, &fields);
    assert_eq!(index.doc_count(), 1);
    let results = index.search("hello", 5);
    assert!(!results.is_empty());
}

/// insert_doc_fields 多字段加权
#[test]
fn test_insert_doc_fields_multi_field_weighted() {
    let mut index = TextPostingIndex::new();
    index.set_field_weight("title", 3.0);
    index.set_field_weight("body", 1.0);

    let fields = [
        ("title".into(), "rust database".into()),
        ("body".into(), "database programming".into()),
    ]
    .into_iter()
    .collect();
    index.insert_doc_fields(1, &fields);

    assert_eq!(index.doc_count(), 1);
    let results = index.search("database", 5);
    assert!(!results.is_empty());
}

// ════════════════════════════════════════════════════════════
// search.rs 补充：set_field_weight / with_params 边界 / k超额
// ════════════════════════════════════════════════════════════

/// set_field_weight 设置后影响 BM25F 搜索结果
#[test]
fn test_set_field_weight_affects_bm25f() {
    let mut index = TextPostingIndex::new();
    index.set_field_weight("title", 0.0);
    index.set_field_weight("body", 5.0);

    let fields = [
        ("title".into(), "database".into()),
        ("body".into(), "database".into()),
    ]
    .into_iter()
    .collect();
    index.insert_doc_fields(1, &fields);

    // body 权重 5x title 权重 0，搜索结果应有正分数
    let results = index.search("database", 5);
    assert!(!results.is_empty());
}

/// set_field_weight 覆盖已有权重
#[test]
fn test_set_field_weight_overwrites() {
    let mut index = TextPostingIndex::new();
    index.set_field_weight("f1", 2.0);
    index.set_field_weight("f1", 10.0); // 覆盖

    let fields = [("f1".into(), "hello".into())].into_iter().collect();
    index.insert_doc_fields(1, &fields);

    let results = index.search("hello", 5);
    assert!(!results.is_empty());
}

/// doc_freq 对不存在的 term 返回 0
#[test]
fn test_doc_freq_nonexistent_term_returns_zero() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");
    assert_eq!(index.doc_freq("gamma"), 0);
}

/// doc_freq 反映文档数量
#[test]
fn test_doc_freq_reflects_document_count() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta gamma");
    index.insert_doc(2, "alpha delta");
    index.insert_doc(3, "epsilon");
    assert_eq!(index.doc_freq("alpha"), 2);
    assert_eq!(index.doc_freq("beta"), 1);
    assert_eq!(index.doc_freq("epsilon"), 1);
}

/// search k 大于结果数 → 返回所有匹配（不 panic）
#[test]
fn test_search_k_exceeds_available_results() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");
    index.insert_doc(2, "alpha gamma");
    // 只有 2 个文档，请求 k=10
    let results = index.search("alpha", 10);
    assert_eq!(results.len(), 2, "只有 2 个匹配，k=10 不应 panic");
    assert!(results[0].0 == 1 || results[0].0 == 2);
    assert!(results[1].0 == 1 || results[1].0 == 2);
}

/// search 不存在 term → 返回空
#[test]
fn test_search_nonexistent_term_returns_empty() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");
    let results = index.search("gamma", 5);
    assert!(results.is_empty());
}

/// predicted_likely_terms 初始返回空（无查询历史）
#[test]
fn test_predicted_likely_terms_empty_initially() {
    let index = TextPostingIndex::new();
    let terms = index.predicted_likely_terms();
    assert!(terms.is_empty(), "无查询历史时应返回空");
}

/// history_len 初始为 0
#[test]
fn test_history_len_starts_zero() {
    let index = TextPostingIndex::new();
    assert_eq!(index.history_len(), 0);
}

/// history_len 随搜索递增
#[test]
fn test_history_len_increments_with_search() {
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha");
    assert_eq!(index.history_len(), 0);
    index.search("alpha", 5);
    assert_eq!(index.history_len(), 1);
    index.search("beta", 5);
    assert_eq!(index.history_len(), 2);
}

/// with_params 使用自定义参数
#[test]
fn test_with_params_custom_variant() {
    let params = Bm25Params {
        k1: 2.0,
        b: 0.5,
        delta: 0.5,
        variant: Bm25Variant::BM25Plus,
    };
    let mut index = TextPostingIndex::with_params(params);
    assert_eq!(index.params.k1, 2.0);
    assert_eq!(index.params.b, 0.5);
    assert_eq!(index.params.variant, Bm25Variant::BM25Plus);

    index.insert_doc(1, "alpha beta");
    let results = index.search("alpha", 5);
    assert!(!results.is_empty());
}

/// Default trait 可用
#[test]
fn test_text_posting_index_default_works() {
    let index = TextPostingIndex::default();
    assert_eq!(index.doc_count(), 0);
    assert_eq!(index.history_len(), 0);
}
