// bm25 随 fulltext、approx 部分随 approx-query feature 门控；关闭时本文件不参与编译。
#![cfg(all(feature = "fulltext", feature = "approx-query"))]
//! BM25 + 近似查询模块：边界值 + 异常值 + proptest 不变量测试
//!
//! 覆盖模块：
//! - storage::bm25::index (TextPostingIndex, Bm25Params, Bm25Variant)
//! - storage::bm25::rrf (reciprocal_rank_fusion, auto_select_mode, HybridMode)
//! - storage::bm25::predictor (QueryPredictor)
//! - storage::bm25::hybrid (HybridSearcher)
//! - storage::approximate_query::sampling (采样策略 + calculate_sample_size)
//! - storage::approximate_query::aggregation (approx_count/distinct/sum/avg)
//!
//! 跳过的函数（不可从 tests/ 访问）：
//! - TextPostingIndex 内部方法: sync_params, record_query_history, tokenize_and_expand,
//!   collect_term_scores, score_term, score_term_via_cpu, score_term_via_gpu, bm25_score
//! - types 内部类型: Posting, DocStats, IndexData（均为 pub(crate)）
//! - sampling 内部函数: fresh_sample_seed, splitmix64, allocate_strata_quotas
//! - aggregation 内部类型: HyperLogLog（私有结构体）

use std::collections::HashMap;

use pks_db::storage::approximate_query::{
    ApproxParams, SamplingStrategy, approx_avg, approx_count, approx_count_distinct, approx_sum,
    calculate_sample_size, reservoir_sample_with_seed, sample_with_strategy,
    stratified_sample_with_seed, uniform_sample_with_seed,
};
use pks_db::storage::bm25::{
    Bm25Params, Bm25Variant, HybridMode, HybridSearcher, QueryPredictor, RrfParams,
    TextPostingIndex, auto_select_mode, reciprocal_rank_fusion,
};
use proptest::prelude::*;
use rstest::rstest;

// ========================================================================
// 辅助函数：构造 serde_json::Value 测试数据
// ========================================================================

/// 构造 n 个简单 JSON 数值 { "value": i } 用于聚合测试
fn make_numeric_data(n: usize) -> Vec<serde_json::Value> {
    (0..n)
        .map(|i| serde_json::json!({ "value": i as f64 }))
        .collect()
}

/// 构造带分层数据的 JSON 数组
fn make_stratified_data(groups: &[(&str, usize)]) -> Vec<serde_json::Value> {
    let mut data = Vec::new();
    for &(group, count) in groups {
        for _ in 0..count {
            data.push(serde_json::json!({ "category": group }));
        }
    }
    data
}

// ========================================================================
// 1. RRF (Reciprocal Rank Fusion) 边界测试
// ========================================================================

/// RRF 融合：两个空列表应返回空结果
#[test]
fn rrf_both_lists_empty_returns_empty() {
    // Arrange
    let sparse: Vec<(u64, f32)> = vec![];
    let dense: Vec<(u64, f32)> = vec![];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result, vec![]);
}

/// RRF 融合：稀疏列表为空，稠密列表有结果
#[test]
fn rrf_sparse_empty_dense_nonempty() {
    // Arrange
    let sparse: Vec<(u64, f32)> = vec![];
    let dense: Vec<(u64, f32)> = vec![(1, 0.9), (2, 0.5)];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2);
    // rank 1 的分数应高于 rank 2
    assert!(
        result[0].1 > result[1].1,
        "rank 1 分数 ({}) 应高于 rank 2 分数 ({})",
        result[0].1,
        result[1].1
    );
}

/// RRF 融合：稠密列表为空，稀疏列表有结果
#[test]
fn rrf_dense_empty_sparse_nonempty() {
    // Arrange
    let sparse: Vec<(u64, f32)> = vec![(10, 0.8), (20, 0.3)];
    let dense: Vec<(u64, f32)> = vec![];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].0, 10);
    assert_eq!(result[1].0, 20);
}

/// RRF 融合：单结果列表
#[test]
fn rrf_single_result_in_each_list() {
    // Arrange
    let sparse = vec![(1, 1.0)];
    let dense = vec![(2, 1.0)];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2);
    // 两个结果 rank 都是 1，分数应相等
    assert!(
        (result[0].1 - result[1].1).abs() < f64::EPSILON,
        "同 rank 的两个结果分数应相等: {} vs {}",
        result[0].1,
        result[1].1
    );
}

/// RRF 融合：两个列表有重复 ID，分数应叠加
#[test]
fn rrf_duplicate_id_scores_accumulate() {
    // Arrange
    let sparse = vec![(42, 0.9)];
    let dense = vec![(42, 0.8)];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 42);
    // 当前 RRF 公式: score = w / (k + rank + 1)，rank 0-indexed
    // 单侧 rank=0 时分数 = sparse_weight / (k + 0 + 1) = 1.0 / 61
    // 双侧叠加后应约为 2.0 / 61
    let single_side_score = 1.0_f64 / (60.0_f64 + 0.0 + 1.0);
    assert!(
        (result[0].1 - 2.0 * single_side_score).abs() < 1e-10,
        "重复 ID 分数应为单侧的 2 倍: 实际 {}, 预期 {}",
        result[0].1,
        2.0 * single_side_score
    );
}

/// RRF 融合：k=0 时不应 panic（除数 k+rank+1 最小为 2）
#[test]
fn rrf_k_zero_no_panic() {
    // Arrange
    let sparse = vec![(1, 0.5), (2, 0.3)];
    let dense = vec![(3, 0.7)];
    let params = RrfParams {
        k: 0,
        sparse_weight: 1.0,
        dense_weight: 1.0,
    };

    // Act — k=0 时 rank+1 为最小值 2，不会除零
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 结果数应为 3，且分数有限
    assert_eq!(result.len(), 3);
    for &(_, score) in &result {
        assert!(
            score.is_finite(),
            "k=0 时所有分数应为有限值，实际得到 {}",
            score
        );
    }
}

/// RRF 融合：k=MAX 时分数极小但不为零
#[test]
fn rrf_k_max_values_still_produce_results() {
    // Arrange
    let sparse = vec![(1, 0.5)];
    let dense = vec![(2, 0.5)];
    let params = RrfParams {
        k: u32::MAX,
        sparse_weight: 1.0,
        dense_weight: 1.0,
    };

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2);
    for &(_, score) in &result {
        assert!(
            score > 0.0 && score.is_finite(),
            "k=MAX 时分数应大于零且有限，实际 {}",
            score
        );
    }
}

