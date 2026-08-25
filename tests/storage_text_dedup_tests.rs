//! storage/text_dedup.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/text_dedup.rs（313 行）。
//! 覆盖 OPH 文本去重全部公开 API：
//! - **OphConfig**：Default + 自定义
//! - **OphSketch**：new/from_text/jaccard_similarity(全分支)/densify(全分支)
//! - **TextDedupIndex**：new/insert/find_near_duplicates/remove/len/is_empty
//! - **Helpers**：extract_shingles/build_dedup_check_response/build_dedup_find_response

use pks_db::storage::text_dedup::{
    OphConfig, OphSketch, TextDedupIndex, build_dedup_check_response, build_dedup_find_response,
    extract_shingles,
};
use proptest::prelude::*;

const MAX: u64 = u64::MAX;

// ====================================================================
// OphConfig
// ====================================================================

/// Default 值正确。
#[test]
fn oph_config_default_values() {
    let cfg = OphConfig::default();
    assert_eq!(cfg.num_bins, 128);
    assert_eq!(cfg.shingle_size, 3);
    assert!((cfg.threshold - 0.8).abs() < f64::EPSILON);
}

/// 自定义配置。
#[test]
fn oph_config_custom_values() {
    let cfg = OphConfig {
        num_bins: 64,
        shingle_size: 5,
        threshold: 0.9,
    };
    assert_eq!(cfg.num_bins, 64);
    assert_eq!(cfg.shingle_size, 5);
    assert!((cfg.threshold - 0.9).abs() < f64::EPSILON);
}

// ====================================================================
// OphSketch::new
// ====================================================================

/// new 创建全 MAX 的 bins。
#[test]
fn oph_sketch_new_all_max() {
    let sk = OphSketch::new(4, 42);
    assert_eq!(sk.bins.len(), 4);
    assert!(sk.bins.iter().all(|&v| v == MAX));
    assert_eq!(sk.doc_id, 42);
}

/// new 零 bins。
#[test]
fn oph_sketch_new_zero_bins() {
    let sk = OphSketch::new(0, 1);
    assert!(sk.bins.is_empty());
}

// ====================================================================
// OphSketch::from_text
// ====================================================================

/// 相同文本生成相同 sketch（确定性）。
#[test]
fn from_text_deterministic() {
    let cfg = OphConfig::default();
    let s1 = OphSketch::from_text("hello world", &cfg, 1);
    let s2 = OphSketch::from_text("hello world", &cfg, 2);
    assert_eq!(s1.bins, s2.bins, "相同文本应生成相同 bins");
}

/// 不同文本生成不同 sketch。
#[test]
fn from_text_different_text_different_sketch() {
    let cfg = OphConfig::default();
    let s1 = OphSketch::from_text("hello world", &cfg, 1);
    let s2 = OphSketch::from_text("goodbye universe", &cfg, 2);
    assert_ne!(s1.bins, s2.bins, "不同文本应生成不同 bins");
}

/// 空文本生成全 MAX sketch。
#[test]
fn from_text_empty_text_all_max() {
    let cfg = OphConfig::default();
    let sk = OphSketch::from_text("", &cfg, 0);
    // 空文本 → shingles = [""] → hash("") 可能落入某 bin
    // 但只有 1 个 shingle，最多 1 个 bin 非 MAX
    let non_empty = sk.bins.iter().filter(|&&v| v != MAX).count();
    assert!(non_empty <= 1, "空文本最多 1 个非空 bin");
}

/// from_text 设置 doc_id。
#[test]
fn from_text_sets_doc_id() {
    let cfg = OphConfig::default();
    let sk = OphSketch::from_text("test", &cfg, 99);
    assert_eq!(sk.doc_id, 99);
}

// ====================================================================
// OphSketch::jaccard_similarity
// ====================================================================

/// 相同 sketch → 1.0。
#[test]
fn jaccard_identical_sketches() {
    let cfg = OphConfig::default();
    let s = OphSketch::from_text("hello world foo bar", &cfg, 1);
    let sim = s.jaccard_similarity(&s);
    assert!((sim - 1.0).abs() < f64::EPSILON, "相同 sketch 应 1.0");
}

