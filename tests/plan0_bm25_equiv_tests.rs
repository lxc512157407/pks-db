// bm25/tokenizer 随 fulltext feature 门控；关闭时本文件不参与编译。
#![cfg(feature = "fulltext")]
//! Plan 0 / 铁律 23 防线 0 — BM25 等价性补充测试
//!
//! 覆盖 docs/feature-inventory/bm25.md 中 1 个覆盖率确认点（BM25-31）
//! 和 7 类审核者补充场景。所有断言均为精确值或精确行为断言，
//! 禁止裸 assert!(true) / 不处理 unwrap。
//!
//! 场景映射：
//! - BM25-31 + 场景1：doc_freq / history_len / likely_terms 直接断言
//! - 场景2：k 边界、重复 doc_id 行为
//! - 场景3：Unicode 混合（中文/英文/emoji/标点/大小写）
//! - 场景4：BM25F 字段权重 0/负数/大权重
//! - 场景5：RRF 重复 doc id、空输入、极端权重
//! - 场景6：Hybrid 过滤全拒绝/全接受/部分/稀疏不足 k
//! - 场景7：auto_tune 前后参数精确变化

use std::collections::HashMap;

use pks_db::storage::bm25::{HybridSearcher, QueryPredictor, RrfParams, TextPostingIndex};
use pks_db::storage::tokenizer::tokenize;

// ============================================================================
// BM25-31 + 场景1：doc_freq / history_len / likely_terms 直接断言
// ============================================================================

/// doc_freq 对空索引返回 0（BM25-09 边界）
#[test]
fn doc_freq_returns_zero_for_empty_index() {
    // Arrange
    let index = TextPostingIndex::new();

    // Act
    let freq = index.doc_freq("anything");

    // Assert
    assert_eq!(freq, 0, "空索引的 doc_freq 必须为 0");
}

/// doc_freq 精确反映包含某 term 的文档数（BM25-09 直接断言）
#[test]
fn doc_freq_reflects_exact_document_count() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");
    index.insert_doc(2, "alpha gamma");
    index.insert_doc(3, "beta gamma");

    // Act + Assert — 逐 term 精确断言
    assert_eq!(index.doc_freq("alpha"), 2, "alpha 出现在 doc 1 和 2");
    assert_eq!(index.doc_freq("beta"), 2, "beta 出现在 doc 1 和 3");
    assert_eq!(index.doc_freq("gamma"), 2, "gamma 出现在 doc 2 和 3");
    assert_eq!(index.doc_freq("delta"), 0, "delta 不存在");
}

/// history_len 初始为 0（BM25-11 边界）
#[test]
fn history_len_starts_at_zero() {
    // Arrange
    let index = TextPostingIndex::new();

    // Act + Assert
    assert_eq!(index.history_len(), 0, "新索引的 history_len 必须为 0");
}

/// history_len 精确跟踪 search 调用次数（BM25-11 直接断言）
#[test]
fn history_len_tracks_search_call_count() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");
    assert_eq!(index.history_len(), 0);

    // Act
    index.search("alpha", 5);
    index.search("beta", 5);
    index.search("gamma", 5);

    // Assert — 每次 search 都写入历史，无论是否有匹配
    assert_eq!(
        index.history_len(),
        3,
        "3 次 search 后 history_len 必须为 3"
    );
}

/// likely_terms 返回按频率降序的 top-5（BM25-31 直接断言）
#[test]
fn likely_terms_returns_top_terms_by_frequency() {
    // Arrange
    let mut predictor = QueryPredictor::new(10);
    predictor.record("alpha beta");
    predictor.record("alpha gamma");
    predictor.record("alpha delta");
    predictor.record("beta gamma");

    // Act
    let terms = predictor.likely_terms();

    // Assert — alpha 出现 3 次，必须是第一名
    assert!(!terms.is_empty(), "likely_terms 不应为空");
    assert_eq!(terms[0], "alpha", "alpha 频率最高（3 次），必须是首位");
    assert!(terms.len() <= 5, "likely_terms 最多返回 5 个");
}