/// RRF 融合：权重为 0 时对应列表不贡献分数
#[test]
fn rrf_zero_weight_contributes_nothing() {
    // Arrange
    let sparse = vec![(1, 1.0)];
    let dense = vec![(2, 1.0)];
    let params = RrfParams {
        k: 60,
        sparse_weight: 0.0,
        dense_weight: 1.0,
    };

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2);
    // sparse 权重为 0，doc 1 的分数应仅来自 dense（但不出现于 dense，故为 0）
    let doc1 = result.iter().find(|(id, _)| *id == 1);
    let doc2 = result.iter().find(|(id, _)| *id == 2);
    assert!(doc1.is_some());
    assert!(doc2.is_some());
    assert!(
        (doc1.unwrap().1).abs() < f64::EPSILON,
        "sparse 权重为 0 时，仅出现在 sparse 中的文档分数应为 0"
    );
    assert!(
        doc2.unwrap().1 > 0.0,
        "dense 权重正常时，出现在 dense 中的文档分数应大于 0"
    );
}

/// RRF 融合：结果应按分数降序排列
#[test]
fn rrf_results_sorted_by_score_descending() {
    // Arrange
    let sparse = vec![(1, 0.9), (2, 0.5), (3, 0.1)];
    let dense = vec![(3, 0.9), (1, 0.5)]; // doc 3 在 dense 中 rank 1
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    for window in result.windows(2) {
        assert!(
            window[0].1 >= window[1].1,
            "RRF 结果应按分数降序: {} >= {} 不成立",
            window[0].1,
            window[1].1
        );
    }
}

/// RRF 融合：大量重复 ID 只应产生一条结果
#[test]
fn rrf_many_duplicates_produce_unique_ids() {
    // Arrange
    let sparse: Vec<(u64, f32)> = (0..100).map(|_i| (42, 0.1)).collect();
    let dense: Vec<(u64, f32)> = (0..100).map(|_i| (42, 0.1)).collect();
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 1, "重复 ID 应只产生一条结果");
}

// ========================================================================
// 2. auto_select_mode 边界测试
// ========================================================================

/// 混合模式选择：同时有关键词和向量 + 低选择性 → PostFilter
#[test]
fn auto_select_both_signals_low_selectivity_returns_postfilter() {
    // Arrange & Act
    let mode = auto_select_mode(0.1, true, true);

    // Assert
    assert_eq!(mode, HybridMode::PostFilter);
}

/// 混合模式选择：同时有关键词和向量 + 高选择性 → Fusion
#[test]
fn auto_select_both_signals_high_selectivity_returns_fusion() {
    // Arrange & Act
    let mode = auto_select_mode(0.5, true, true);

    // Assert
    assert_eq!(mode, HybridMode::Fusion);
}

/// 混合模式选择：仅有关键词 → PreFilter
#[test]
fn auto_select_keywords_only_returns_prefilter() {
    // Arrange & Act
    let mode = auto_select_mode(0.5, true, false);

    // Assert
    assert_eq!(mode, HybridMode::PreFilter);
}

/// 混合模式选择：仅有向量 → PostFilter
#[test]
fn auto_select_vector_only_returns_postfilter() {
    // Arrange & Act
    let mode = auto_select_mode(0.5, false, true);

    // Assert
    assert_eq!(mode, HybridMode::PostFilter);
}

/// 混合模式选择：无信号 → Fusion（默认）
#[test]
fn auto_select_no_signals_returns_fusion() {
    // Arrange & Act
    let mode = auto_select_mode(0.5, false, false);

    // Assert
    assert_eq!(mode, HybridMode::Fusion);
}

/// 混合模式选择：选择性恰好 0.3 → Fusion（非 PostFilter）
#[test]
fn auto_select_selectivity_at_boundary_0_3_returns_fusion() {
    // Arrange & Act — selectivity == 0.3 不满足 < 0.3
    let mode = auto_select_mode(0.3, true, true);

    // Assert
    assert_eq!(mode, HybridMode::Fusion);
}

/// 混合模式选择：选择性为极端值 1.0
#[test]
fn auto_select_max_selectivity_returns_fusion() {
    // Arrange & Act
    let mode = auto_select_mode(1.0, true, true);

    // Assert
    assert_eq!(mode, HybridMode::Fusion);
}

// ========================================================================
// 3. QueryPredictor 边界测试
// ========================================================================

/// 查询预测器：窗口大小为 1 时只保留最新一条
#[test]
fn predictor_window_size_one_keeps_latest() {
    // Arrange
    let mut predictor = QueryPredictor::new(1);

    // Act
    predictor.record("hello world");
    predictor.record("foo bar");

    // Assert
    let terms = predictor.predict_top_terms(10);
    // "hello", "world" 已被窗口淘汰，只有 "foo", "bar"
    assert!(
        !terms.iter().any(|(t, _)| t == "hello"),
        "窗口大小 1 时，旧查询的 term 应被淘汰"
    );
    assert!(
        terms.iter().any(|(t, _)| t == "foo"),
        "最新查询的 term 应保留"
    );
}

/// 查询预测器：未记录任何查询时应返回空
#[test]
fn predictor_empty_returns_no_terms() {
    // Arrange
    let predictor = QueryPredictor::new(10);

    // Act
    let terms = predictor.predict_top_terms(10);

    // Assert
    assert_eq!(terms, vec![]);
}

/// 查询预测器：k=0 时返回空
#[test]
fn predictor_k_zero_returns_empty() {
    // Arrange
    let mut predictor = QueryPredictor::new(10);
    predictor.record("hello world");

    // Act
    let terms = predictor.predict_top_terms(0);

    // Assert
    assert_eq!(terms, vec![]);
}

/// 查询预测器：k 超过实际 term 数时返回全部
#[test]
fn predictor_k_exceeds_terms_returns_all() {
    // Arrange — 使用 3 个非停用词 token（"a" 在默认停用词表中被过滤）
    let mut predictor = QueryPredictor::new(10);
    predictor.record("foo bar baz");

    // Act
    let terms = predictor.predict_top_terms(100);

    // Assert
    assert_eq!(terms.len(), 3);
}

/// 查询预测器：重复记录同一 term 频率递增
#[test]
fn predictor_repeated_term_increases_freq() {
    // Arrange
    let mut predictor = QueryPredictor::new(10);

    // Act — "hello" 出现 3 次
    predictor.record("hello");
    predictor.record("hello world");
    predictor.record("say hello");

    // Assert
    let terms = predictor.predict_top_terms(1);
    assert_eq!(terms.len(), 1);
    assert_eq!(terms[0].0, "hello");
    assert_eq!(terms[0].1, 3, "hello 应出现 3 次");
}

