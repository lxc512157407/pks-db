#![cfg(feature = "ai-native")]
//! storage/agent_memory.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/agent_memory.rs（115 行）。
//! 覆盖 AI Agent 记忆管理：重要性计算、记忆创建、相关度评分。
//!
//! 覆盖分支：
//! - **MemoryType**：ShortTerm / LongTerm / Default(=LongTerm)
//! - **calculate_importance**：access_count=0 / >0 / 结果超 1.0 截断
//! - **create_memory**：ID 递增 / 字段赋值
//! - **relevance_score**：content 空 / query 空 / query 纯空白 / 部分匹配 / 全匹配 / 无匹配 / 大小写无关

use pks_db::storage::agent_memory::{
    MemoryEntry, MemoryType, RecallResult, RememberResult, calculate_importance, create_memory,
    relevance_score,
};
use proptest::prelude::*;
use serde_json::json;
use std::collections::HashMap;

// ====================================================================
// MemoryType
// ====================================================================

/// Default 为 LongTerm。
#[test]
fn memory_type_default_is_long_term() {
    assert_eq!(MemoryType::default(), MemoryType::LongTerm);
}

/// ShortTerm 与 LongTerm 不相等。
#[test]
fn memory_type_short_vs_long_distinct() {
    assert_ne!(MemoryType::ShortTerm, MemoryType::LongTerm);
}

// ====================================================================
// calculate_importance
// ====================================================================

/// access_count=0 → 返回 base。
#[test]
fn importance_zero_access_returns_base() {
    let imp = calculate_importance(0, 0.5);
    assert!((imp - 0.5).abs() < f32::EPSILON, "base=0.5, count=0 → 0.5");
}

/// access_count>0 → base * (1 + count * 0.1)。
#[test]
fn importance_positive_access_scales() {
    // base=0.5, count=1 → 0.5 * 1.1 = 0.55
    let imp = calculate_importance(1, 0.5);
    assert!((imp - 0.55).abs() < 1e-5, "base=0.5, count=1 → 0.55");
    // base=0.5, count=5 → 0.5 * 1.5 = 0.75
    let imp5 = calculate_importance(5, 0.5);
    assert!((imp5 - 0.75).abs() < 1e-5);
}

/// 结果超过 1.0 时截断为 1.0。
#[test]
fn importance_clamped_to_one() {
    // base=0.9, count=10 → 0.9 * 2.0 = 1.8 → clamped 1.0
    let imp = calculate_importance(10, 0.9);
    assert!((imp - 1.0).abs() < f32::EPSILON, "应截断到 1.0");
}

/// base=0.0 → 恒为 0.0。
#[test]
fn importance_zero_base_stays_zero() {
    let imp = calculate_importance(100, 0.0);
    assert!((imp - 0.0).abs() < f32::EPSILON);
}

// ====================================================================
// create_memory
// ====================================================================

/// create_memory 返回递增 ID 且字段正确赋值。
#[test]
fn create_memory_assigns_fields() {
    let mut meta = HashMap::new();
    meta.insert("source".into(), json!("test"));
    let entry = create_memory("hello", MemoryType::LongTerm, 0.8, meta);
    assert!(entry.id >= 1, "ID 应 >= 1");
    assert_eq!(entry.content, "hello");
    assert_eq!(entry.memory_type, MemoryType::LongTerm);
    assert!((entry.importance - 0.8).abs() < f32::EPSILON);
    assert_eq!(entry.access_count, 0);
    assert_eq!(entry.metadata.get("source"), Some(&json!("test")));
}

/// 连续 create_memory 的 ID 递增。
#[test]
fn create_memory_ids_increment() {
    let e1 = create_memory("a", MemoryType::ShortTerm, 0.1, HashMap::new());
    let e2 = create_memory("b", MemoryType::ShortTerm, 0.2, HashMap::new());
    assert!(e2.id > e1.id, "ID 应递增");
}

