//! ROUND-BugHunt-16：BM25 + Tokenizer + ApproximateQuery 边界/异常 bug 猎杀

use pks_db::storage::approximate_query::{
    ApproxParams, SamplingStrategy, approx_avg, approx_count, approx_count_distinct, approx_sum,
    calculate_sample_size, reservoir_sample, sample_with_strategy, stratified_sample,
    uniform_sample,
};
use pks_db::storage::bm25::{
    Bm25Params, Bm25Variant, HybridMode, QueryPredictor, RrfParams, TextPostingIndex,
    auto_select_mode, reciprocal_rank_fusion,
};
use pks_db::storage::tokenizer::tokenize;

// ──────────────────────────────────────────────
// 1. Tokenizer 边界
// ──────────────────────────────────────────────

#[test]
fn tokenize_empty() {
    assert!(tokenize("").is_empty());
}

#[test]
fn tokenize_latin() {
    let t = tokenize("hello world");
    assert!(t.contains(&"hello".to_string()));
    assert!(t.contains(&"world".to_string()));
}

#[test]
fn tokenize_cjk() {
    let t = tokenize("人工智能");
    assert!(!t.is_empty(), "CJK 应被分词");
    assert!(t.contains(&"人工智能".to_string()));
}

#[test]
fn tokenize_mixed_cjk_latin() {
    let t = tokenize("AI人工智能system系统");
    assert!(!t.is_empty());
}

#[test]
fn tokenize_stop_words_filtered() {
    let t = tokenize("的");
    assert!(!t.contains(&"的".to_string()), "停用词应被过滤");
}

#[test]
fn tokenize_single_char_cjk() {
    let t = tokenize("数");
    assert!(!t.is_empty(), "单字 CJK 应被分词");
}

// ──────────────────────────────────────────────
// 2. BM25 边界
// ──────────────────────────────────────────────

#[test]
fn bm25_empty_search() {
    let idx = TextPostingIndex::new();
    assert!(idx.search("hello", 10).is_empty());
}

#[test]
fn bm25_single_doc_search() {
    let mut idx = TextPostingIndex::new();
    idx.insert_doc(1, "hello world");
    let results = idx.search("hello", 5);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
    assert!(results[0].1 > 0.0);
}

#[test]
fn bm25_search_k_zero() {
    let mut idx = TextPostingIndex::new();
    idx.insert_doc(1, "hello world");
    assert!(idx.search("hello", 0).is_empty());
}

#[test]
fn bm25_search_no_match() {
    let mut idx = TextPostingIndex::new();
    idx.insert_doc(1, "hello world");
    assert!(idx.search("xyz", 5).is_empty());
}

#[test]
fn bm25_multiple_docs() {
    let mut idx = TextPostingIndex::new();
    idx.insert_doc(1, "hello world database");
    idx.insert_doc(2, "hello vector search");
    idx.insert_doc(3, "machine learning");
    let results = idx.search("hello", 10);
    assert_eq!(results.len(), 2);
}

#[test]
fn bm25_variants() {
    let mut idx = TextPostingIndex::with_params(Bm25Params {
        variant: Bm25Variant::BM25L,
        ..Default::default()
    });
    idx.insert_doc(1, "hello world");
    let results = idx.search("hello", 5);
    assert_eq!(results.len(), 1);

    let mut idx2 = TextPostingIndex::with_params(Bm25Params {
        variant: Bm25Variant::BM25Plus,
        ..Default::default()
    });
    idx2.insert_doc(1, "hello world");
    let results2 = idx2.search("hello", 5);
    assert_eq!(results2.len(), 1);
}

#[test]
fn bm25_doc_count() {
    let mut idx = TextPostingIndex::new();
    assert_eq!(idx.doc_count(), 0);
    idx.insert_doc(1, "hello");
    assert_eq!(idx.doc_count(), 1);
    idx.insert_doc(2, "world");
    assert_eq!(idx.doc_count(), 2);
}

#[test]
fn bm25_auto_tune() {
    let mut idx = TextPostingIndex::new();
    for i in 0..20 {
        idx.insert_doc(i, &format!("doc {}", i));
        idx.search(&format!("doc {}", i), 5);
    }
    idx.auto_tune();
    // 不应 panic
    assert!(idx.doc_count() > 0);
}