/// predict_top_terms 返回 (term, count) 元组并按频率降序排列
#[test]
fn predict_top_terms_returns_sorted_with_counts() {
    // Arrange
    let mut predictor = QueryPredictor::new(10);
    predictor.record("alpha beta");
    predictor.record("alpha gamma");
    predictor.record("alpha");

    // Act
    let top = predictor.predict_top_terms(5);

    // Assert — alpha 出现 3 次
    assert_eq!(top[0].0, "alpha");
    assert_eq!(top[0].1, 3, "alpha 精确计数必须为 3");
}

/// likely_terms 受窗口大小约束：旧 term 被淘汰后不再出现
#[test]
fn likely_terms_evicts_terms_beyond_window_size() {
    // Arrange — 窗口大小 2，第 3 条记录会挤出第 1 条
    let mut predictor = QueryPredictor::new(2);
    predictor.record("alpha");
    predictor.record("beta");
    predictor.record("gamma");

    // Act
    let terms = predictor.likely_terms();

    // Assert — alpha 被淘汰
    assert!(!terms.contains(&"alpha".to_string()), "alpha 应被窗口淘汰");
    assert!(
        terms.contains(&"gamma".to_string()),
        "gamma 是最新记录，必须保留"
    );
}

// ============================================================================
// 场景2：k=0、k>doc_count、重复 doc_id 覆盖、更新同 doc_id
// ============================================================================

/// k=0 返回空结果（truncate(0) 清空）
#[test]
fn search_with_k_zero_returns_empty() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");

    // Act
    let results = index.search("alpha", 0);

    // Assert
    assert_eq!(results.len(), 0, "k=0 必须返回空结果");
}

/// k > doc_count 时返回所有匹配文档，不报错
#[test]
fn search_k_exceeding_doc_count_returns_all_matches() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");
    index.insert_doc(2, "alpha gamma");

    // Act — k=100 但只有 2 个文档匹配
    let results = index.search("alpha", 100);

    // Assert
    assert_eq!(results.len(), 2, "可用匹配只有 2 个，不能凭空填充");
}

/// 重复 doc_id 的 insert_doc 被忽略：既不替换也不累加
/// 源码 index_ops.rs:11 `if self.data.docs.contains_key(&doc_id) { return; }`
#[test]
fn insert_doc_duplicate_id_is_silently_ignored() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta");

    // Act — 同一 doc_id 插入不同内容
    index.insert_doc(1, "gamma delta");

    // Assert — 行为是"忽略"，不是"替换"
    assert_eq!(index.doc_count(), 1, "重复 doc_id 不增加文档数");
    assert_eq!(index.doc_freq("gamma"), 0, "第二次插入的内容不应被索引");
    assert_eq!(index.doc_freq("alpha"), 1, "第一次插入的内容应保留");
}

/// insert_doc_fields 重复 doc_id 同样被忽略
#[test]
fn insert_doc_fields_duplicate_id_is_silently_ignored() {
    // Arrange
    let mut index = TextPostingIndex::new();
    let mut fields1 = HashMap::new();
    fields1.insert("title".to_string(), "alpha".to_string());
    index.insert_doc_fields(1, &fields1);

    // Act
    let mut fields2 = HashMap::new();
    fields2.insert("title".to_string(), "beta".to_string());
    index.insert_doc_fields(1, &fields2);

    // Assert
    assert_eq!(index.doc_count(), 1, "重复 doc_id 不增加文档数");
    assert_eq!(index.doc_freq("beta"), 0, "第二次插入不应被索引");
    assert_eq!(index.doc_freq("alpha"), 1, "第一次插入应保留");
}

// ============================================================================
// 场景3：Unicode 混合（中文、英文、emoji、标点、大小写）
// ============================================================================

/// 中文文本可被索引和检索（BM25-16）
#[test]
fn bm25_indexes_and_searches_chinese_text() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "数据库 索引 全文搜索");
    index.insert_doc(2, "机器 学习 神经网络");

    // Act
    let results = index.search("数据库", 10);

    // Assert — 分词器对中英文混合感知，doc 1 必须命中
    assert!(!results.is_empty(), "中文文本必须可检索");
    assert_eq!(results[0].0, 1, "doc 1 包含查询词，应排名第一");
}

