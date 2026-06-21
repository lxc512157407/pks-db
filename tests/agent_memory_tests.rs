//! Agent Memory 集成测试（从 src/storage/agent_memory.rs 迁出，铁律 16）
//!
//! 覆盖：
//! - 短期/长期记忆创建
//! - 重要性评分计算（含封顶）
//! - 关键词匹配评分
//! - 序列化与默认值

use std::collections::HashMap;

use pks_db::storage::agent_memory::{
    calculate_importance, create_memory, relevance_score, MemoryEntry, MemoryType, RecallResult,
    RememberResult,
};
use serde_json::json;

/// 短期记忆应保留 content 与类型，访问计数初始化为 0
#[test]
fn agent_memory_create_short_term_preserves_content_and_type() {
    let mem = create_memory(
        "用户喜欢Python",
        MemoryType::ShortTerm,
        0.5,
        HashMap::new(),
    );
    assert_eq!(mem.memory_type, MemoryType::ShortTerm);
    assert_eq!(mem.content, "用户喜欢Python");
    assert_eq!(mem.access_count, 0);
}

/// 长期记忆应携带 metadata 字段
#[test]
fn agent_memory_create_long_term_carries_metadata() {
    let mut meta = HashMap::new();
    meta.insert("source".into(), json!("chat"));
    let mem = create_memory("用户是工程师", MemoryType::LongTerm, 0.8, meta);
    assert_eq!(mem.memory_type, MemoryType::LongTerm);
    assert!(mem.metadata.contains_key("source"));
}

/// 重要性公式 base * (1 + access_count * 0.1)，且封顶 1.0
#[test]
fn agent_memory_importance_calculation_respects_cap() {
    assert!((calculate_importance(0, 0.5) - 0.5).abs() < 0.01);
    assert!((calculate_importance(5, 0.5) - 0.75).abs() < 0.01);
    assert!((calculate_importance(100, 0.5) - 1.0).abs() < 0.01); // capped
}

/// 全词匹配应返回较高相关度
#[test]
fn agent_memory_relevance_score_exact_match() {
    let score = relevance_score("用户喜欢Python编程", "用户喜欢");
    assert!(score > 0.5);
}

/// 完全不匹配时相关度应为 0
#[test]
fn agent_memory_relevance_score_no_match_returns_zero() {
    let score = relevance_score("今天天气不错", "Python编程");
    assert_eq!(score, 0.0);
}

/// 部分匹配（一半 query terms 命中）应返回 0.5
#[test]
fn agent_memory_relevance_score_partial_match() {
    let score = relevance_score("用户喜欢Python和Rust", "Python Java");
    assert!((score - 0.5).abs() < 0.01);
}

/// content 或 query 为空时应返回 0
#[test]
fn agent_memory_relevance_score_empty_inputs_return_zero() {
    assert_eq!(relevance_score("", "query"), 0.0);
    assert_eq!(relevance_score("content", ""), 0.0);
}

/// MemoryType 默认应为 LongTerm
#[test]
fn agent_memory_type_default_is_long_term() {
    assert_eq!(MemoryType::default(), MemoryType::LongTerm);
}

/// MemoryEntry 序列化后应包含 short_term 标记与 content
#[test]
fn agent_memory_entry_serialize_emits_snake_case_tag() {
    let mem = create_memory("test", MemoryType::ShortTerm, 0.5, HashMap::new());
    let json_str = serde_json::to_string(&mem).unwrap();
    assert!(json_str.contains("short_term"));
    assert!(json_str.contains("test"));
}

/// RememberResult 字段直读
#[test]
fn agent_memory_remember_result_fields_accessible() {
    let result = RememberResult {
        id: 1,
        memory_type: MemoryType::LongTerm,
        importance: 0.8,
    };
    assert_eq!(result.id, 1);
    assert_eq!(result.importance, 0.8);
}

/// RecallResult 空列表构造
#[test]
fn agent_memory_recall_result_empty_construction() {
    let result = RecallResult {
        memories: vec![],
        total: 0,
    };
    assert!(result.memories.is_empty());
}

/// MemoryEntry 字段在编译期可被外部构造（验证结构体公开性）
#[test]
fn agent_memory_entry_struct_is_constructivable_from_tests() {
    let _entry: MemoryEntry = create_memory("x", MemoryType::LongTerm, 0.1, HashMap::new());
}