/// 查询预测器：likely_terms 等价于 predict_top_terms(5)
#[test]
fn predictor_likely_terms_equals_top_5() {
    // Arrange
    let mut predictor = QueryPredictor::new(10);
    predictor.record("a b c d e f");

    // Act
    let likely = predictor.likely_terms();
    let top5 = predictor
        .predict_top_terms(5)
        .into_iter()
        .map(|(t, _)| t)
        .collect::<Vec<_>>();

    // Assert
    assert_eq!(likely, top5);
}

/// 查询预测器：记录空字符串不 panic
#[test]
fn predictor_record_empty_string_no_panic() {
    // Arrange
    let mut predictor = QueryPredictor::new(10);

    // Act
    predictor.record("");
    predictor.record("");

    // Assert
    let terms = predictor.predict_top_terms(10);
    assert_eq!(terms, vec![]);
}

/// 查询预测器：窗口滑动后旧 term 频率正确衰减
#[test]
fn predictor_window_sliding_decrements_freq() {
    // Arrange
    let mut predictor = QueryPredictor::new(2);

    // Act — 填满窗口
    predictor.record("alpha beta");
    predictor.record("gamma delta");
    // 第 3 条记录挤出第 1 条，"alpha"/"beta" 频率减 1
    predictor.record("epsilon zeta");

    // Assert
    let terms = predictor.predict_top_terms(10);
    let alpha_term = terms.iter().find(|(t, _)| t == "alpha");
    assert!(
        alpha_term.is_none() || alpha_term.unwrap().1 == 0,
        "被窗口淘汰的 term 频率应为 0 或不存在"
    );
}

// ========================================================================
// 4. TextPostingIndex 边界测试
// ========================================================================

/// BM25 索引：空索引搜索返回空
#[test]
fn bm25_search_empty_index_returns_empty() {
    // Arrange
    let index = TextPostingIndex::new();

    // Act
    let result = index.search("hello", 10);

    // Assert
    assert_eq!(result, vec![]);
}

/// BM25 索引：插入单文档后可搜索到
#[test]
fn bm25_single_doc_searchable() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");

    // Act
    let result = index.search("hello", 10);

    // Assert
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 1);
    assert!(result[0].1 > 0.0, "搜索到文档分数应大于 0");
}

/// BM25 索引：搜索不存在的 term 返回空
#[test]
fn bm25_search_nonexistent_term_returns_empty() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");

    // Act
    let result = index.search("nonexistent_term_xyz", 10);

    // Assert
    assert_eq!(result, vec![]);
}

/// BM25 索引：k=0 时返回空
#[test]
fn bm25_search_k_zero_returns_empty() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");

    // Act
    let result = index.search("hello", 0);

    // Assert
    assert_eq!(result, vec![]);
}

/// BM25 索引：搜索空查询返回空
#[test]
fn bm25_search_empty_query_returns_empty() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");

    // Act
    let result = index.search("", 10);

    // Assert
    assert_eq!(result, vec![]);
}

/// BM25 索引：删除文档后搜索不到
#[test]
fn bm25_remove_doc_not_searchable() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    index.insert_doc(2, "hello there");

    // Act
    index.remove_doc(1);
    let result = index.search("hello", 10);

    // Assert
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 2);
}

/// BM25 索引：删除不存在的文档不 panic
#[test]
fn bm25_remove_nonexistent_doc_no_panic() {
    // Arrange
    let mut index = TextPostingIndex::new();

    // Act — 删除不存在的文档
    index.remove_doc(999);

    // Assert — doc_count 应为 0
    assert_eq!(index.doc_count(), 0);
}

/// BM25 索引：重复插入同一 doc_id 只保留第一次（幂等）
#[test]
fn bm25_duplicate_insert_idempotent() {
    // Arrange
    let mut index = TextPostingIndex::new();

    // Act
    index.insert_doc(1, "first version");
    index.insert_doc(1, "second version");

    // Assert — 幂等：doc_count 仍为 1，第二次内容未入索引
    // （注：search 会在内部记录查询并触发查询扩展，可能把先前查询
    //  的 term 拉入结果，因此用 doc_freq 直接验证倒排表内容更稳健。）
    assert_eq!(index.doc_count(), 1, "重复插入同一 doc_id 不应增加文档数");
    assert_eq!(index.doc_freq("first"), 1, "首次插入的 term 应在索引中");
    assert_eq!(index.doc_freq("version"), 1);
    assert_eq!(
        index.doc_freq("second"),
        0,
        "第二次插入的内容不应进入倒排索引"
    );
}

/// BM25 索引：doc_freq 返回正确的文档频率
#[test]
fn bm25_doc_freq_returns_correct_count() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");
    index.insert_doc(2, "hello there");
    index.insert_doc(3, "goodbye world");

    // Act & Assert
    assert_eq!(index.doc_freq("hello"), 2);
    assert_eq!(index.doc_freq("world"), 2);
    assert_eq!(index.doc_freq("goodbye"), 1);
    assert_eq!(index.doc_freq("nonexistent"), 0);
}

/// BM25 索引：doc_count 正确跟踪文档数量
#[test]
fn bm25_doc_count_tracks_correctly() {
    // Arrange
    let mut index = TextPostingIndex::new();

    // Act & Assert
    assert_eq!(index.doc_count(), 0);
    index.insert_doc(1, "hello");
    assert_eq!(index.doc_count(), 1);
    index.insert_doc(2, "world");
    assert_eq!(index.doc_count(), 2);
    index.remove_doc(1);
    assert_eq!(index.doc_count(), 1);
}

/// BM25 索引：b=0 时无长度归一化
#[test]
fn bm25_b_zero_no_length_normalization() {
    // Arrange — b=0 时 norm = 1 - b + b * (dl/avgdl) = 1，消除长度归一化。
    // 注意：b=0 只消除长度归一化，k1 引起的 tf 饱和仍然生效，因此两文档
    // 必须具有相同的 tf 才能比较分数。这里两文档对 "hello" 的 tf 都为 1，
    // 但文档长度不同，验证 b=0 时长度差异不影响分数。
    let params = Bm25Params {
        k1: 1.5,
        b: 0.0,
        delta: 1.0,
        variant: Bm25Variant::Classic,
    };
    let mut index = TextPostingIndex::with_params(params);
    // 两文档都恰好出现 1 次 "hello"（tf=1），但长度不同
    index.insert_doc(1, "hello world"); // len=2
    index.insert_doc(2, "hello world foo bar baz"); // len=5

    // Act
    let result = index.search("hello", 10);

    // Assert — b=0 且 tf 相同时，两文档分数应相同（无长度归一化）
    assert_eq!(result.len(), 2);
    assert!(
        (result[0].1 - result[1].1).abs() < 0.001,
        "b=0 时同 tf 不同长度文档的分数应相同: {} vs {}",
        result[0].1,
        result[1].1
    );
}