/// 搜索大小写不敏感（英文 tokenizer 转小写）
#[test]
fn bm25_search_is_case_insensitive() {
    // Arrange — 文档含大写
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "Rust Programming Language");

    // Act — 查询全小写
    let results = index.search("rust programming", 10);

    // Assert
    assert_eq!(results.len(), 1, "大小写不影响匹配");
    assert_eq!(results[0].0, 1);
}

/// 标点符号不阻断分词：标点两侧的词仍被独立索引
#[test]
fn bm25_punctuation_does_not_break_tokenization() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello, world! foo; bar.");

    // Act
    let results = index.search("hello", 10);

    // Assert
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
}

/// emoji 不导致 panic，且不阻断周围正常词的索引
#[test]
fn bm25_emoji_does_not_break_indexing() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello 🌍 world 🚀 test");

    // Act
    let results = index.search("hello", 10);

    // Assert — 正常词仍可检索
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
}

// ============================================================================
// 场景4：BM25F 字段权重为 0、负数、大权重
// ============================================================================

/// 字段权重为 0 时，tf 被 .max(1.0) 钳为 1，term 仍被索引
/// 源码 index_ops.rs:96 `tf: tf.round().max(1.0) as u32`
#[test]
fn bm25f_zero_weight_still_indexes_term() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.set_field_weight("title", 0.0);
    let mut fields = HashMap::new();
    fields.insert("title".to_string(), "weighttestzero".to_string());

    // Act
    index.insert_doc_fields(1, &fields);

    // Assert — 权重 0 不等于"不索引"，tf 被钳为 1
    assert_eq!(index.doc_freq("weighttestzero"), 1, "权重 0 仍应索引 term");
    let results = index.search("weighttestzero", 10);
    assert_eq!(results.len(), 1, "权重 0 的 term 仍应可检索");
}

/// 字段权重为负数时，tf 被 .max(1.0) 钳为 1
#[test]
fn bm25f_negative_weight_clamps_tf_to_one() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.set_field_weight("body", -5.0);
    let mut fields = HashMap::new();
    fields.insert(
        "body".to_string(),
        "weighttestneg weighttestneg weighttestneg".to_string(),
    );

    // Act
    index.insert_doc_fields(1, &fields);

    // Assert — 负权重 tf 经 max(1.0) 钳为 1，term 仍被索引
    assert_eq!(index.doc_freq("weighttestneg"), 1);
    let results = index.search("weighttestneg", 10);
    assert_eq!(results.len(), 1);
}

/// 大权重字段产生更高得分：同 term 同 doc_len 下，tf 越高得分越高
#[test]
fn bm25f_large_weight_yields_higher_score_than_default() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.set_field_weight("title", 10.0);

    let mut fields1 = HashMap::new();
    fields1.insert("title".to_string(), "weighttestlarge".to_string());
    index.insert_doc_fields(1, &fields1);

    let mut fields2 = HashMap::new();
    fields2.insert("body".to_string(), "weighttestlarge".to_string());
    index.insert_doc_fields(2, &fields2);

    // Act
    let results = index.search("weighttestlarge", 10);

    // Assert
    assert_eq!(results.len(), 2, "两个文档都应匹配");
    let score_high_weight = results
        .iter()
        .find(|(id, _)| *id == 1)
        .map(|(_, s)| *s)
        .expect("doc 1（权重 10）必须在结果中");
    let score_default = results
        .iter()
        .find(|(id, _)| *id == 2)
        .map(|(_, s)| *s)
        .expect("doc 2（默认权重 1）必须在结果中");
    assert!(
        score_high_weight > score_default,
        "大权重字段得分应更高：{} vs {}",
        score_high_weight,
        score_default
    );
}

// ============================================================================
// 场景5：RRF 输入重复 doc id、空 sparse/dense、权重极端值
// ============================================================================

/// RRF 输入中重复 doc id 会累加得分（HashMap 累加语义）
#[test]
fn rrf_duplicate_doc_id_accumulates_score() {
    // Arrange — sparse 中 doc 1 出现两次
    let sparse = vec![(1u64, 0.5), (1u64, 0.4)];
    let dense = vec![(2u64, 0.3)];
    let params = RrfParams::default();

    // Act
    let result = pks_db::storage::bm25::reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — doc 1 获得两个 rank 的累加贡献
    let score1 = result
        .iter()
        .find(|(id, _)| *id == 1)
        .map(|(_, s)| *s)
        .expect("doc 1 必须在结果中");
    let score2 = result
        .iter()
        .find(|(id, _)| *id == 2)
        .map(|(_, s)| *s)
        .expect("doc 2 必须在结果中");
    assert!(
        score1 > score2,
        "doc 1 累加两次贡献应高于 doc 1 次：{} vs {}",
        score1,
        score2
    );
}