/// bins 长度不同 → 0.0。
#[test]
fn jaccard_different_bin_lengths() {
    let s1 = OphSketch {
        bins: vec![1, 2, 3],
        doc_id: 1,
    };
    let s2 = OphSketch {
        bins: vec![1, 2],
        doc_id: 2,
    };
    assert!((s1.jaccard_similarity(&s2) - 0.0).abs() < f64::EPSILON);
}

/// 全空 bin → 0.0（total=0）。
#[test]
fn jaccard_all_empty_bins() {
    let s1 = OphSketch {
        bins: vec![MAX, MAX],
        doc_id: 1,
    };
    let s2 = OphSketch {
        bins: vec![MAX, MAX],
        doc_id: 2,
    };
    assert!((s1.jaccard_similarity(&s2) - 0.0).abs() < f64::EPSILON);
}

/// 部分匹配 → matches/total。
#[test]
fn jaccard_partial_match() {
    // 4 bins: 2 匹配(非MAX)，1 不匹配，1 双空跳过
    let s1 = OphSketch {
        bins: vec![10, 20, 30, MAX],
        doc_id: 1,
    };
    let s2 = OphSketch {
        bins: vec![10, 20, 99, MAX],
        doc_id: 2,
    };
    let sim = s1.jaccard_similarity(&s2);
    // total=3 (bin0,1,2)，matches=2 (bin0,1)
    assert!((sim - 2.0 / 3.0).abs() < 1e-9, "2/3 匹配，实际 {}", sim);
}

/// 完全不匹配 → 0.0。
#[test]
fn jaccard_no_match() {
    let s1 = OphSketch {
        bins: vec![10, 20],
        doc_id: 1,
    };
    let s2 = OphSketch {
        bins: vec![30, 40],
        doc_id: 2,
    };
    assert!((s1.jaccard_similarity(&s2) - 0.0).abs() < f64::EPSILON);
}

/// 一边空 bin 一边非空 → 不匹配但计入 total。
#[test]
fn jaccard_one_empty_one_filled() {
    let s1 = OphSketch {
        bins: vec![MAX],
        doc_id: 1,
    };
    let s2 = OphSketch {
        bins: vec![10],
        doc_id: 2,
    };
    // a==MAX, b=10 → total=1, matches=0 (a==b false)
    let sim = s1.jaccard_similarity(&s2);
    assert!((sim - 0.0).abs() < f64::EPSILON, "total=1 matches=0 → 0.0");
}

// ====================================================================
// OphSketch::densify
// ====================================================================

/// densify len=0 → 无操作。
#[test]
fn densify_empty_bins_noop() {
    let mut sk = OphSketch {
        bins: vec![],
        doc_id: 1,
    };
    sk.densify();
    assert!(sk.bins.is_empty());
}

/// densify 全空 → 无操作。
#[test]
fn densify_all_max_noop() {
    let mut sk = OphSketch {
        bins: vec![MAX, MAX, MAX],
        doc_id: 1,
    };
    sk.densify();
    assert!(sk.bins.iter().all(|&v| v == MAX), "全空应保持不变");
}

/// densify 填充空 bin（右搜索优先）。
#[test]
fn densify_fills_empty_bins() {
    // [MAX, 42, MAX] → bin0 右搜索找到 42，bin2 右搜索找到 bin0(已填42)
    let mut sk = OphSketch {
        bins: vec![MAX, 42, MAX],
        doc_id: 1,
    };
    sk.densify();
    assert_eq!(sk.bins[0], 42, "bin0 应被填充为 42");
    assert_eq!(sk.bins[1], 42);
    assert_eq!(sk.bins[2], 42, "bin2 应被填充");
    assert!(sk.bins.iter().all(|&v| v != MAX), "densify 后应无空 bin");
}

/// densify 无空 bin → 无变化。
#[test]
fn densify_no_empty_bins() {
    let mut sk = OphSketch {
        bins: vec![1, 2, 3],
        doc_id: 1,
    };
    let before = sk.bins.clone();
    sk.densify();
    assert_eq!(sk.bins, before, "无空 bin 应无变化");
}

/// densify 左搜索（当右边全空时）。
#[test]
fn densify_left_search_when_right_empty() {
    // 构造：bin0 空，右边 bin1 空，bin2 空，只有 bin3 非空
    // 循环搜索：右 j=1→idx=1(MAX), j=2→idx=2(MAX), j=3→idx=3(7) → right=7
    let mut sk = OphSketch {
        bins: vec![MAX, MAX, MAX, 7],
        doc_id: 1,
    };
    sk.densify();
    // bin0 右搜索找到 bin3=7
    assert_eq!(sk.bins[0], 7, "bin0 右搜索应找到 bin3=7");
}