// ====================================================================
// relevance_score
// ====================================================================

/// content 空 → 0.0。
#[test]
fn relevance_empty_content_returns_zero() {
    assert_eq!(relevance_score("", "query"), 0.0);
}

/// query 空 → 0.0。
#[test]
fn relevance_empty_query_returns_zero() {
    assert_eq!(relevance_score("content", ""), 0.0);
}

/// query 纯空白 → 0.0（split_whitespace 为空）。
#[test]
fn relevance_whitespace_only_query_returns_zero() {
    assert_eq!(relevance_score("content", "   "), 0.0);
}

/// 全部词匹配 → 1.0。
#[test]
fn relevance_full_match_returns_one() {
    let score = relevance_score("hello world foo", "hello world");
    assert!((score - 1.0).abs() < f32::EPSILON, "两个词都匹配 → 1.0");
}

/// 部分词匹配 → 分数 = matched/total。
#[test]
fn relevance_partial_match() {
    // content 含 "hello" 但不含 "xyz"
    let score = relevance_score("hello content", "hello xyz");
    assert!((score - 0.5).abs() < 1e-5, "2 词中匹配 1 个 → 0.5");
}

/// 无匹配 → 0.0。
#[test]
fn relevance_no_match_returns_zero() {
    let score = relevance_score("hello world", "absent");
    assert!((score - 0.0).abs() < f32::EPSILON);
}

/// 大小写无关匹配。
#[test]
fn relevance_case_insensitive() {
    let score = relevance_score("Hello WORLD", "hello world");
    assert!((score - 1.0).abs() < f32::EPSILON, "大小写无关应全匹配");
}

// ====================================================================
// 结构体序列化往返
// ====================================================================

/// MemoryEntry serde 往返。
#[test]
fn memory_entry_serde_roundtrip() {
    let mut meta = HashMap::new();
    meta.insert("k".into(), json!(42));
    let entry = MemoryEntry {
        id: 1,
        content: "test".into(),
        memory_type: MemoryType::ShortTerm,
        importance: 0.5,
        access_count: 3,
        metadata: meta,
    };
    let json_str = serde_json::to_string(&entry).expect("序列化失败");
    let de: MemoryEntry = serde_json::from_str(&json_str).expect("反序列化失败");
    assert_eq!(de.id, 1);
    assert_eq!(de.content, "test");
    assert_eq!(de.memory_type, MemoryType::ShortTerm);
    assert_eq!(de.access_count, 3);
}

/// RememberResult / RecallResult serde 往返。
#[test]
fn result_types_serde_roundtrip() {
    let rr = RememberResult {
        id: 5,
        memory_type: MemoryType::LongTerm,
        importance: 0.9,
    };
    let json_str = serde_json::to_string(&rr).expect("序列化失败");
    let de: RememberResult = serde_json::from_str(&json_str).expect("反序列化失败");
    assert_eq!(de.id, 5);

    let recall = RecallResult {
        memories: vec![],
        total: 0,
    };
    let json_str2 = serde_json::to_string(&recall).expect("序列化失败");
    let de2: RecallResult = serde_json::from_str(&json_str2).expect("反序列化失败");
    assert_eq!(de2.total, 0);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：importance 结果始终在 [0, 1]。
    #[test]
    fn importance_always_in_unit_range(
        access in 0u32..1000,
        base in 0.0f32..1.0
    ) {
        let imp = calculate_importance(access, base);
        prop_assert!((0.0..=1.0).contains(&imp), "importance={} 应在 [0,1]", imp);
    }

    /// 不变量：relevance_score 始终在 [0, 1]。
    #[test]
    fn relevance_always_in_unit_range(
        content in "[a-z]{0,20}",
        query in "[a-z]{0,10}"
    ) {
        let score = relevance_score(&content, &query);
        prop_assert!((0.0..=1.0).contains(&score), "score={} 应在 [0,1]", score);
    }
}