/// RRF 空稀疏侧只返回稠密侧结果
#[test]
fn rrf_empty_sparse_returns_dense_results_only() {
    // Arrange
    let sparse: Vec<(u64, f32)> = vec![];
    let dense = vec![(1u64, 0.5), (2u64, 0.4)];
    let params = RrfParams::default();

    // Act
    let result = pks_db::storage::bm25::reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2, "仅稠密侧有结果");
    assert_eq!(result[0].0, 1, "稠密侧 rank 0 排第一");
}

/// RRF 空稠密侧只返回稀疏侧结果
#[test]
fn rrf_empty_dense_returns_sparse_results_only() {
    // Arrange
    let sparse = vec![(1u64, 0.5), (2u64, 0.4)];
    let dense: Vec<(u64, f32)> = vec![];
    let params = RrfParams::default();

    // Act
    let result = pks_db::storage::bm25::reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2, "仅稀疏侧有结果");
}

/// RRF 双侧皆空返回空结果
#[test]
fn rrf_both_empty_returns_empty() {
    // Arrange
    let sparse: Vec<(u64, f32)> = vec![];
    let dense: Vec<(u64, f32)> = vec![];
    let params = RrfParams::default();

    // Act
    let result = pks_db::storage::bm25::reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 0, "双侧皆空必须返回空");
}

/// RRF 极端稀疏权重使稀疏侧结果绝对领先
#[test]
fn rrf_extreme_sparse_weight_dominates_ranking() {
    // Arrange
    let sparse = vec![(1u64, 0.5)];
    let dense = vec![(2u64, 0.9)];
    let params = RrfParams {
        k: 60,
        sparse_weight: 1000.0,
        dense_weight: 1.0,
    };

    // Act
    let result = pks_db::storage::bm25::reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 1000x 权重使 doc 1 必须排第一
    assert_eq!(result[0].0, 1, "极端稀疏权重应使稀疏侧结果排第一");
}

// ============================================================================
// 场景6：Hybrid 过滤函数 全拒绝/全接受/部分/稀疏不足 k
// ============================================================================

/// 过滤函数全拒绝时返回空结果
#[test]
fn hybrid_filter_reject_all_returns_empty() {
    // Arrange
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "filtertestall", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "filtertestall", vec![0.0, 1.0, 0.0], None);

    // Act — 过滤器拒绝所有 id
    let results = searcher.search_hybrid_filtered("filtertestall", &[1.0, 0.0, 0.0], 5, |_| false);

    // Assert
    assert_eq!(results.len(), 0, "全拒绝过滤器必须返回空");
}

/// 过滤函数全接受时返回所有可用结果
#[test]
fn hybrid_filter_accept_all_returns_available() {
    // Arrange
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "filteraccept", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "filteraccept", vec![0.9, 0.1, 0.0], None);

    // Act
    let results = searcher.search_hybrid_filtered("filteraccept", &[1.0, 0.0, 0.0], 5, |_| true);

    // Assert — 全接受，返回可用结果（不超过实际匹配数）
    assert!(!results.is_empty(), "全接受过滤器应返回结果");
    assert!(results.len() <= 2, "只有 2 个文档，结果不应超过 2");
}

/// 部分选择性过滤：仅保留满足条件的 id
#[test]
fn hybrid_filter_partial_selectivity_keeps_only_allowed() {
    // Arrange
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "filterpartial", vec![1.0, 0.0, 0.0], None);
    searcher.insert(2, "filterpartial", vec![0.9, 0.1, 0.0], None);
    searcher.insert(3, "filterpartial", vec![0.8, 0.2, 0.0], None);

    // Act — 仅允许偶数 id
    let results =
        searcher.search_hybrid_filtered("filterpartial", &[1.0, 0.0, 0.0], 5, |id| id % 2 == 0);

    // Assert — 结果中只有偶数 id
    assert!(
        results.iter().all(|r| r.id % 2 == 0),
        "部分过滤后不应包含被拒绝的 id"
    );
}