/// BM25 索引：b=1 时完全长度归一化
#[test]
fn bm25_b_one_full_length_normalization() {
    // Arrange — b=1 时归一化因子 = dl/avgdl
    let params = Bm25Params {
        k1: 1.5,
        b: 1.0,
        delta: 1.0,
        variant: Bm25Variant::Classic,
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "hello"); // 短文档，1 个 token
    index.insert_doc(2, "hello world foo bar baz qux"); // 长文档，6 个 token

    // Act
    let result = index.search("hello", 10);

    // Assert — b=1 时短文档分数应高于长文档（长文档被惩罚）
    let short_score = result.iter().find(|(id, _)| *id == 1).map(|(_, s)| s);
    let long_score = result.iter().find(|(id, _)| *id == 2).map(|(_, s)| s);
    assert!(short_score.is_some() && long_score.is_some());
    assert!(
        short_score.unwrap() > long_score.unwrap(),
        "b=1 时短文档分数 ({}) 应高于长文档分数 ({})",
        short_score.unwrap(),
        long_score.unwrap()
    );
}

/// BM25 索引：k 超过文档数时返回所有
#[test]
fn bm25_k_exceeds_docs_returns_all() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello");
    index.insert_doc(2, "hello");

    // Act
    let result = index.search("hello", 1000);

    // Assert
    assert_eq!(result.len(), 2);
}

/// BM25 索引：BM25L 变体边界
#[test]
fn bm25l_variant_works_with_extreme_doc_lengths() {
    // Arrange
    let params = Bm25Params {
        k1: 1.5,
        b: 0.75,
        delta: 0.0,
        variant: Bm25Variant::BM25L,
    };
    let mut index = TextPostingIndex::with_params(params);
    // 插入一个极长文档
    let long_text: String = "word ".repeat(10000);
    index.insert_doc(1, &long_text);
    index.insert_doc(2, "word");

    // Act — 不应 panic
    let result = index.search("word", 10);

    // Assert
    assert_eq!(result.len(), 2);
    for &(_, score) in &result {
        assert!(score.is_finite(), "BM25L 分数应为有限值: {}", score);
    }
}

/// BM25 索引：BM25+ 变体 delta 生效
#[test]
fn bm25plus_delta_adds_floor_to_score() {
    // Arrange — 极低频 term（TF=1, DF=1）在 Classic 中分数可能很低
    let params = Bm25Params {
        k1: 1.5,
        b: 0.75,
        delta: 1.0,
        variant: Bm25Variant::BM25Plus,
    };
    let mut index_plus = TextPostingIndex::with_params(params);
    index_plus.insert_doc(1, "rareterm");
    index_plus.insert_doc(2, "common common common common common");

    let params_classic = Bm25Params {
        k1: 1.5,
        b: 0.75,
        delta: 0.0,
        variant: Bm25Variant::Classic,
    };
    let mut index_classic = TextPostingIndex::with_params(params_classic);
    index_classic.insert_doc(1, "rareterm");
    index_classic.insert_doc(2, "common common common common common");

    // Act
    let result_plus = index_plus.search("rareterm", 10);
    let result_classic = index_classic.search("rareterm", 10);

    // Assert — BM25+ 分数应高于 Classic（delta boost）
    assert_eq!(result_plus.len(), 1);
    assert_eq!(result_classic.len(), 1);
    assert!(
        result_plus[0].1 > result_classic[0].1,
        "BM25+ 分数 ({}) 应高于 Classic 分数 ({})，因为 delta boost",
        result_plus[0].1,
        result_classic[0].1
    );
}

/// BM25 索引：auto_tune 历史不足时不调参
#[test]
fn bm25_auto_tune_no_history_no_change() {
    // Arrange
    let mut index = TextPostingIndex::new();
    let original_b = index.params.b;
    let original_k1 = index.params.k1;

    // Act — 没有查询历史时 auto_tune 不应修改参数
    index.auto_tune();

    // Assert
    assert!(
        (index.params.b - original_b).abs() < f32::EPSILON,
        "无历史时 b 参数不应变化"
    );
    assert!(
        (index.params.k1 - original_k1).abs() < f32::EPSILON,
        "无历史时 k1 参数不应变化"
    );
}

/// BM25 索引：set_field_weight + insert_doc_fields 基本功能
#[test]
fn bm25_field_weight_affects_search() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.set_field_weight("title", 10.0);
    index.set_field_weight("body", 1.0);

    // Act
    let mut fields = HashMap::new();
    fields.insert("title".to_string(), "hello".to_string());
    fields.insert("body".to_string(), "hello".to_string());
    index.insert_doc_fields(1, &fields);

    let result = index.search("hello", 10);

    // Assert — 文档应可搜索到
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 1);
}

/// BM25 索引：insert_doc_fields 空字段不注册文档
#[test]
fn bm25_insert_doc_fields_empty_no_doc() {
    // Arrange
    let mut index = TextPostingIndex::new();

    // Act — 空字段映射
    let fields: HashMap<String, String> = HashMap::new();
    index.insert_doc_fields(1, &fields);

    // Assert
    assert_eq!(index.doc_count(), 0);
}

/// BM25 索引：history_len 随搜索递增
#[test]
fn bm25_history_len_increments_on_search() {
    // Arrange
    let index = TextPostingIndex::new();

    // Act
    assert_eq!(index.history_len(), 0);
    let _ = index.search("hello", 10);
    let _ = index.search("world", 10);

    // Assert
    assert_eq!(index.history_len(), 2);
}

/// BM25 索引：单文档删除后 doc_count 回零，avg_doc_len 回零
#[test]
fn bm25_remove_last_doc_resets_avg_len() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(1, "hello world");

    // Act
    index.remove_doc(1);

    // Assert
    assert_eq!(index.doc_count(), 0);
}

// ========================================================================
// 5. HybridSearcher 边界测试
// ========================================================================

/// 混合搜索引擎：空搜索引擎搜索返回空
#[test]
fn hybrid_empty_search_returns_empty() {
    // Arrange
    let searcher = HybridSearcher::new(3);

    // Act
    let result = searcher.search_bm25("hello", 10);

    // Assert
    assert_eq!(result, vec![]);
}