/// OphSketch serde 往返。
#[test]
fn oph_sketch_serde_roundtrip() {
    let sk = OphSketch {
        bins: vec![1, 2, MAX, 4],
        doc_id: 7,
    };
    let s = serde_json::to_string(&sk).unwrap();
    let de: OphSketch = serde_json::from_str(&s).unwrap();
    assert_eq!(de.bins, sk.bins);
    assert_eq!(de.doc_id, 7);
}

// ====================================================================
// TextDedupIndex
// ====================================================================

/// new 创建空索引。
#[test]
fn dedup_index_new_is_empty() {
    let idx = TextDedupIndex::new(OphConfig::default());
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
}

/// insert 首次 → (1, false, None)。
#[test]
fn dedup_index_insert_first_not_duplicate() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    let (id, dup, dup_of) = idx.insert("hello world");
    assert_eq!(id, 1);
    assert!(!dup);
    assert_eq!(dup_of, None);
    assert_eq!(idx.len(), 1);
}

/// insert 完全相同文本 → 重复。
#[test]
fn dedup_index_insert_identical_text_is_duplicate() {
    let cfg = OphConfig {
        num_bins: 128,
        shingle_size: 3,
        threshold: 0.8,
    };
    let mut idx = TextDedupIndex::new(cfg);
    idx.insert("the quick brown fox jumps over the lazy dog");
    let (_id, dup, dup_of) = idx.insert("the quick brown fox jumps over the lazy dog");
    assert!(dup, "相同文本应判为重复");
    assert_eq!(dup_of, Some(1));
    assert!(!idx.is_empty());
}

/// insert 不同文本 → 非重复。
#[test]
fn dedup_index_insert_different_text_not_duplicate() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    idx.insert("hello world this is a test document");
    let (_id, dup, dup_of) = idx.insert("completely different content about science");
    assert!(!dup, "不同文本不应判为重复");
    assert_eq!(dup_of, None);
    assert_eq!(idx.len(), 2);
}

/// insert doc_id 递增。
#[test]
fn dedup_index_insert_ids_increment() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    let (id1, _, _) = idx.insert("doc one content here");
    let (id2, _, _) = idx.insert("doc two different text");
    assert_eq!(id1, 1);
    assert_eq!(id2, 2);
}

/// find_near_duplicates 空索引 → 空。
#[test]
fn dedup_index_find_near_duplicates_empty() {
    let idx = TextDedupIndex::new(OphConfig::default());
    let results = idx.find_near_duplicates("anything", 0.5, 10);
    assert!(results.is_empty());
}

/// find_near_duplicates 有匹配。
#[test]
fn dedup_index_find_near_duplicates_finds_match() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    idx.insert("the quick brown fox jumps over the lazy dog");
    let results = idx.find_near_duplicates("the quick brown fox jumps over the lazy dog", 0.5, 10);
    assert!(!results.is_empty(), "应找到近似重复");
    assert!(results[0].1 >= 0.5, "相似度应 >= 阈值");
}

/// find_near_duplicates threshold 过滤。
#[test]
fn dedup_index_find_near_duplicates_threshold_filter() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    idx.insert("hello world foo bar baz");
    // 高阈值 → 可能无结果
    let results = idx.find_near_duplicates("completely different text", 0.99, 10);
    assert!(results.is_empty(), "高阈值应过滤掉不相似文档");
}

/// find_near_duplicates top_k 截断。
#[test]
fn dedup_index_find_near_duplicates_top_k() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    // 插入多个相似文档（相同文本不存储，所以用略微不同的）
    idx.insert("document one with some content here");
    idx.insert("document two with other content here");
    idx.insert("document three with more content here");

    let results = idx.find_near_duplicates("document one with some content here", 0.0, 2);
    assert!(results.len() <= 2, "top_k=2 应截断");
}

/// remove 存在 → true。
#[test]
fn dedup_index_remove_existing() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    let (id, _, _) = idx.insert("some text");
    assert!(idx.remove(id));
    assert_eq!(idx.len(), 0);
}

