//! OPH 文本去重 —— 覆盖率驱动集成测试
//!
//! 被测模块：`src/storage/text_dedup.rs`（One Permutation Hashing 近似去重）。
//!
//! 设计要点（铁律 16/17）：
//! - 全部通过 public API 测试（OphConfig/OphSketch/TextDedupIndex/extract_shingles/
//!   build_*_response），不依赖私有状态。
//! - AAA 三段式 + 行为描述命名（无 `test_` 前缀）+ 精确断言。
//! - proptest 锁定核心不变量：Jaccard 对称/自似为 1/∈[0,1]、shingle 计数公式、
//!   from_text 确定性、相同文本必判重、find 结果降序。
//!
//! 注：原 `src/storage/text_dedup_tests.rs` 是孤儿死文件（无 mod 引用、从未编译），
//! 测试语义均与现源码一致（未揭示丢失功能），按铁律 16 删除并以此文件替代。

use pks_db::storage::text_dedup::{
    OphConfig, OphSketch, TextDedupIndex, build_dedup_check_response, build_dedup_find_response,
    extract_shingles,
};
use proptest::prelude::*;

/// 通用测试配置：少量 bin 加速，阈值适中。
fn cfg(num_bins: usize, threshold: f64) -> OphConfig {
    OphConfig {
        num_bins,
        shingle_size: 3,
        threshold,
    }
}

// ===========================================================================
// 配置与构造
// ===========================================================================

/// `OphConfig::default()` 的字段须为文档值（128/3/0.8）。
#[test]
fn config_default_has_documented_values() {
    // Act
    let c = OphConfig::default();

    // Assert
    assert_eq!(c.num_bins, 128);
    assert_eq!(c.shingle_size, 3);
    assert!((c.threshold - 0.8).abs() < 1e-12);
}

/// `OphSketch::new` 所有 bin 初始化为 u64::MAX（空哨），doc_id 保留。
#[test]
fn sketch_new_initializes_all_bins_to_max() {
    // Act
    let s = OphSketch::new(64, 42);

    // Assert
    assert_eq!(s.bins.len(), 64);
    assert_eq!(s.doc_id, 42);
    assert!(s.bins.iter().all(|&v| v == u64::MAX));
}

/// 0 个 bin 的边界：空 bins 向量。
#[test]
fn sketch_new_zero_bins_yields_empty_vec() {
    // Act
    let s = OphSketch::new(0, 1);

    // Assert
    assert!(s.bins.is_empty());
}

// ===========================================================================
// from_text 与 shingle 提取
// ===========================================================================

/// 相同文本生成相同 sketch（确定性）。
#[test]
fn from_text_is_deterministic_for_identical_input() {
    // Arrange
    let c = cfg(32, 0.8);

    // Act
    let a = OphSketch::from_text("hello world", &c, 1);
    let b = OphSketch::from_text("hello world", &c, 2);

    // Assert — bins 相同（doc_id 不同）
    assert_eq!(a.bins, b.bins);
    assert_ne!(a.doc_id, b.doc_id);
}

/// 空文本至多占用 1 个 bin（extract_shingles 返回单个空串 shingle）。
#[test]
fn from_text_empty_occupies_at_most_one_bin() {
    // Arrange
    let c = cfg(32, 0.8);

    // Act
    let s = OphSketch::from_text("", &c, 1);

    // Assert
    let occupied = s.bins.iter().filter(|&&v| v != u64::MAX).count();
    assert!(occupied <= 1, "空文本最多占 1 个 bin，实际 {}", occupied);
}

/// 满窗口：chars.len() == n 恰好一个 shingle。
#[test]
fn extract_shingles_exact_window_length() {
    assert_eq!(extract_shingles("abc", 3), vec!["abc".to_string()]);
}

/// 满窗口滑动：多个 shingle。
#[test]
fn extract_shingles_slides_full_window() {
    assert_eq!(
        extract_shingles("abcd", 3),
        vec!["abc".to_string(), "bcd".to_string()]
    );
}