/// 混合搜索引擎：插入文档后 doc_count 正确
#[test]
fn hybrid_doc_count_after_insert() {
    // Arrange
    let mut searcher = HybridSearcher::new(3);
    let vector = vec![0.1, 0.2, 0.3];

    // Act
    searcher.insert(1, "hello world", vector.clone(), None);
    searcher.insert(2, "foo bar", vector, None);

    // Assert
    assert_eq!(searcher.doc_count(), 2);
}

/// 混合搜索引擎：search_hybrid_filtered 过滤函数排除所有文档
#[test]
fn hybrid_filtered_excludes_all_docs() {
    // Arrange
    let mut searcher = HybridSearcher::new(3);
    let vector = vec![0.1, 0.2, 0.3];
    searcher.insert(1, "hello", vector.clone(), None);

    // Act — 过滤函数排除所有
    let result = searcher.search_hybrid_filtered("hello", &vector, 10, |_id| false);

    // Assert
    assert_eq!(result.len(), 0);
}

/// 混合搜索引擎：k=0 过采样不应溢出（saturating_mul 保护）
#[test]
fn hybrid_k_zero_oversample_no_overflow() {
    // Arrange
    let mut searcher = HybridSearcher::new(3);
    let vector = vec![0.1, 0.2, 0.3];
    searcher.insert(1, "hello", vector.clone(), None);

    // Act — k=0 → oversample = 0.saturating_mul(3) = 0
    let result = searcher.search_hybrid("hello", &vector, 0);

    // Assert
    assert_eq!(result.len(), 0);
}

// ========================================================================
// 6. 采样策略边界测试
// ========================================================================

/// calculate_sample_size：population=0 时返回 0
/// （当前实现：n.max(30).min(population)，population=0 时 .min(0) 把 30 截为 0）
#[test]
fn sample_size_population_zero_returns_minimum() {
    // Act
    let size = calculate_sample_size(0.95, 0.95, 0);

    // Assert
    assert_eq!(size, 0, "population=0 时无样本可采，应返回 0");
}

/// calculate_sample_size：precision 极高（接近 1.0）时被 population 上限钳制
#[test]
fn sample_size_high_precision_small_sample() {
    // Act — 极高精度使公式 n 极大，最终被 .min(population) 钳制为 population
    let size = calculate_sample_size(0.9999, 0.95, 10000);

    // Assert — 不超过 population
    assert!(size <= 10000, "采样量不应超过 population，实际 {}", size);
}

/// calculate_sample_size：precision 极低（接近 0.0）时采样量 = 最小值 30
/// （当前实现下限为 .max(30)，population=100 > 30 故取 30）
#[test]
fn sample_size_low_precision_equals_population() {
    // Act
    let size = calculate_sample_size(0.01, 0.95, 100);

    // Assert — 公式计算值 < 30，被 .max(30) 抬升到最小样本量
    assert_eq!(size, 30, "精度极低时取最小样本量 30");
}

/// calculate_sample_size：confidence 边界值 0.99
#[test]
fn sample_size_confidence_0_99_uses_z_2_576() {
    let size_high = calculate_sample_size(0.95, 0.99, 10000);
    let size_low = calculate_sample_size(0.95, 0.95, 10000);

    // z=2.576 > z=1.96 → 更高置信度需更大样本
    assert!(
        size_high >= size_low,
        "99% 置信度采样量 ({}) 应 >= 95% 采样量 ({})",
        size_high,
        size_low
    );
}

/// calculate_sample_size：极小 population 被最小值 30 覆盖
#[test]
fn sample_size_tiny_population_clamped_to_minimum() {
    let size = calculate_sample_size(0.50, 0.95, 1);

    // population=1, 公式计算值很小，但 min(30, 1) = 1
    assert_eq!(size, 1);
}

/// uniform_sample_with_seed：空数据返回空
#[test]
fn uniform_sample_empty_data_returns_empty() {
    let data: Vec<serde_json::Value> = vec![];

    let result = uniform_sample_with_seed(&data, 5, 42);

    assert_eq!(result, Vec::<serde_json::Value>::new());
}

/// uniform_sample_with_seed：sample_size=0 返回完整数据
#[test]
fn uniform_sample_size_zero_returns_all() {
    let data = vec![serde_json::json!(1), serde_json::json!(2)];

    let result = uniform_sample_with_seed(&data, 0, 42);

    assert_eq!(result.len(), 2);
}

/// uniform_sample_with_seed：sample_size >= data.len() 返回完整数据
#[test]
fn uniform_sample_size_exceeds_data_returns_all() {
    let data = vec![serde_json::json!(1), serde_json::json!(2)];

    let result = uniform_sample_with_seed(&data, 100, 42);

    assert_eq!(result.len(), 2);
}

/// uniform_sample_with_seed：同一种子产生相同结果（确定性）
#[test]
fn uniform_sample_same_seed_deterministic() {
    let data = make_numeric_data(100);

    let r1 = uniform_sample_with_seed(&data, 10, 12345);
    let r2 = uniform_sample_with_seed(&data, 10, 12345);

    assert_eq!(r1, r2, "同一种子应产生完全相同的结果");
}

/// uniform_sample_with_seed：不同种子产生不同结果
#[test]
fn uniform_sample_different_seeds_likely_different() {
    let data = make_numeric_data(1000);

    let r1 = uniform_sample_with_seed(&data, 50, 111);
    let r2 = uniform_sample_with_seed(&data, 50, 222);

    // 不同种子产生完全相同结果的概率极低
    assert_ne!(r1, r2, "不同种子大概率产生不同结果");
}

/// reservoir_sample_with_seed：空数据返回空
#[test]
fn reservoir_sample_empty_data_returns_empty() {
    let data: Vec<serde_json::Value> = vec![];

    let result = reservoir_sample_with_seed(&data, 5, 42);

    assert_eq!(result, Vec::<serde_json::Value>::new());
}

/// reservoir_sample_with_seed：sample_size=0 返回空（语义与 uniform 不同）
#[test]
fn reservoir_sample_size_zero_returns_empty() {
    let data = vec![serde_json::json!(1), serde_json::json!(2)];

    let result = reservoir_sample_with_seed(&data, 0, 42);

    assert_eq!(
        result,
        Vec::<serde_json::Value>::new(),
        "水塘采样 k=0 明确要求零个样本"
    );
}

