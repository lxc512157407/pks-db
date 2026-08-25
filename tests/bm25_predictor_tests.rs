#![cfg(feature = "fulltext")]
//! src/storage/bm25/predictor.rs QueryPredictor 覆盖率 + 不变量测试（铁律 16/17）。
//!
//! 聚焦既有测试未覆盖的**窗口淘汰分支**（`record` 超 window_size 时 pop_front +
//! 频次 saturating_sub 递减 + 归零移除，行 42-53），以及 predict_top_terms 的 k 边界、
//! 降序排序、likely_terms 上限。不变量测试与 tokenize 内部实现无关（仅依赖其确定性）。
//!
//! 单 token 小写 ASCII 查询下 tokenize 行为可预期（如 "alpha" → ["alpha"]）。

use pks_db::storage::bm25::QueryPredictor;
use proptest::prelude::*;

// ------------------------------------------------------------------------
// 1. record：窗口淘汰分支（行 42-53，既有测试未覆盖）
// ------------------------------------------------------------------------

/// window_size=2，记录 3 条单 token 查询 → 最早的 token 频次归零并被移除。
#[test]
fn record_evicts_oldest_when_window_exceeds_size() {
    // Arrange
    let mut p = QueryPredictor::new(2);
    // Act
    p.record("alpha");
    p.record("beta");
    p.record("gamma"); // window 已满(2) → 淘汰最早一条（alpha）
    // Assert — alpha 被淘汰；beta/gamma 仍在
    let terms: Vec<String> = p
        .predict_top_terms(10)
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    assert!(!terms.contains(&"alpha".to_string()), "alpha 应被窗口淘汰");
    assert!(terms.contains(&"beta".to_string()));
    assert!(terms.contains(&"gamma".to_string()));
}

/// 淘汰仅递减频次，不归零则保留：同一 token 在窗口内多次，淘汰一条只减 1。
#[test]
fn eviction_decrements_but_keeps_remaining_count() {
    // Arrange — alpha 占 2 个窗口位
    let mut p = QueryPredictor::new(2);
    p.record("alpha");
    p.record("alpha");
    // Act — 第三条 beta 触发淘汰最早一条 alpha（alpha: 2 → 1）
    p.record("beta");
    // Assert — alpha 频次递减到 1，仍存在
    let alpha_freq = p
        .predict_top_terms(10)
        .into_iter()
        .find(|(t, _)| t == "alpha")
        .map(|(_, c)| c);
    assert_eq!(alpha_freq, Some(1u32), "alpha 频次应递减到 1，而非移除");
}

/// 窗口恰好等于 window_size 时不淘汰（仅 > 时才淘汰，严格大于）。
#[test]
fn window_at_capacity_does_not_evict() {
    // Arrange
    let mut p = QueryPredictor::new(3);
    // Act — 记录恰好 3 条（== window_size，不触发淘汰）
    p.record("alpha");
    p.record("beta");
    p.record("gamma");
    // Assert — 三者频次均为 1
    let freqs: std::collections::HashMap<String, u32> =
        p.predict_top_terms(10).into_iter().collect();
    assert_eq!(freqs.get("alpha"), Some(&1));
    assert_eq!(freqs.get("beta"), Some(&1));
    assert_eq!(freqs.get("gamma"), Some(&1));
}

// ------------------------------------------------------------------------
// 2. record：频次累加 + 空查询
// ------------------------------------------------------------------------

/// 同一 token 多次记录 → 频次正确累加。
#[test]
fn record_accumulates_term_frequency() {
    let mut p = QueryPredictor::new(64);
    p.record("alpha");
    p.record("alpha");
    p.record("alpha");
    let freqs: std::collections::HashMap<String, u32> =
        p.predict_top_terms(10).into_iter().collect();
    assert_eq!(freqs.get("alpha"), Some(&3), "alpha 频次应为 3");
}

/// 空查询不产生 token，窗口推入空 vec，不增加任何频次。
#[test]
fn record_empty_query_adds_no_terms() {
    let mut p = QueryPredictor::new(64);
    p.record("");
    let terms = p.predict_top_terms(5);
    assert!(terms.is_empty(), "空查询不应产生任何 term");
}

// ------------------------------------------------------------------------
// 3. predict_top_terms：k 边界 + 降序
// ------------------------------------------------------------------------

/// k=0 → 空结果。
#[test]
fn predict_top_terms_k_zero_returns_empty() {
    let mut p = QueryPredictor::new(64);
    p.record("alpha");
    assert!(p.predict_top_terms(0).is_empty());
}

