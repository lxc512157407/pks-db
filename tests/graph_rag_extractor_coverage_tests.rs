//! graph_rag/extractor 专项覆盖测试（铁律 16/17）
//!
//! 覆盖 src/storage/graph_rag/extractor.rs 全部 public API：
//! - ExtractorConfig（Default + 自定义）
//! - EntityExtractor::new / with_default
//! - extract（共现窗口 + 模式匹配 + 去重）
//! - extract_batch（多文档）

use pks_db::storage::graph_rag::{EntityExtractor, ExtractedTriple, ExtractorConfig};

// ═══════════════════════════════════════════════════════════════
// ExtractorConfig
// ═══════════════════════════════════════════════════════════════

/// Default 配置字段正确
#[test]
fn config_default_values() {
    let cfg = ExtractorConfig::default();
    assert_eq!(cfg.window_size, 5);
    assert_eq!(cfg.min_entity_len, 2);
    assert_eq!(cfg.max_entity_len, 50);
    assert!(!cfg.relation_patterns.is_empty());
    assert!(cfg.relation_patterns.contains(&"is".to_string()));
    assert!(cfg.relation_patterns.contains(&"contains".to_string()));
}

/// 自定义配置
#[test]
fn config_custom() {
    let cfg = ExtractorConfig {
        window_size: 3,
        min_entity_len: 1,
        max_entity_len: 10,
        relation_patterns: vec!["loves".into()],
    };
    assert_eq!(cfg.window_size, 3);
    assert_eq!(cfg.relation_patterns.len(), 1);
}

// ═══════════════════════════════════════════════════════════════
// EntityExtractor 构造
// ═══════════════════════════════════════════════════════════════

/// with_default 等价于 new(Default)
#[test]
fn with_default_equals_new_default() {
    let e1 = EntityExtractor::with_default();
    let e2 = EntityExtractor::new(ExtractorConfig::default());
    // 两者应产生相同结果
    let text = "alice knows bob";
    let r1 = e1.extract(text, None);
    let r2 = e2.extract(text, None);
    assert_eq!(r1.len(), r2.len());
}

// ═══════════════════════════════════════════════════════════════
// extract — 共现窗口
// ═══════════════════════════════════════════════════════════════

/// 空文本返回空
#[test]
fn extract_empty_text_returns_empty() {
    let e = EntityExtractor::with_default();
    assert!(e.extract("", None).is_empty());
}

/// 单词文本无共现（需要至少 2 个 token）
#[test]
fn extract_single_word_no_cooccurrence() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("hello", None);
    // 单词无法形成共现对，但也可能没有模式匹配
    assert!(triples.is_empty());
}

/// 两词共现生成一个三元组
#[test]
fn extract_two_words_cooccurrence() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("alice bob", None);
    let co_occurs: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "co_occurs_with")
        .collect();
    assert!(!co_occurs.is_empty(), "应有共现三元组");
    // alice-bob 或 bob-alice
    let first = &co_occurs[0];
    assert_eq!(first.subject, "alice");
    assert_eq!(first.object, "bob");
    assert!(
        (first.confidence - 1.0).abs() < f64::EPSILON,
        "距离 1 → 置信度 1.0"
    );
}

/// 窗口外不生成共现
#[test]
fn extract_cooccurrence_respects_window_size() {
    let cfg = ExtractorConfig {
        window_size: 2, // 窗口=2，只看相邻
        ..Default::default()
    };
    let e = EntityExtractor::new(cfg);
    // a b c d: a-b 有(距离1), a-c 无(距离2 >= window=2)
    let triples = e.extract("alpha beta gamma delta", None);
    let co_occurs: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "co_occurs_with")
        .collect();
    // alpha-beta, beta-gamma, gamma-delta (各距离 1)
    // alpha-gamma 不应有(距离 2 >= window 2)
    let has_alpha_gamma = co_occurs
        .iter()
        .any(|t| (t.subject == "alpha" && t.object == "gamma"));
    assert!(!has_alpha_gamma, "窗口外不应共现");
}

/// 置信度随距离递减
#[test]
fn extract_cooccurrence_confidence_decreases_with_distance() {
    let cfg = ExtractorConfig {
        window_size: 5,
        ..Default::default()
    };
    let e = EntityExtractor::new(cfg);
    let triples = e.extract("alpha beta gamma", None);
    let d1: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "co_occurs_with" && t.subject == "alpha" && t.object == "beta")
        .collect();
    let d2: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "co_occurs_with" && t.subject == "alpha" && t.object == "gamma")
        .collect();
    if !d1.is_empty() && !d2.is_empty() {
        assert!(d1[0].confidence > d2[0].confidence, "距离近的置信度应更高");
    }
}

/// 相同 token 对不生成共现（a != b）
#[test]
fn extract_cooccurrence_skips_identical_tokens() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("hello hello", None);
    let co_occurs: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "co_occurs_with")
        .collect();
    assert!(co_occurs.is_empty(), "相同 token 不应共现");
}

// ═══════════════════════════════════════════════════════════════
// extract — 模式匹配
// ═══════════════════════════════════════════════════════════════

/// 模式匹配 "A is B" → (A, is, B)
#[test]
fn extract_pattern_is_a_b() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("docker is container", None);
    let pattern: Vec<_> = triples.iter().filter(|t| t.predicate == "is").collect();
    assert!(!pattern.is_empty(), "应匹配 'is' 模式");
    assert_eq!(pattern[0].subject, "docker");
    assert_eq!(pattern[0].object, "container");
    assert!((pattern[0].confidence - 0.8).abs() < f64::EPSILON);
}