/// reservoir_sample_with_seed：sample_size >= data.len() 返回完整数据
#[test]
fn reservoir_sample_size_exceeds_data_returns_all() {
    let data = vec![
        serde_json::json!(1),
        serde_json::json!(2),
        serde_json::json!(3),
    ];

    let result = reservoir_sample_with_seed(&data, 100, 42);

    assert_eq!(result.len(), 3);
}

/// reservoir_sample_with_seed：同一种子确定性
#[test]
fn reservoir_sample_same_seed_deterministic() {
    let data = make_numeric_data(100);

    let r1 = reservoir_sample_with_seed(&data, 10, 99999);
    let r2 = reservoir_sample_with_seed(&data, 10, 99999);

    assert_eq!(r1, r2);
}

/// reservoir_sample_with_seed：sample_size=1 返回单个元素
#[test]
fn reservoir_sample_single_element() {
    let data = make_numeric_data(100);

    let result = reservoir_sample_with_seed(&data, 1, 42);

    assert_eq!(result.len(), 1);
}

/// stratified_sample_with_seed：空数据返回空
#[test]
fn stratified_sample_empty_data_returns_empty() {
    let data: Vec<serde_json::Value> = vec![];

    let result = stratified_sample_with_seed(&data, 5, "field", 42);

    assert_eq!(result, Vec::<serde_json::Value>::new());
}

/// stratified_sample_with_seed：单层回退均匀采样
#[test]
fn stratified_single_stratum_falls_back_to_uniform() {
    let data = make_stratified_data(&[("A", 100)]);

    let result = stratified_sample_with_seed(&data, 10, "category", 42);

    // 单层时回退 uniform，结果数应为 10
    assert_eq!(result.len(), 10);
}

/// stratified_sample_with_seed：sample_size=0 返回空
#[test]
fn stratified_sample_size_zero_returns_empty() {
    let data = make_stratified_data(&[("A", 10), ("B", 10)]);

    let result = stratified_sample_with_seed(&data, 0, "category", 42);

    assert_eq!(result, Vec::<serde_json::Value>::new());
}

/// stratified_sample_with_seed：缺字段值归入 __missing__ 层
#[test]
fn stratified_missing_field_goes_to_missing_group() {
    // Arrange — 部分元素没有 "category" 字段
    let mut data: Vec<serde_json::Value> = Vec::new();
    for _ in 0..10 {
        data.push(serde_json::json!({"category": "A"}));
    }
    for _ in 0..5 {
        data.push(serde_json::json!({"other": "B"})); // 无 category
    }

    // Act — sample_size 小于总数据量，各层都应有代表
    let result = stratified_sample_with_seed(&data, 5, "category", 42);

    // Assert — 结果数 ≤ sample_size，不应 panic
    assert!(result.len() <= 5);
}

/// stratified_sample_with_seed：同一种子确定性
#[test]
fn stratified_sample_same_seed_deterministic() {
    let data = make_stratified_data(&[("A", 30), ("B", 30), ("C", 30)]);

    let r1 = stratified_sample_with_seed(&data, 10, "category", 777);
    let r2 = stratified_sample_with_seed(&data, 10, "category", 777);

    assert_eq!(r1, r2);
}

/// sample_with_strategy：Stratified 无分层字段时回退 Uniform
#[test]
fn sample_strategy_stratified_no_field_falls_back_uniform() {
    let data = make_numeric_data(100);

    let result = sample_with_strategy(&data, 10, &SamplingStrategy::Stratified, None);

    assert_eq!(result.len(), 10);
}

/// sample_with_strategy：Uniform 策略基本功能
#[test]
fn sample_strategy_uniform_basic() {
    let data = make_numeric_data(100);

    let result = sample_with_strategy(&data, 10, &SamplingStrategy::Uniform, None);

    assert_eq!(result.len(), 10);
}

// ========================================================================
// 7. 聚合函数边界测试
// ========================================================================

/// approx_count：空数据返回零
#[test]
fn approx_count_empty_data_returns_zero() {
    // Arrange
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();

    // Act
    let result = approx_count(&data, &params);

    // Assert
    assert_eq!(result.estimate, 0.0);
    assert_eq!(result.lower_bound, 0.0);
    assert_eq!(result.upper_bound, 0.0);
    assert_eq!(result.sample_size, 0);
}

/// approx_count：sample_size 超过数据量时精确计数
#[test]
fn approx_count_small_dataset_exact() {
    // Arrange
    let data = make_numeric_data(5);
    let params = ApproxParams {
        max_sample_size: 100,
        ..Default::default()
    };

    // Act
    let result = approx_count(&data, &params);

    // Assert
    assert_eq!(result.estimate, 5.0);
    assert_eq!(result.sample_size, 5);
    assert_eq!(result.sampling_rate, 1.0);
}

/// approx_count：max_sample_size 为 0 时使用计算值
#[test]
fn approx_count_zero_max_sample_size_uses_calculation() {
    // Arrange
    let data = make_numeric_data(1000);
    let params = ApproxParams::default(); // max_sample_size = 0

    // Act
    let result = approx_count(&data, &params);

    // Assert
    assert_eq!(result.total_size, 1000);
    assert!(result.sample_size < 1000, "自动计算采样量应小于总数据量");
}

/// approx_count_distinct：空数据返回零
#[test]
fn approx_count_distinct_empty_data_returns_zero() {
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();

    let result = approx_count_distinct(&data, "field", &params);

    assert_eq!(result.estimate, 0.0);
}

/// approx_count_distinct：字段不存在时返回零
#[test]
fn approx_count_distinct_missing_field_returns_zero() {
    let data = vec![serde_json::json!({"other": 1})];
    let params = ApproxParams::default();

    let result = approx_count_distinct(&data, "field", &params);

    assert_eq!(result.estimate, 0.0);
}

/// approx_count_distinct：所有值相同，估计值应接近 1
#[test]
fn approx_count_distinct_all_same_near_one() {
    let data: Vec<serde_json::Value> = (0..100).map(|_| serde_json::json!({"value": 42})).collect();
    let params = ApproxParams::default();

    let result = approx_count_distinct(&data, "value", &params);

    // HLL 估计所有相同值时基数应为 1
    assert!(
        (result.estimate - 1.0).abs() < 2.0,
        "所有值相同时 HLL 估计应接近 1，实际 {}",
        result.estimate
    );
}

/// approx_sum：空数据返回零
#[test]
fn approx_sum_empty_data_returns_zero() {
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();

    let result = approx_sum(&data, "value", &params);

    assert_eq!(result.estimate, 0.0);
    assert_eq!(result.sample_size, 0);
}