/// 文本字节长度 ≥ n 但字符数 < n（多字节 emoji）→ 返回整段（覆盖第二分支）。
#[test]
fn extract_shingles_multibyte_fewer_chars_than_bytes_returns_whole() {
    // Arrange — "🚀🚀" 是 2 个 char / 8 字节，n=3：byte len 通过、char len 不过
    // Act
    let sh = extract_shingles("🚀🚀", 3);

    // Assert — 回退为整段
    assert_eq!(sh, vec!["🚀🚀".to_string()]);
}

/// 空串 → 单个空 shingle。
#[test]
fn extract_shingles_empty_string() {
    assert_eq!(extract_shingles("", 3), vec!["".to_string()]);
}

// ===========================================================================
// Jaccard 相似度
// ===========================================================================

/// 自相似 = 1.0（非空 sketch）。
#[test]
fn jaccard_self_similarity_is_one() {
    // Arrange
    let c = cfg(32, 0.8);
    let s = OphSketch::from_text("the quick brown fox", &c, 1);

    // Act & Assert
    assert!((s.jaccard_similarity(&s) - 1.0).abs() < 1e-12);
}

/// Jaccard 对称：sim(a,b) == sim(b,a)。
#[test]
fn jaccard_is_symmetric() {
    // Arrange
    let c = cfg(32, 0.8);
    let a = OphSketch::from_text("machine learning rocks", &c, 1);
    let b = OphSketch::from_text("machine learning rules", &c, 2);

    // Act
    let ab = a.jaccard_similarity(&b);
    let ba = b.jaccard_similarity(&a);

    // Assert
    assert!(
        (ab - ba).abs() < 1e-12,
        "sim(a,b)={} 应等于 sim(b,a)={}",
        ab,
        ba
    );
}

/// 完全不同文本相似度低。
#[test]
fn jaccard_disjoint_texts_is_low() {
    // Arrange
    let c = cfg(64, 0.8);
    let a = OphSketch::from_text("hello world foo bar", &c, 1);
    let b = OphSketch::from_text("completely different text here", &c, 2);

    // Act
    let sim = a.jaccard_similarity(&b);

    // Assert
    assert!(sim < 0.5, "不同文本相似度应 < 0.5，实际 {}", sim);
}

/// bin 数不同 → 返回 0.0（覆盖长度不匹配早返回）。
#[test]
fn jaccard_mismatched_bin_counts_returns_zero() {
    // Arrange — 两个未填充 sketch，bin 数不同
    let a = OphSketch::new(8, 1);
    let b = OphSketch::new(16, 2);

    // Act & Assert
    assert_eq!(a.jaccard_similarity(&b), 0.0);
    assert_eq!(b.jaccard_similarity(&a), 0.0);
}

/// 两边全空 bin（都为 u64::MAX）→ total=0 → 返回 0.0（覆盖 total==0 分支）。
#[test]
fn jaccard_all_empty_bins_returns_zero() {
    // Arrange
    let a = OphSketch::new(8, 1);
    let b = OphSketch::new(8, 2);

    // Act & Assert
    assert_eq!(a.jaccard_similarity(&b), 0.0);
}

// ===========================================================================
// densify
// ===========================================================================

/// densify 填充所有空 bin（存在非空 bin 时）。
#[test]
fn densify_fills_empty_bins_when_non_empty_exists() {
    // Arrange — 短文本产生空 bin
    let c = OphConfig {
        num_bins: 8,
        shingle_size: 2,
        threshold: 0.8,
    };
    let mut s = OphSketch::from_text("ab", &c, 1);
    let empty_before = s.bins.iter().filter(|&&v| v == u64::MAX).count();
    assert!(empty_before > 0, "前置：短文本应有空 bin");

    // Act
    s.densify();

    // Assert
    let empty_after = s.bins.iter().filter(|&&v| v == u64::MAX).count();
    assert_eq!(empty_after, 0, "densify 后不应有空 bin");
}