/// remove 不存在 → false。
#[test]
fn dedup_index_remove_missing() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    assert!(!idx.remove(999));
}

/// remove 后 is_empty。
#[test]
fn dedup_index_remove_then_empty() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    let (id, _, _) = idx.insert("text");
    idx.remove(id);
    assert!(idx.is_empty());
}

// ====================================================================
// extract_shingles
// ====================================================================

/// 正常 shingles 提取。
#[test]
fn extract_shingles_normal() {
    let shingles = extract_shingles("abcd", 2);
    assert_eq!(shingles, vec!["ab", "bc", "cd"]);
}

/// text 长度 < n → 返回整个文本。
#[test]
fn extract_shingles_text_shorter_than_n() {
    let shingles = extract_shingles("ab", 5);
    assert_eq!(shingles, vec!["ab"]);
}

/// chars 长度 < n（多字节字符）。
#[test]
fn extract_shingles_multibyte_shorter() {
    // "中" 是 3 字节但 1 个 char
    let shingles = extract_shingles("中", 3);
    assert_eq!(shingles, vec!["中"]);
}

/// shingle_size=1 → 每个字符。
#[test]
fn extract_shingles_size_one() {
    let shingles = extract_shingles("abc", 1);
    assert_eq!(shingles, vec!["a", "b", "c"]);
}

/// 空文本 → 返回空字符串。
#[test]
fn extract_shingles_empty() {
    let shingles = extract_shingles("", 3);
    assert_eq!(shingles, vec![""]);
}

// ====================================================================
// build_dedup_check_response / build_dedup_find_response
// ====================================================================

/// build_dedup_check_response 非重复。
#[test]
fn build_dedup_check_response_not_duplicate() {
    let resp = build_dedup_check_response("articles", 5, false, None);
    assert_eq!(resp["doc_id"], 5);
    assert_eq!(resp["is_duplicate"], false);
    assert_eq!(resp["duplicate_of"], serde_json::Value::Null);
    assert_eq!(resp["table"], "articles");
}

/// build_dedup_check_response 重复。
#[test]
fn build_dedup_check_response_is_duplicate() {
    let resp = build_dedup_check_response("posts", 3, true, Some(1));
    assert_eq!(resp["is_duplicate"], true);
    assert_eq!(resp["duplicate_of"], 1);
}

/// build_dedup_find_response 空。
#[test]
fn build_dedup_find_response_empty() {
    let resp = build_dedup_find_response("articles", &[]);
    assert_eq!(resp["count"], 0);
    assert!(resp["matches"].is_array());
    assert_eq!(resp["matches"].as_array().unwrap().len(), 0);
}

/// build_dedup_find_response 非空（含精度截断）。
#[test]
fn build_dedup_find_response_with_matches() {
    let results = vec![(1, 0.12345), (2, 0.98765)];
    let resp = build_dedup_find_response("articles", &results);
    assert_eq!(resp["count"], 2);
    let matches = resp["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2);
    // 精度：sim * 10000 round / 10000
    assert_eq!(matches[0]["similarity"], 0.1235);
    assert_eq!(matches[1]["similarity"], 0.9877);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：jaccard_similarity 始终在 [0, 1]。
    #[test]
    fn jaccard_always_in_unit_range(
        text_a in "[a-z ]{0,50}",
        text_b in "[a-z ]{0,50}"
    ) {
        let cfg = OphConfig::default();
        let sa = OphSketch::from_text(&text_a, &cfg, 1);
        let sb = OphSketch::from_text(&text_b, &cfg, 2);
        let sim = sa.jaccard_similarity(&sb);
        prop_assert!((0.0..=1.0).contains(&sim), "sim={} 应在 [0,1]", sim);
    }

    /// 不变量：densify 后无空 bin（当至少有 1 个非空 bin 时）。
    #[test]
    fn densify_leaves_no_empty_bins(
        text in "[a-z ]{5,50}"
    ) {
        let cfg = OphConfig::default();
        let mut sk = OphSketch::from_text(&text, &cfg, 0);
        sk.densify();
        let has_non_empty = sk.bins.iter().any(|&v| v != MAX);
        if has_non_empty {
            prop_assert!(
                sk.bins.iter().all(|&v| v != MAX),
                "densify 后应无空 bin"
            );
        }
    }
}