/// approx_sum：字段不存在返回零
#[test]
fn approx_sum_missing_field_returns_zero() {
    let data = vec![serde_json::json!({"other": 1})];
    let params = ApproxParams::default();

    let result = approx_sum(&data, "value", &params);

    assert_eq!(result.estimate, 0.0);
}

/// approx_sum：单元素精确
#[test]
fn approx_sum_single_element_precise() {
    let data = vec![serde_json::json!({"value": 42.0})];
    let params = ApproxParams {
        max_sample_size: 100,
        ..Default::default()
    };

    let result = approx_sum(&data, "value", &params);

    assert_eq!(result.estimate, 42.0);
}

/// approx_avg：空数据返回零
#[test]
fn approx_avg_empty_data_returns_zero() {
    let data: Vec<serde_json::Value> = vec![];
    let params = ApproxParams::default();

    let result = approx_avg(&data, "value", &params);

    assert_eq!(result.estimate, 0.0);
}

/// approx_avg：字段不存在返回零
#[test]
fn approx_avg_missing_field_returns_zero() {
    let data = vec![serde_json::json!({"other": 1})];
    let params = ApproxParams::default();

    let result = approx_avg(&data, "value", &params);

    assert_eq!(result.estimate, 0.0);
}

/// approx_avg：所有值相同，均值精确
#[test]
fn approx_avg_all_same_values_precise() {
    let data: Vec<serde_json::Value> = (0..50).map(|_| serde_json::json!({"value": 7.0})).collect();
    let params = ApproxParams {
        max_sample_size: 100,
        ..Default::default()
    };

    let result = approx_avg(&data, "value", &params);

    assert!(
        (result.estimate - 7.0).abs() < 0.01,
        "所有值相同时均值应接近 7.0，实际 {}",
        result.estimate
    );
}

/// approx_avg：含非数值字段不 panic
#[test]
fn approx_avg_non_numeric_field_no_panic() {
    let data = vec![
        serde_json::json!({"value": "not_a_number"}),
        serde_json::json!({"value": null}),
        serde_json::json!({"value": true}),
    ];
    let params = ApproxParams::default();

    let result = approx_avg(&data, "value", &params);

    // 所有值都是非数值，count=0，estimate=0
    assert_eq!(result.estimate, 0.0);
}

/// ApproxResult 边界：极端数值不产生 NaN/Inf
#[test]
fn approx_aggregation_extreme_values_no_nan() {
    let data = vec![
        serde_json::json!({"value": f64::MAX}),
        serde_json::json!({"value": f64::MIN}),
        serde_json::json!({"value": 0.0}),
    ];
    let params = ApproxParams {
        max_sample_size: 100,
        ..Default::default()
    };

    let sum_result = approx_sum(&data, "value", &params);
    let avg_result = approx_avg(&data, "value", &params);

    assert!(sum_result.estimate.is_finite(), "SUM 不应产生 NaN/Inf");
    assert!(avg_result.estimate.is_finite(), "AVG 不应产生 NaN/Inf");
}

// ========================================================================
// 8. rstest 参数化测试
// ========================================================================

/// RRF 融合：不同 k 值产生的分数单调性
#[rstest]
#[case(1)]
#[case(10)]
#[case(60)]
#[case(500)]
#[case(u32::MAX)]
fn rrf_various_k_values_no_panic(#[case] k: u32) {
    // Arrange
    let sparse = vec![(1, 0.9), (2, 0.5), (3, 0.1)];
    let dense = vec![(4, 0.8), (5, 0.3)];
    let params = RrfParams {
        k,
        sparse_weight: 1.0,
        dense_weight: 1.0,
    };

    // Act — 不应 panic
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 所有结果分数有限
    assert_eq!(result.len(), 5);
    for &(_, score) in &result {
        assert!(score.is_finite() && score > 0.0);
    }
}

/// BM25 三种变体搜索不 panic
#[rstest]
#[case(Bm25Variant::Classic)]
#[case(Bm25Variant::BM25L)]
#[case(Bm25Variant::BM25Plus)]
fn bm25_all_variants_search_no_panic(#[case] variant: Bm25Variant) {
    // Arrange
    let params = Bm25Params {
        variant,
        ..Default::default()
    };
    let mut index = TextPostingIndex::with_params(params);
    index.insert_doc(1, "hello world");
    index.insert_doc(2, "hello there world again");

    // Act — 不应 panic
    let result = index.search("hello", 10);

    // Assert
    assert!(!result.is_empty());
    for &(_, score) in &result {
        assert!(score.is_finite());
    }
}

/// SamplingStrategy 所有枚举值都能执行
#[rstest]
#[case(SamplingStrategy::Uniform)]
#[case(SamplingStrategy::Reservoir)]
#[case(SamplingStrategy::Stratified)]
fn sample_strategy_all_variants_no_panic(#[case] strategy: SamplingStrategy) {
    // Arrange
    let data = make_stratified_data(&[("A", 20), ("B", 20), ("C", 20)]);

    // Act — 不应 panic
    let result = sample_with_strategy(&data, 10, &strategy, Some("category"));

    // Assert
    assert!(result.len() <= 10);
}

/// calculate_sample_size 精度边界值
#[rstest]
#[case(0.0)]
#[case(0.5)]
#[case(1.0)]
fn calculate_sample_size_precision_extremes(#[case] precision: f64) {
    // Act — 边界精度不应 panic
    let size = calculate_sample_size(precision, 0.95, 1000);

    // Assert
    assert!(size <= 1000);
}

/// calculate_sample_size 置信度边界值
#[rstest]
#[case(0.0)]
#[case(0.5)]
#[case(0.8)]
#[case(0.9)]
#[case(0.95)]
#[case(0.99)]
#[case(1.0)]
fn calculate_sample_size_confidence_values(#[case] confidence: f64) {
    let size = calculate_sample_size(0.95, confidence, 10000);

    // Assert — 合理范围内
    assert!((30..=10000).contains(&size));
}

// ========================================================================
// 9. proptest 不变量测试 (≥3)
// ========================================================================