/// densify 不改变已非空的 bin。
#[test]
fn densify_preserves_non_empty_bins() {
    // Arrange
    let c = cfg(16, 0.8);
    let mut s = OphSketch::from_text("the quick brown fox jumps", &c, 1);
    let before: Vec<u64> = s.bins.clone();

    // Act
    s.densify();

    // Assert — 非空 bin 值不变
    for (i, (b, a)) in before.iter().zip(s.bins.iter()).enumerate() {
        if *b != u64::MAX {
            assert_eq!(*a, *b, "非空 bin {} 被篡改", i);
        }
    }
}

/// 全空 sketch densify 为 no-op（覆盖 has_non_empty=false 早返回）。
#[test]
fn densify_all_empty_is_noop() {
    // Arrange
    let mut s = OphSketch::new(8, 1);

    // Act
    s.densify();

    // Assert — 仍全空
    assert!(s.bins.iter().all(|&v| v == u64::MAX));
}

/// densify 幂等：二次 densify 不改变结果。
#[test]
fn densify_is_idempotent() {
    // Arrange
    let c = cfg(8, 0.8);
    let mut s = OphSketch::from_text("short", &c, 1);
    s.densify();
    let once: Vec<u64> = s.bins.clone();

    // Act
    s.densify();

    // Assert
    assert_eq!(s.bins, once);
}

// ===========================================================================
// TextDedupIndex
// ===========================================================================

/// 新索引为空。
#[test]
fn index_starts_empty() {
    let idx = TextDedupIndex::new(OphConfig::default());
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
}

/// 插入互异文本：递增 doc_id、不判重、计数递增。
#[test]
fn insert_unique_assigns_increasing_ids_and_counts() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(64, 0.9));

    // Act
    let (id1, dup1, _) = idx.insert("alpha document");
    let (id2, dup2, _) = idx.insert("beta gamma delta");

    // Assert
    assert!(!dup1);
    assert!(!dup2);
    assert_ne!(id1, id2);
    assert_eq!(idx.len(), 2);
}

/// 插入相同文本：判重、dup_of 指向首个、不存储（计数不增）。
#[test]
fn insert_identical_text_detected_as_duplicate() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(64, 0.7));
    let text = "人工智能技术在近年来取得了突破性进展";
    let (first_id, _, _) = idx.insert(text);

    // Act
    let (second_id, is_dup, dup_of) = idx.insert(text);

    // Assert
    assert!(is_dup);
    assert_eq!(dup_of, Some(first_id));
    assert_ne!(first_id, second_id, "重复插入仍分配新 doc_id");
    assert_eq!(idx.len(), 1, "重复文本不应入库");
}

/// 近似文本（高于阈值）判重。
#[test]
fn insert_near_duplicate_above_threshold_detected() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(256, 0.7));
    let t1 = "北京是中国的首都，拥有悠久的历史和丰富的文化遗产";
    let t2 = "北京是中国的首都，拥有悠久历史和丰富的文化遗产";
    let (id1, dup1, _) = idx.insert(t1);
    assert!(!dup1);

    // Act
    let (_, dup2, dup_of2) = idx.insert(t2);

    // Assert
    assert!(dup2, "近似文本应判重");
    assert_eq!(dup_of2, Some(id1));
}

/// 完全不同文本不判重。
#[test]
fn insert_below_threshold_not_duplicate() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(64, 0.8));
    idx.insert("机器学习是人工智能的核心");

    // Act
    let (_, dup, _) = idx.insert("今天天气真好适合出去玩");

    // Assert
    assert!(!dup);
}

/// find 返回结果按相似度降序。
#[test]
fn find_near_duplicates_returns_descending_by_similarity() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(128, 0.3));
    idx.insert("机器学习是人工智能的核心技术");
    idx.insert("深度学习是机器学习的重要分支");
    idx.insert("今天天气真好适合出去玩");

    // Act
    let results = idx.find_near_duplicates("机器学习是人工智能的核心技术", 0.3, 10);

    // Assert — 降序
    assert!(results.iter().all(|(_, s)| *s >= 0.3));
    for w in results.windows(2) {
        assert!(w[0].1 >= w[1].1, "结果应降序：{} 后跟 {}", w[0].1, w[1].1);
    }
}