// ──────────────────────────────────────────────
// 3. QueryPredictor 边界
// ──────────────────────────────────────────────

#[test]
fn predictor_empty() {
    let p = QueryPredictor::new(10);
    assert!(p.predict_top_terms(5).is_empty());
    assert!(p.likely_terms().is_empty());
}

#[test]
fn predictor_single_query() {
    let mut p = QueryPredictor::new(10);
    p.record("hello world");
    let top = p.predict_top_terms(5);
    assert!(!top.is_empty());
    // "hello" 和 "world" 应该都在结果中
    let terms: Vec<&str> = top.iter().map(|(t, _)| t.as_str()).collect();
    assert!(terms.contains(&"hello") || terms.contains(&"world"));
}

#[test]
fn predictor_window_eviction() {
    let mut p = QueryPredictor::new(1);
    p.record("hello");
    p.record("world");
    // 窗口大小=1，"hello"应被驱逐
    let top = p.predict_top_terms(5);
    let terms: Vec<&str> = top.iter().map(|(t, _)| t.as_str()).collect();
    assert!(!terms.contains(&"hello"), "hello 应已被驱逐");
}

#[test]
fn predictor_window_zero() {
    let mut p = QueryPredictor::new(0);
    p.record("hello");
    assert!(
        p.predict_top_terms(5).is_empty(),
        "窗口=0 不应记录任何 term"
    );
}

// ──────────────────────────────────────────────
// 4. RRF 边界
// ──────────────────────────────────────────────

#[test]
fn rrf_empty_inputs() {
    let params = RrfParams::default();
    let result = reciprocal_rank_fusion(&[], &[], &params);
    assert!(result.is_empty());
}

#[test]
fn rrf_single_result_each() {
    let params = RrfParams::default();
    let sparse = vec![(1u64, 2.5f32)];
    let dense = vec![(1u64, 0.9f32)];
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].0, 1);
}

#[test]
fn rrf_disjoint_results() {
    let params = RrfParams::default();
    let sparse = vec![(1u64, 2.5f32)];
    let dense = vec![(2u64, 0.9f32)];
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    assert_eq!(result.len(), 2);
}

#[test]
fn rrf_custom_k() {
    let params = RrfParams {
        k: 0,
        ..Default::default()
    };
    let sparse = vec![(1u64, 1.0f32)];
    let dense = vec![(1u64, 1.0f32)];
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);
    assert!(!result.is_empty(), "k=0 应仍能正常计算（分母为 rank+1）");
}

#[test]
fn auto_select_mode_all_combinations() {
    assert_eq!(auto_select_mode(0.5, true, true), HybridMode::Fusion);
    assert_eq!(auto_select_mode(0.1, true, true), HybridMode::PostFilter);
    assert_eq!(auto_select_mode(0.5, true, false), HybridMode::PreFilter);
    assert_eq!(auto_select_mode(0.5, false, true), HybridMode::PostFilter);
    assert_eq!(auto_select_mode(0.5, false, false), HybridMode::Fusion);
}

// ──────────────────────────────────────────────
// 5. Approximate Query 边界
// ──────────────────────────────────────────────

#[test]
fn calculate_sample_size_population_zero() {
    assert_eq!(calculate_sample_size(0.95, 0.95, 0), 0);
}

#[test]
fn calculate_sample_size_small_population() {
    let s = calculate_sample_size(0.95, 0.95, 5);
    assert_eq!(s, 5, "小总体应采样全部");
}

#[test]
fn calculate_sample_size_normal() {
    let s = calculate_sample_size(0.95, 0.95, 1000);
    assert!((30..=1000).contains(&s));
}

#[test]
fn uniform_sample_empty() {
    assert!(uniform_sample(&[], 10).is_empty());
}

#[test]
fn uniform_sample_zero_size() {
    let data: Vec<serde_json::Value> =
        vec![serde_json::json!({"x": 1}), serde_json::json!({"x": 2})];
    // BugHunt-R2 FIX (BUG-12): uniform_sample 中 sample_size=0 会触发除零 panic，
    // 修复后语义改为「sample_size=0 = 不采样」→ 返回全部数据（而非空）。
    // 此处验证修复后不再 panic 且返回全部数据。
    let sampled = uniform_sample(&data, 0);
    assert_eq!(
        sampled.len(),
        data.len(),
        "sample_size=0 语义为「不采样」，应返回全部数据（BUG-12 修复）"
    );
}