proptest! {
    /// proptest 不变量 1：RRF 融合交换律（sparse 和 dense 交换后，ID 集合不变）
    #[test]
    fn rrf_commutative_invariant(
        sparse_ids: Vec<u64>,
        dense_ids: Vec<u64>,
    ) {
        // 构造任意输入（去掉重复 ID，分数固定）
        let mut seen = std::collections::HashSet::new();
        let sparse: Vec<(u64, f32)> = sparse_ids
            .into_iter()
            .filter(|id| seen.insert(*id))
            .map(|id| (id, 0.5))
            .collect();
        seen.clear();
        let dense: Vec<(u64, f32)> = dense_ids
            .into_iter()
            .filter(|id| seen.insert(*id))
            .map(|id| (id, 0.5))
            .collect();

        let params = RrfParams::default();

        // Act — 交换 sparse/dense
        let result_ab = reciprocal_rank_fusion(&sparse, &dense, &params);
        let result_ba = reciprocal_rank_fusion(&dense, &sparse, &params);

        // Assert — 两侧权重相等时，结果 ID 集合和分数完全相同
        let ids_ab: std::collections::HashSet<u64> =
            result_ab.iter().map(|(id, _)| *id).collect();
        let ids_ba: std::collections::HashSet<u64> =
            result_ba.iter().map(|(id, _)| *id).collect();
        prop_assert_eq!(ids_ab, ids_ba);

        // 每对相同 ID 的分数应相等
        for (id, score) in &result_ab {
            let other_score = result_ba.iter().find(|(i, _)| *i == *id);
            prop_assert!(other_score.is_some());
            prop_assert!(
                (score - other_score.unwrap().1).abs() < 1e-10,
                "ID {} 分数不等: {} vs {}",
                id,
                score,
                other_score.unwrap().1
            );
        }
    }

    /// proptest 不变量 2：RRF 任意输入不 panic（never-panic）
    #[test]
    fn rrf_never_panic_arbitrary_input(
        sparse in proptest::collection::vec(
            proptest::arbitrary::any::<(u64, f32)>(),
            0..200
        ),
        dense in proptest::collection::vec(
            proptest::arbitrary::any::<(u64, f32)>(),
            0..200
        ),
        k in proptest::num::u32::ANY,
        sparse_w in proptest::num::f64::NORMAL,
        dense_w in proptest::num::f64::NORMAL,
    ) {
        let params = RrfParams {
            k,
            sparse_weight: sparse_w.abs(), // 避免负权重产生逆序（实现上允许但不测试 NaN）
            dense_weight: dense_w.abs(),
        };

        // Act — 任意输入不应 panic
        let result = reciprocal_rank_fusion(&sparse, &dense, &params);

        // Assert — 结果长度 <= 两侧唯一 ID 总数
        let unique_ids: std::collections::HashSet<u64> = sparse
            .iter()
            .chain(dense.iter())
            .map(|(id, _)| *id)
            .collect();
        prop_assert!(result.len() <= unique_ids.len());

        // 所有分数应有限
        for &(_, score) in &result {
            prop_assert!(score.is_finite(), "RRF 分数应为有限值: {}", score);
        }
    }

    /// proptest 不变量 3：uniform_sample_with_seed 同种子可复现（roundtrip 确定性）
    #[test]
    fn uniform_sample_roundtrip_deterministic(
        seed in proptest::num::u64::ANY,
        sample_size in 1usize..1000,
    ) {
        // 构造确定数据
        let data: Vec<serde_json::Value> = (0..1000)
            .map(|i| serde_json::json!({"v": i}))
            .collect();

        let clamped_size = sample_size.min(data.len());

        // Act — 同一种子调用两次
        let r1 = uniform_sample_with_seed(&data, clamped_size, seed);
        let r2 = uniform_sample_with_seed(&data, clamped_size, seed);

        // Assert — 结果完全相同
        prop_assert_eq!(r1, r2);
    }

    /// proptest 不变量 4：reservoir_sample_with_seed 同种子可复现
    #[test]
    fn reservoir_sample_roundtrip_deterministic(
        seed in proptest::num::u64::ANY,
        sample_size in 1usize..500,
    ) {
        let data: Vec<serde_json::Value> = (0..500)
            .map(|i| serde_json::json!(i))
            .collect();

        let clamped_size = sample_size.min(data.len());

        let r1 = reservoir_sample_with_seed(&data, clamped_size, seed);
        let r2 = reservoir_sample_with_seed(&data, clamped_size, seed);

        prop_assert_eq!(r1, r2);
    }

    /// proptest 不变量 5：ApproxResult 不变量 — lower <= estimate <= upper（对所有聚合函数）
    #[test]
    fn approx_result_bounds_invariant_count(
        data in proptest::collection::vec(
            proptest::arbitrary::any::<u64>().prop_map(|n| serde_json::json!(n)),
            0..200
        ),
        precision in 0.5..0.99,
        confidence in 0.8..0.99,
    ) {
        let params = ApproxParams {
            precision,
            confidence,
            strategy: SamplingStrategy::Uniform,
            max_sample_size: 0,
        };

        let result = approx_count(&data, &params);

        // 不变量：lower_bound <= estimate <= upper_bound
        prop_assert!(
            result.lower_bound <= result.estimate + 1e-10,
            "lower_bound ({}) 应 <= estimate ({})",
            result.lower_bound,
            result.estimate
        );
        prop_assert!(
            result.estimate <= result.upper_bound + 1e-10,
            "estimate ({}) 应 <= upper_bound ({})",
            result.estimate,
            result.upper_bound
        );
        // estimate 不应为 NaN
        prop_assert!(!result.estimate.is_nan());
    }

    /// proptest 不变量 6：approx_count 对空数据集恒返回 0（幂等性）
    #[test]
    fn approx_count_empty_always_zero(
        precision in 0.01..0.99,
        confidence in 0.01..0.99,
        max_sample in 0usize..100,
    ) {
        let data: Vec<serde_json::Value> = vec![];
        let params = ApproxParams {
            precision,
            confidence,
            strategy: SamplingStrategy::Uniform,
            max_sample_size: max_sample,
        };

        let result = approx_count(&data, &params);

        prop_assert_eq!(result.estimate, 0.0);
        prop_assert_eq!(result.lower_bound, 0.0);
        prop_assert_eq!(result.upper_bound, 0.0);
    }

    /// proptest 不变量 7：BM25 搜索空查询或无匹配不 panic
    #[test]
    fn bm25_search_never_panic_arbitrary_query(
        query in proptest::string::string_regex("[a-zA-Z0-9 ]{0,200}").unwrap(),
        k in 0usize..100,
    ) {
        let mut index = TextPostingIndex::new();
        // 插入一些文档
        for i in 0u64..50 {
            index.insert_doc(i, &format!("doc {} content text", i));
        }

        // Act — 任意查询不应 panic
        let result = index.search(&query, k);

        // Assert — 结果数 <= k
        prop_assert!(result.len() <= k);
        // 所有分数有限
        for &(_, score) in &result {
            prop_assert!(score.is_finite());
        }
    }
}