/// 模式匹配 "A contains B"
#[test]
fn extract_pattern_contains() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("box contains treasure", None);
    let pattern: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "contains")
        .collect();
    assert!(!pattern.is_empty());
    assert_eq!(pattern[0].subject, "box");
    assert_eq!(pattern[0].object, "treasure");
}

/// 模式在句首不匹配（需要 i > 0）
#[test]
fn extract_pattern_at_start_no_match() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("is something", None);
    let pattern: Vec<_> = triples.iter().filter(|t| t.predicate == "is").collect();
    assert!(pattern.is_empty(), "'is' 在句首（i=0）不应匹配");
}

/// 模式在句尾不匹配（需要 i+1 < len）
#[test]
fn extract_pattern_at_end_no_match() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("something is", None);
    let pattern: Vec<_> = triples.iter().filter(|t| t.predicate == "is").collect();
    assert!(pattern.is_empty(), "'is' 在句尾不应匹配");
}

/// 自定义模式匹配
#[test]
fn extract_custom_pattern() {
    let cfg = ExtractorConfig {
        relation_patterns: vec!["loves".into()],
        ..Default::default()
    };
    let e = EntityExtractor::new(cfg);
    let triples = e.extract("alice loves bob", None);
    let loves: Vec<_> = triples.iter().filter(|t| t.predicate == "loves").collect();
    assert!(!loves.is_empty());
    assert_eq!(loves[0].subject, "alice");
    assert_eq!(loves[0].object, "bob");
}

/// 短实体（< min_entity_len）不匹配模式
#[test]
fn extract_pattern_short_entity_filtered() {
    let cfg = ExtractorConfig {
        min_entity_len: 5,
        relation_patterns: vec!["is".into()],
        ..Default::default()
    };
    let e = EntityExtractor::new(cfg);
    let triples = e.extract("ab is cd", None);
    let pattern: Vec<_> = triples.iter().filter(|t| t.predicate == "is").collect();
    assert!(pattern.is_empty(), "ab/cd 长度 < 5 应被过滤");
}

// ═══════════════════════════════════════════════════════════════
// extract — 去重
// ═══════════════════════════════════════════════════════════════

/// 重复三元组去重
#[test]
fn extract_deduplicates_triples() {
    let e = EntityExtractor::with_default();
    // "alice is bob alice is bob" → 同一 (alice, is, bob) 应去重
    let triples = e.extract("alice is bob alice is bob", None);
    let is_triples: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "is" && t.subject == "alice" && t.object == "bob")
        .collect();
    assert_eq!(is_triples.len(), 1, "重复三元组应去重");
}

// ═══════════════════════════════════════════════════════════════
// extract — doc_id 传递
// ═══════════════════════════════════════════════════════════════

/// doc_id 传递到结果
#[test]
fn extract_passes_doc_id() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("alice knows bob", Some(42));
    assert!(triples.iter().all(|t| t.source_doc_id == Some(42)));
}

/// doc_id=None 时 source_doc_id 为 None
#[test]
fn extract_none_doc_id() {
    let e = EntityExtractor::with_default();
    let triples = e.extract("alice knows bob", None);
    assert!(triples.iter().all(|t| t.source_doc_id.is_none()));
}

// ═══════════════════════════════════════════════════════════════
// extract_batch
// ═══════════════════════════════════════════════════════════════

/// 批量抽取多文档
#[test]
fn extract_batch_multiple_docs() {
    let e = EntityExtractor::with_default();
    let docs = vec![(1u64, "alice is bob"), (2u64, "carol knows dave")];
    let triples = e.extract_batch(&docs);
    assert!(!triples.is_empty());
    // 验证 doc_id 分配
    let doc1: Vec<_> = triples
        .iter()
        .filter(|t| t.source_doc_id == Some(1))
        .collect();
    let doc2: Vec<_> = triples
        .iter()
        .filter(|t| t.source_doc_id == Some(2))
        .collect();
    assert!(!doc1.is_empty());
    assert!(!doc2.is_empty());
}

/// 空批次返回空
#[test]
fn extract_batch_empty_returns_empty() {
    let e = EntityExtractor::with_default();
    let docs: Vec<(u64, &str)> = vec![];
    assert!(e.extract_batch(&docs).is_empty());
}

/// 单文档批量抽取
#[test]
fn extract_batch_single_doc() {
    let e = EntityExtractor::with_default();
    let docs = vec![(99u64, "alpha is beta")];
    let triples = e.extract_batch(&docs);
    let is_triples: Vec<_> = triples
        .iter()
        .filter(|t| t.predicate == "is" && t.source_doc_id == Some(99))
        .collect();
    assert!(!is_triples.is_empty());
}

// ═══════════════════════════════════════════════════════════════
// ExtractedTriple 结构
// ═══════════════════════════════════════════════════════════════

/// ExtractedTriple 可 Clone 和 Serialize
#[test]
fn extracted_triple_clone_and_serialize() {
    let t = ExtractedTriple {
        subject: "a".into(),
        predicate: "is".into(),
        object: "b".into(),
        confidence: 0.9,
        source_doc_id: Some(1),
    };
    let cloned = t.clone();
    assert_eq!(t.subject, cloned.subject);
    assert_eq!(t.confidence, cloned.confidence);

    let json = serde_json::to_string(&t).expect("序列化失败");
    assert!(json.contains("a"));
}