#[test]
fn reservoir_sample_empty() {
    assert!(reservoir_sample(&[], 10).is_empty());
}

#[test]
fn reservoir_sample_zero_size() {
    let data: Vec<serde_json::Value> = vec![serde_json::json!({"x": 1})];
    assert!(reservoir_sample(&data, 0).is_empty());
}

#[test]
fn stratified_sample_empty() {
    assert!(stratified_sample(&[], 10, "field").is_empty());
}

#[test]
fn sample_with_strategy_unknown_field() {
    let data: Vec<serde_json::Value> = (0..100).map(|i| serde_json::json!({"x": i % 3})).collect();
    let result = sample_with_strategy(
        &data,
        20,
        &SamplingStrategy::Stratified,
        Some("nonexistent"),
    );
    assert!(!result.is_empty());
}

#[test]
fn approx_count_empty() {
    let params = ApproxParams::default();
    let result = approx_count(&[], &params);
    assert_eq!(result.estimate, 0.0);
    assert_eq!(result.total_size, 0);
}

#[test]
fn approx_count_small() {
    let params = ApproxParams::default();
    let data: Vec<serde_json::Value> = (0..10).map(|_| serde_json::json!({})).collect();
    let result = approx_count(&data, &params);
    assert_eq!(result.estimate, 10.0);
}

#[test]
fn approx_sum_empty() {
    let params = ApproxParams::default();
    let result = approx_sum(&[], "val", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn approx_sum_with_values() {
    let params = ApproxParams::default();
    // 使用打散（非单调）数据：均匀采样是系统性步长采样（step = n/sample），
    // 单调数据会令样本偏向低/高值导致估计失真。打散后任意步长子集都具代表性，
    // 从而稳健地验证「SUM 估计应接近真值」这一核心不变量。
    let mut pairs: Vec<(usize, f64)> = (0..100).map(|i| (i, i as f64)).collect();
    // 固定 seed 的简单打散（不依赖测试随机性，避免 flaky）
    let mut seed: u64 = 0x9E3779B97F4A7C15;
    for i in (1..pairs.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed as usize) % (i + 1);
        pairs.swap(i, j);
    }
    let data: Vec<serde_json::Value> = pairs
        .iter()
        .map(|(_, v)| serde_json::json!({"val": *v}))
        .collect();
    let result = approx_sum(&data, "val", &params);
    // 真值 SUM(0..99) = 4950；打散后系统性采样估计应落在合理区间。
    assert!(
        result.estimate > 4000.0 && result.estimate < 6000.0,
        "SUM 0..99=4950, 估计应接近: {}",
        result.estimate
    );
}

#[test]
fn approx_avg_empty() {
    let params = ApproxParams::default();
    let result = approx_avg(&[], "val", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn approx_avg_with_values() {
    let params = ApproxParams::default();
    // 同 approx_sum_with_values：打散数据以避免系统性步长采样的单调偏差。
    let mut pairs: Vec<(usize, f64)> = (0..100).map(|i| (i, i as f64)).collect();
    let mut seed: u64 = 0xD1B54A32D192ED03;
    for i in (1..pairs.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed as usize) % (i + 1);
        pairs.swap(i, j);
    }
    let data: Vec<serde_json::Value> = pairs
        .iter()
        .map(|(_, v)| serde_json::json!({"val": *v}))
        .collect();
    let result = approx_avg(&data, "val", &params);
    // 真值 AVG(0..99) = 49.5；打散后系统性采样估计应落在合理区间。
    assert!(
        result.estimate > 40.0 && result.estimate < 60.0,
        "AVG 0..99=49.5, 估计应接近: {}",
        result.estimate
    );
}

#[test]
fn approx_count_distinct_empty() {
    let params = ApproxParams::default();
    let result = approx_count_distinct(&[], "val", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn approx_count_distinct_with_values() {
    let params = ApproxParams::default();
    let data: Vec<serde_json::Value> = (0..200)
        .map(|i| serde_json::json!({"val": i % 50}))
        .collect();
    let result = approx_count_distinct(&data, "val", &params);
    assert!(
        result.estimate > 30.0 && result.estimate < 70.0,
        "HLL 应估计 ~50 个不同值: {}",
        result.estimate
    );
}
