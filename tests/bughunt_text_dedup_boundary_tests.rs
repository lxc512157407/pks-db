//! BugHunt Round 01 — text_dedup 边界/异常驱动测试
//!
//! 目标：测出真实 bug。聚焦【边界】与【异常】维度。
//! 覆盖 OPH Sketch / TextDedupIndex 的退化输入：num_bins=0、空文本、
//! n-gram 边界、shingle_size=0、全空 bin、Jaccard 退化等。

use pks_db::storage::text_dedup::{
    OphConfig, OphSketch, TextDedupIndex, extract_shingles,
};

// =========================================================================
// BUG #2：num_bins=0 触发除零 panic
// -------------------------------------------------------------------------
// OphSketch::from_text 内 `hash % config.num_bins as u64`，当 num_bins=0 时
// 整数取模除数为 0 → panic("attempt to calculate the remainder with a divisor of zero")。
// 用户可自由构造 OphConfig { num_bins: 0, ... }，属于可达的异常输入。
// 期望：退化输入应被优雅处理（返回空 sketch 或规范化），而非 panic。
// =========================================================================

/// num_bins=0 + from_text 必须不 panic（当前源码 panic → 暴露 bug）。
#[test]
fn bughunt_from_text_zero_bins_must_not_panic() {
    let cfg = OphConfig {
        num_bins: 0,
        shingle_size: 3,
        threshold: 0.8,
    };
    // 用 catch_unwind 捕获，断言「不应 panic」。
    let result = std::panic::catch_unwind(|| OphSketch::from_text("hello world", &cfg, 1));
    assert!(
        result.is_ok(),
        "BUG: num_bins=0 时 from_text 触发除零 panic，应优雅处理"
    );
    let sketch = result.unwrap();
    // 退化语义：0 bin 的 sketch 应为空且行为确定。
    assert!(sketch.bins.is_empty());
}

/// num_bins=0 + TextDedupIndex::insert 必须不 panic。
#[test]
fn bughunt_index_insert_zero_bins_must_not_panic() {
    let cfg = OphConfig {
        num_bins: 0,
        shingle_size: 3,
        threshold: 0.8,
    };
    let mut idx = TextDedupIndex::new(cfg);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| idx.insert("some text")));
    assert!(
        result.is_ok(),
        "BUG: num_bins=0 时 TextDedupIndex::insert 触发除零 panic"
    );
}

// =========================================================================
// 边界：shingle_size / 文本长度退化
// =========================================================================

/// extract_shingles 空文本应返回单个空串（非 panic、非死循环）。
#[test]
fn bughunt_extract_shingles_empty_text() {
    let s = extract_shingles("", 3);
    assert_eq!(s, vec!["".to_string()]);
}

/// extract_shingles 文本短于 n：返回包含整段文本的单元素向量。
#[test]
fn bughunt_extract_shingles_shorter_than_n() {
    let s = extract_shingles("ab", 5);
    assert_eq!(s, vec!["ab".to_string()]);
}

/// extract_shingles 恰好等于 n：返回单个 shingle。
#[test]
fn bughunt_extract_shingles_equal_to_n() {
    let s = extract_shingles("abc", 3);
    assert_eq!(s, vec!["abc".to_string()]);
}

/// extract_shingles n=0：不应 panic，行为应确定（不产生无限空串）。
#[test]
fn bughunt_extract_shingles_zero_n_must_be_sane() {
    let s = extract_shingles("abc", 0);
    // 当前实现会生成 len+1 个空串；至少不应 panic。这里只断言有限且有界。
    assert!(s.len() <= 4, "n=0 不应产生过多 shingle: {}", s.len());
}

/// 多字节 UTF-8（中文）：byte len 与 char len 不同，shingle 按字符切分。
#[test]
fn bughunt_extract_shingles_multibyte_utf8() {
    // "你好世界" = 4 chars / 12 bytes，n=2 → 3 个 shingle
    let s = extract_shingles("你好世界", 2);
    assert_eq!(s.len(), 3);
    assert_eq!(s[0], "你好");
    assert_eq!(s[2], "世界");
}

// =========================================================================
// 边界：Jaccard 相似度退化场景
// =========================================================================

/// 两个全空 sketch（所有 bin=u64::MAX）的 Jaccard 应为 0.0（total=0），不 panic。
#[test]
fn bughunt_jaccard_both_all_empty_bins() {
    let a = OphSketch::new(4, 1);
    let b = OphSketch::new(4, 2);
    assert_eq!(a.jaccard_similarity(&b), 0.0);
}

/// 不同 bin 数量的两个 sketch：Jaccard 应回到 0.0（不 panic）。
#[test]
fn bughunt_jaccard_mismatched_bin_counts() {
    let a = OphSketch::new(4, 1);
    let b = OphSketch::new(8, 2);
    assert_eq!(a.jaccard_similarity(&b), 0.0);
}

/// 相同文本生成两个 sketch：Jaccard 应为 1.0（完全一致）。
#[test]
fn bughunt_jaccard_identical_text_is_one() {
    let cfg = OphConfig::default();
    let a = OphSketch::from_text("the quick brown fox", &cfg, 1);
    let b = OphSketch::from_text("the quick brown fox", &cfg, 2);
    let sim = a.jaccard_similarity(&b);
    assert!(
        sim > 0.999,
        "相同文本 Jaccard 应≈1.0，实际 {}",
        sim
    );
}

// =========================================================================
// 边界：densify 退化
// =========================================================================

/// 全空 sketch densify 后应仍全空（无可用非空 bin），不 panic。
#[test]
fn bughunt_densify_all_empty_noop() {
    let mut s = OphSketch::new(8, 1);
    s.densify();
    assert!(s.bins.iter().all(|&v| v == u64::MAX));
}

/// 空 sketch（num_bins=0）densify 不 panic。
#[test]
fn bughunt_densify_zero_bins_noop() {
    let mut s = OphSketch::new(0, 1);
    s.densify();
    assert!(s.bins.is_empty());
}

// =========================================================================
// 边界：TextDedupIndex 基本正确性
// =========================================================================

#[test]
fn bughunt_index_insert_identical_text_detected_as_duplicate() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    let (id1, dup1, _) = idx.insert("hello world this is a test");
    assert!(!dup1, "首次插入不应判重");
    let (_id2, dup2, dup_of) = idx.insert("hello world this is a test");
    assert!(dup2, "相同文本应判重");
    assert_eq!(dup_of, Some(id1));
}

#[test]
fn bughunt_index_find_near_duplicates_empty_index() {
    let idx = TextDedupIndex::new(OphConfig::default());
    let res = idx.find_near_duplicates("anything", 0.5, 10);
    assert!(res.is_empty(), "空索引查找应返回空");
}