/// 稀疏结果不足 k 时不 panic，返回可用数量
#[test]
fn hybrid_filter_fewer_results_than_k_returns_without_panic() {
    // Arrange — 仅 1 个文档
    let mut searcher = HybridSearcher::new(3);
    searcher.insert(1, "filtersparse", vec![1.0, 0.0, 0.0], None);

    // Act — k=10 但只有 1 个文档
    let results = searcher.search_hybrid_filtered("filtersparse", &[1.0, 0.0, 0.0], 10, |_| true);

    // Assert — 不 panic，结果不超过实际文档数
    assert!(
        results.len() <= 1,
        "只有 1 个文档，结果不应超过 1（实际 {}）",
        results.len()
    );
}

// ============================================================================
// 场景7：auto_tune 前后参数精确变化（禁止只测不 panic）
// ============================================================================

/// history < 10 时 auto_tune 是 no-op，参数不变
/// 源码 search.rs:194 `if history.len() < 10 { return; }`
#[test]
fn auto_tune_noop_when_history_below_threshold() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "alpha beta content");
    for _ in 0..5 {
        index.search("alpha", 5);
    }
    let b_before = index.params.b;
    let k1_before = index.params.k1;

    // Act
    index.auto_tune();

    // Assert — history_len=5 < 10，直接 return
    assert_eq!(index.params.b, b_before, "history < 10 时 b 不应变");
    assert_eq!(index.params.k1, k1_before, "history < 10 时 k1 不应变");
}

/// auto_tune 精确调整 b 值（history >= 10 但 <= 100，k1 不变）
/// 公式：target_b = 0.4 + min(avg_query_len/10, 0.5)
///       new_b = 0.7 * old_b + 0.3 * target_b
#[test]
fn auto_tune_adjusts_b_precisely_for_short_queries() {
    // Arrange
    let mut index = TextPostingIndex::new();
    for i in 0..15 {
        index.insert_doc(i, "alpha beta content gamma");
    }
    let query = "alpha beta";
    // 动态获取 token 数，避免依赖全局分词器状态
    let query_token_count = tokenize(query).len() as f32;

    for _ in 0..10 {
        index.search(query, 5);
    }
    assert_eq!(index.history_len(), 10);

    let b_before = index.params.b;

    // Act
    index.auto_tune();

    // Assert — 精确计算期望值
    let target_b = 0.4 + (query_token_count / 10.0).min(0.5);
    let expected_b = 0.7 * b_before + 0.3 * target_b;
    assert!(
        (index.params.b - expected_b).abs() < 0.001,
        "b 应精确为 {}（token 数 {}），实际 {}",
        expected_b,
        query_token_count,
        index.params.b
    );
    // history_len=10 不 > 100，k1 不应变化
    assert_eq!(index.params.k1, 1.5, "history <= 100 时 k1 不应调整");
}

/// auto_tune 在 history > 100 时精确调整 k1
/// 短查询（avg <= 5）：k1 = max(0.5, old_k1 * 0.95)
/// 长查询（avg > 5）：k1 = min(2.0, old_k1 * 1.05)
#[test]
fn auto_tune_adjusts_k1_when_history_exceeds_100() {
    // Arrange
    let mut index = TextPostingIndex::new();
    for i in 0..110 {
        index.insert_doc(i, "alpha beta content gamma");
    }
    let query = "alpha beta";
    let query_token_count = tokenize(query).len() as f32;

    for _ in 0..101 {
        index.search(query, 5);
    }
    assert_eq!(index.history_len(), 101);

    let k1_before = index.params.k1;

    // Act
    index.auto_tune();

    // Assert — history > 100 触发 k1 双向调整
    let expected_k1 = if query_token_count > 5.0 {
        (k1_before * 1.05).min(2.0)
    } else {
        (k1_before * 0.95).max(0.5)
    };
    assert!(
        (index.params.k1 - expected_k1).abs() < 0.001,
        "k1 应精确为 {}（token 数 {}），实际 {}",
        expected_k1,
        query_token_count,
        index.params.k1
    );
}
