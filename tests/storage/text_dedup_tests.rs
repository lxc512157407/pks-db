use pks_db::storage::text_dedup::{
    OphConfig, OphSketch, TextDedupIndex, build_dedup_check_response,
    build_dedup_find_response, extract_shingles,
};

#[test]
fn test_oph_basic_similarity() {
    let config = OphConfig::default();
    let sketch1 = OphSketch::from_text("hello world", &config, 1);
    let sketch2 = OphSketch::from_text("hello world", &config, 2);
    let sim = sketch1.jaccard_similarity(&sketch2);
    assert_eq!(sim, 1.0, "相同文本相似度应为 1.0");
}

#[test]
fn test_oph_different_texts() {
    let config = OphConfig::default();
    let sketch1 = OphSketch::from_text("hello world foo bar", &config, 1);
    let sketch2 = OphSketch::from_text("completely different text here", &config, 2);
    let sim = sketch1.jaccard_similarity(&sketch2);
    assert!(sim < 0.5, "完全不同的文本相似度应低于 0.5, 实际: {}", sim);
}

#[test]
fn test_oph_near_duplicate() {
    let config = OphConfig::default();
    let sketch1 = OphSketch::from_text(
        "人工智能技术在近年来取得了突破性进展，深度学习模型在自然语言处理领域表现出色",
        &config, 1,
    );
    let sketch2 = OphSketch::from_text(
        "人工智能技术在近年取得了突破性进展，深度学习模型在自然语言处理方面表现出色",
        &config, 2,
    );
    let sim = sketch1.jaccard_similarity(&sketch2);
    assert!(sim > 0.7, "近似文本相似度应高于 0.7, 实际: {}", sim);
}

#[test]
fn test_oph_densification() {
    let config = OphConfig {
        num_bins: 8,
        shingle_size: 2,
        threshold: 0.8,
    };
    let mut sketch = OphSketch::from_text("ab", &config, 1);
    // 短文本应该有空 bin
    let empty_before = sketch.bins.iter().filter(|&&v| v == u64::MAX).count();
    sketch.densify();
    let empty_after = sketch.bins.iter().filter(|&&v| v == u64::MAX).count();
    assert_eq!(empty_after, 0, "densify 后不应有空 bin");
    assert!(empty_before > 0, "densify 前应有空 bin");
}

#[test]
fn test_dedup_index_insert_unique() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    let (id1, dup1, _) = idx.insert("hello world");
    let (id2, dup2, _) = idx.insert("completely different text");
    assert!(!dup1);
    assert!(!dup2);
    assert_ne!(id1, id2);
    assert_eq!(idx.len(), 2);
}

#[test]
fn test_dedup_index_insert_duplicate() {
    let mut idx = TextDedupIndex::new(OphConfig {
        threshold: 0.7,
        ..OphConfig::default()
    });
    let text = "人工智能技术在近年来取得了突破性进展";
    idx.insert(text);
    let (_, is_dup, dup_of) = idx.insert(text);
    assert!(is_dup, "插入相同文本应被标记为重复");
    assert!(dup_of.is_some());
}

#[test]
fn test_dedup_index_find_near_duplicates() {
    let mut idx = TextDedupIndex::new(OphConfig {
        threshold: 0.5,
        ..OphConfig::default()
    });
    idx.insert("机器学习是人工智能的核心技术");
    idx.insert("深度学习是机器学习的重要分支");
    idx.insert("今天天气真好适合出去玩");

    let results = idx.find_near_duplicates("机器学习是人工智能的核心技术", 0.5, 10);
    assert!(!results.is_empty(), "应能找到近似文档");
    // 第一个应该就是最相似的
    assert!(results[0].1 >= 0.5);
}

#[test]
fn test_dedup_index_remove() {
    let mut idx = TextDedupIndex::new(OphConfig::default());
    let (id, _, _) = idx.insert("some text");
    assert_eq!(idx.len(), 1);
    assert!(idx.remove(id));
    assert_eq!(idx.len(), 0);
    assert!(!idx.remove(id));
}

#[test]
fn test_shingle_extraction() {
    let shingles = extract_shingles("abcd", 3);
    assert_eq!(shingles, vec!["abc", "bcd"]);

    let shingles = extract_shingles("ab", 3);
    assert_eq!(shingles, vec!["ab"]);
}

#[test]
fn test_oph_config_default() {
    let config = OphConfig::default();
    assert_eq!(config.num_bins, 128);
    assert_eq!(config.shingle_size, 3);
    assert!((config.threshold - 0.8).abs() < f64::EPSILON);
}

#[test]
fn test_oph_sketch_new() {
    let sketch = OphSketch::new(64, 42);
    assert_eq!(sketch.bins.len(), 64);
    assert_eq!(sketch.doc_id, 42);
    assert!(sketch.bins.iter().all(|&v| v == u64::MAX));
}

#[test]
fn test_build_dedup_check_response() {
    let resp = build_dedup_check_response("articles", 1, false, None);
    assert_eq!(resp["doc_id"], 1);
    assert_eq!(resp["is_duplicate"], false);
}

#[test]
fn test_build_dedup_find_response() {
    let resp = build_dedup_find_response("articles", &[(1, 0.95), (2, 0.82)]);
    assert_eq!(resp["count"], 2);
}

#[test]
fn test_chinese_text_dedup() {
    let config = OphConfig {
        num_bins: 256,
        shingle_size: 2,
        threshold: 0.8,
    };
    let mut idx = TextDedupIndex::new(config);

    let text1 = "北京是中国的首都，拥有悠久的历史和丰富的文化遗产";
    let text2 = "北京是中国的首都，拥有悠久历史和丰富的文化遗产";
    let text3 = "上海是中国最大的城市，经济发达";

    let (id1, dup1, _) = idx.insert(text1);
    assert!(!dup1);

    let (_id2, dup2, dup_of2) = idx.insert(text2);
    assert!(dup2, "近似中文文本应被检测为重复");
    assert_eq!(dup_of2, Some(id1));

    let (_, dup3, _) = idx.insert(text3);
    assert!(!dup3, "完全不同的中文文本不应被标记为重复");
}

#[test]
fn test_empty_text() {
    let config = OphConfig::default();
    let sketch = OphSketch::from_text("", &config, 1);
    // 空文本会生成一个空 shingle，会被哈希到一个 bin
    assert_eq!(sketch.doc_id, 1);
    // 验证只有少量 bin 被占用（空文本只有一个 shingle）
    let occupied = sketch.bins.iter().filter(|&&v| v != u64::MAX).count();
    assert!(occupied <= 1, "空文本最多占用 1 个 bin, 实际: {}", occupied);
}

#[test]
fn test_dedup_index_empty() {
    let idx = TextDedupIndex::new(OphConfig::default());
    assert!(idx.is_empty());
    assert_eq!(idx.len(), 0);
}

#[test]
fn test_find_in_empty_index() {
    let idx = TextDedupIndex::new(OphConfig::default());
    let results = idx.find_near_duplicates("some text", 0.5, 10);
    assert!(results.is_empty());
}