/// find 尊重 top_k 截断。
#[test]
fn find_near_duplicates_respects_top_k() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(128, 0.2));
    idx.insert("机器学习是人工智能的核心技术");
    idx.insert("深度学习是机器学习的重要分支");
    idx.insert("人工智能与机器学习密切相关");

    // Act
    let results = idx.find_near_duplicates("机器学习是人工智能", 0.2, 2);

    // Assert
    assert!(results.len() <= 2);
}

/// find 在空索引返回空。
#[test]
fn find_near_duplicates_empty_index_returns_empty() {
    // Arrange
    let idx = TextDedupIndex::new(cfg(64, 0.5));

    // Act & Assert
    assert!(idx.find_near_duplicates("anything", 0.5, 10).is_empty());
}

/// find 查询自身已入库文档 → 相似度 1.0 且包含。
#[test]
fn find_near_duplicates_self_match_is_full_similarity() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(64, 0.5));
    idx.insert("a distinctive document about rust programming");

    // Act
    let results =
        idx.find_near_duplicates("a distinctive document about rust programming", 0.5, 10);

    // Assert — 至少一个 1.0
    assert!(
        results.iter().any(|(_, s)| (*s - 1.0).abs() < 1e-12),
        "应含自匹配 1.0"
    );
}

/// remove 已存在文档返回 true 并递减计数。
#[test]
fn remove_existing_returns_true_and_decrements() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(64, 0.8));
    let (id, _, _) = idx.insert("some text");
    assert_eq!(idx.len(), 1);

    // Act & Assert
    assert!(idx.remove(id));
    assert_eq!(idx.len(), 0);
}

/// remove 不存在文档返回 false。
#[test]
fn remove_nonexistent_returns_false() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(64, 0.8));

    // Act & Assert
    assert!(!idx.remove(999));
}

/// remove 后该文档不再被 find 命中。
#[test]
fn removed_doc_no_longer_found() {
    // Arrange
    let mut idx = TextDedupIndex::new(cfg(64, 0.3));
    let (id, _, _) = idx.insert("unique searchable text here");
    idx.remove(id);

    // Act
    let results = idx.find_near_duplicates("unique searchable text here", 0.3, 10);

    // Assert — 已删，不命中
    assert!(results.iter().all(|(d, _)| *d != id));
    assert!(results.is_empty(), "删除后不应再命中");
}

// ===========================================================================
// 响应构造
// ===========================================================================

/// dedup_check 响应字段精确。
#[test]
fn build_dedup_check_response_shape() {
    // Act
    let resp = build_dedup_check_response("articles", 7, true, Some(3));

    // Assert
    assert_eq!(resp["table"], "articles");
    assert_eq!(resp["doc_id"], 7);
    assert_eq!(resp["is_duplicate"], true);
    assert_eq!(resp["duplicate_of"], 3);
}

/// dedup_check 非重复时 duplicate_of 为 null。
#[test]
fn build_dedup_check_response_unique_has_null_duplicate_of() {
    let resp = build_dedup_check_response("articles", 1, false, None);
    assert_eq!(resp["doc_id"], 1);
    assert_eq!(resp["is_duplicate"], false);
    assert!(resp["duplicate_of"].is_null());
}

/// dedup_find 响应 count 与 similarity 四舍五入到 4 位。
#[test]
fn build_dedup_find_response_count_and_rounding() {
    // Act — 0.8234567 应四舍五入到 0.8235
    let resp = build_dedup_find_response("articles", &[(1, 0.8234567_f64), (2, 0.5)]);

    // Assert
    assert_eq!(resp["table"], "articles");
    assert_eq!(resp["count"], 2);
    // similarity 经 (s*10000).round()/10000
    let s0 = resp["matches"][0]["similarity"].as_f64().unwrap();
    assert!(
        (s0 - 0.8235).abs() < 1e-12,
        "应四舍五入到 0.8235，实际 {}",
        s0
    );
    assert_eq!(resp["matches"][0]["doc_id"], 1);
}