/// k 大于 distinct term 数 → 返回全部（不越界）。
#[test]
fn predict_top_terms_k_larger_than_distinct_returns_all() {
    let mut p = QueryPredictor::new(64);
    p.record("alpha");
    p.record("beta");
    let terms = p.predict_top_terms(100);
    assert_eq!(terms.len(), 2, "k 超过 distinct 应返回全部");
}

/// predict_top_terms 按频次降序。
#[test]
fn predict_top_terms_sorted_by_frequency_desc() {
    let mut p = QueryPredictor::new(64);
    // alpha×3, beta×1, gamma×2
    p.record("alpha");
    p.record("alpha");
    p.record("alpha");
    p.record("beta");
    p.record("gamma");
    p.record("gamma");
    let terms = p.predict_top_terms(3);
    assert_eq!(terms.len(), 3);
    let names: Vec<String> = terms.iter().map(|(t, _)| t.clone()).collect();
    assert_eq!(names, vec!["alpha", "gamma", "beta"], "应按频次降序");
    assert_eq!(terms[0].1, 3);
    assert_eq!(terms[1].1, 2);
    assert_eq!(terms[2].1, 1);
}

// ------------------------------------------------------------------------
// 4. likely_terms：上界 5
// ------------------------------------------------------------------------

/// likely_terms 至多返回 5 个。
#[test]
fn likely_terms_returns_at_most_five() {
    let mut p = QueryPredictor::new(64);
    for w in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        p.record(w);
    }
    assert!(p.likely_terms().len() <= 5, "likely_terms 至多 5");
}

/// 空预测器 → likely_terms 为空。
#[test]
fn likely_terms_empty_when_no_records() {
    let p = QueryPredictor::new(64);
    assert!(p.likely_terms().is_empty());
}

// ------------------------------------------------------------------------
// 5. proptest 不变量（与 tokenize 内部无关，仅依赖其确定性）
// ------------------------------------------------------------------------

const WORDS: &[&str] = &["alpha", "beta", "gamma", "delta", "epsilon", "zeta"];

/// 把索引序列映射成查询序列（每个索引取一个词）。
fn seq_to_queries(indices: &[u8]) -> Vec<&'static str> {
    indices
        .iter()
        .map(|&i| WORDS[(i as usize) % WORDS.len()])
        .collect()
}

proptest! {
    /// 不变量：predict_top_terms 的频次序列非递增（降序），且长度 ≤ k。
    #[test]
    fn predict_top_terms_frequency_is_non_increasing(seq in prop::collection::vec(0u8..6, 0..30)) {
        let mut p = QueryPredictor::new(64); // 大窗口，避免淘汰干扰排序不变量
        for q in seq_to_queries(&seq) {
            p.record(q);
        }
        for k in [0usize, 1, 3, 100] {
            let terms = p.predict_top_terms(k);
            prop_assert!(terms.len() <= k, "长度应 ≤ k={}", k);
            for w in terms.windows(2) {
                prop_assert!(
                    w[0].1 >= w[1].1,
                    "频次应非递增，但 {} < {}",
                    w[0].1,
                    w[1].1
                );
            }
        }
    }

    /// 不变量：likely_terms 至多 5 个，且每个都在已记录查询产生的 token 集合内。
    #[test]
    fn likely_terms_bounded_and_consistent(seq in prop::collection::vec(0u8..6, 0..30)) {
        let mut p = QueryPredictor::new(64);
        for q in seq_to_queries(&seq) {
            p.record(q);
        }
        let lt = p.likely_terms();
        prop_assert!(lt.len() <= 5, "likely_terms 至多 5");
        // 每个 term 必来自某个已记录词
        for t in &lt {
            let known = WORDS.iter().any(|w| *w == t);
            prop_assert!(known, "likely_term {:?} 不在已记录词集中", t);
        }
    }

    /// 不变量：确定性 —— 相同记录序列产生相同 predict_top_terms。
    #[test]
    fn predictor_is_deterministic(seq in prop::collection::vec(0u8..6, 0..30)) {
        let queries = seq_to_queries(&seq);
        let mut a = QueryPredictor::new(32);
        let mut b = QueryPredictor::new(32);
        for q in &queries {
            a.record(q);
            b.record(q);
        }
        prop_assert_eq!(a.predict_top_terms(10), b.predict_top_terms(10));
    }
}