/// dedup_find 空结果。
#[test]
fn build_dedup_find_response_empty() {
    let resp = build_dedup_find_response("articles", &[]);
    assert_eq!(resp["count"], 0);
}

// ===========================================================================
// proptest 不变量
// ===========================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// 不变量：Jaccard 对称 sim(a,b) == sim(b,a)。
    #[test]
    fn prop_jaccard_symmetric(a in ".{1,40}", b in ".{1,40}") {
        let c = cfg(32, 0.8);
        let sa = OphSketch::from_text(&a, &c, 1);
        let sb = OphSketch::from_text(&b, &c, 2);
        let ab = sa.jaccard_similarity(&sb);
        let ba = sb.jaccard_similarity(&sa);
        prop_assert!((ab - ba).abs() < 1e-9, "不对称: {} vs {}", ab, ba);
    }

    /// 不变量：自相似为 1.0（非空 sketch）。
    #[test]
    fn prop_jaccard_self_is_one(text in ".{3,60}") {
        let c = cfg(32, 0.8);
        let s = OphSketch::from_text(&text, &c, 1);
        let sim = s.jaccard_similarity(&s);
        // 仅当至少一个非空 bin 时才保证 1.0；空文本可能全空 → sim 0.0（跳过）
        let has_non_empty = s.bins.iter().any(|&v| v != u64::MAX);
        if has_non_empty {
            prop_assert!((sim - 1.0).abs() < 1e-9, "自似应为 1.0，实际 {}", sim);
        }
    }

    /// 不变量：Jaccard ∈ [0,1]。
    #[test]
    fn prop_jaccard_in_unit_range(a in ".{1,40}", b in ".{1,40}") {
        let c = cfg(32, 0.8);
        let sa = OphSketch::from_text(&a, &c, 1);
        let sb = OphSketch::from_text(&b, &c, 2);
        let sim = sa.jaccard_similarity(&sb);
        prop_assert!((0.0..=1.0).contains(&sim), "sim {} 越界", sim);
    }

    /// 不变量：from_text 确定性（同输入同 sketch）。
    #[test]
    fn prop_from_text_deterministic(text in ".{0,60}") {
        let c = cfg(32, 0.8);
        let s1 = OphSketch::from_text(&text, &c, 1);
        let s2 = OphSketch::from_text(&text, &c, 2);
        prop_assert_eq!(s1.bins, s2.bins);
    }

    /// 不变量：相同文本插入必判重。
    #[test]
    fn prop_identical_insert_is_duplicate(text in ".{5,60}") {
        let mut idx = TextDedupIndex::new(cfg(64, 0.5));
        let _ = idx.insert(&text);
        let (_, is_dup, dup_of) = idx.insert(&text);
        prop_assert!(is_dup, "相同文本应判重");
        prop_assert!(dup_of.is_some());
    }

    /// 不变量：find 结果按相似度降序。
    #[test]
    fn prop_find_results_descending(
        docs in prop::collection::vec(".{5,40}", 1..8),
        query in ".{5,40}",
    ) {
        let mut idx = TextDedupIndex::new(cfg(64, 0.0)); // 阈值 0 收集所有
        for d in &docs {
            idx.insert(d);
        }
        let results = idx.find_near_duplicates(&query, 0.0, 100);
        for w in results.windows(2) {
            prop_assert!(w[0].1 >= w[1].1, "应降序: {} ≥ {}", w[0].1, w[1].1);
        }
    }

    /// 不变量：extract_shingles 数量公式。
    #[test]
    fn prop_shingle_count(text in ".{0,40}", n in 1usize..=5) {
        let sh = extract_shingles(&text, n);
        let nchars = text.chars().count();
        let expected = if nchars < n { 1 } else { nchars - n + 1 };
        prop_assert_eq!(sh.len(), expected);
    }
}
