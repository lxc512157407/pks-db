//! agent_memory 模块测试
//!
//! 测试 AI Agent 记忆管理功能：
//! - 记忆条目创建
//! - 重要性评分计算
//! - 相关性评分
//! - 记忆类型管理

use super::agent_memory::*;
use serde_json;
use std::collections::HashMap;

#[test]
fn test_memory_type_default() {
    let memory_type = MemoryType::default();
    assert_eq!(memory_type, MemoryType::LongTerm);
}

#[test]
fn test_memory_type_serialization() {
    let types = vec![
        MemoryType::ShortTerm,
        MemoryType::LongTerm,
    ];

    for memory_type in types {
        let json = serde_json::to_string(&memory_type).unwrap();
        let deserialized: MemoryType = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized, memory_type);
    }
}

#[test]
fn test_memory_type_equality() {
    assert_eq!(MemoryType::ShortTerm, MemoryType::ShortTerm);
    assert_eq!(MemoryType::LongTerm, MemoryType::LongTerm);

    assert_ne!(MemoryType::ShortTerm, MemoryType::LongTerm);
}

#[test]
fn test_memory_entry_creation() {
    let mut metadata = HashMap::new();
    metadata.insert("source".to_string(), serde_json::Value::String("user_input".to_string()));

    let entry = MemoryEntry {
        id: 1,
        content: "用户喜欢Python编程".to_string(),
        memory_type: MemoryType::LongTerm,
        importance: 0.8,
        access_count: 0,
        metadata,
    };

    assert_eq!(entry.id, 1);
    assert_eq!(entry.content, "用户喜欢Python编程");
    assert_eq!(entry.memory_type, MemoryType::LongTerm);
    assert_eq!(entry.importance, 0.8);
    assert_eq!(entry.access_count, 0);
}

#[test]
fn test_memory_entry_serialization() {
    let mut metadata = HashMap::new();
    metadata.insert("key".to_string(), serde_json::Value::Number(42.into()));

    let entry = MemoryEntry {
        id: 1,
        content: "测试内容".to_string(),
        memory_type: MemoryType::ShortTerm,
        importance: 0.9,
        access_count: 5,
        metadata,
    };

    let json = serde_json::to_string(&entry).unwrap();
    let deserialized: MemoryEntry = serde_json::from_str(&json).unwrap();

    assert_eq!(deserialized.id, entry.id);
    assert_eq!(deserialized.content, entry.content);
    assert_eq!(deserialized.memory_type, entry.memory_type);
    assert_eq!(deserialized.importance, entry.importance);
    assert_eq!(deserialized.access_count, entry.access_count);
}

#[test]
fn test_remember_result_creation() {
    let result = RememberResult {
        id: 100,
        memory_type: MemoryType::LongTerm,
        importance: 0.85,
    };

    assert_eq!(result.id, 100);
    assert_eq!(result.memory_type, MemoryType::LongTerm);
    assert_eq!(result.importance, 0.85);
}

#[test]
fn test_recall_result_creation() {
    let entry = MemoryEntry {
        id: 1,
        content: "记忆内容".to_string(),
        memory_type: MemoryType::LongTerm,
        importance: 0.7,
        access_count: 3,
        metadata: HashMap::new(),
    };

    let result = RecallResult {
        memories: vec![entry.clone()],
        total: 1,
    };

    assert_eq!(result.memories.len(), 1);
    assert_eq!(result.total, 1);
    assert_eq!(result.memories[0].content, "记忆内容");
}

#[test]
fn test_calculate_importance_basic() {
    let importance = calculate_importance(0, 0.5);
    assert_eq!(importance, 0.5);
}

#[test]
fn test_calculate_importance_with_access_count() {
    let base = 0.5;
    let importance = calculate_importance(10, base);

    // importance = base * (1 + access_count * 0.1)
    // = 0.5 * (1 + 10 * 0.1) = 0.5 * 2.0 = 1.0
    assert_eq!(importance, 1.0);
}

#[test]
fn test_calculate_importance_high_access() {
    let base = 0.3;
    let importance = calculate_importance(50, base);

    // importance = 0.3 * (1 + 50 * 0.1) = 0.3 * 6.0 = 1.8 -> 1.0 (上限)
    assert_eq!(importance, 1.0);
}

#[test]
fn test_calculate_importance_clamping() {
    let importance = calculate_importance(100, 0.9);
    // 即使访问次数很高，重要性也应该被限制在 1.0
    assert_eq!(importance, 1.0);
}

#[test]
fn test_calculate_importance_zero_base() {
    let importance = calculate_importance(10, 0.0);
    assert_eq!(importance, 0.0);
}

#[test]
fn test_create_memory_basic() {
    let content = "用户偏好设置";
    let memory_type = MemoryType::LongTerm;
    let importance = 0.7;
    let metadata = HashMap::new();

    let entry = create_memory(content, memory_type, importance, metadata);

    assert_eq!(entry.content, content);
    assert_eq!(entry.memory_type, memory_type);
    assert_eq!(entry.importance, importance);
    assert_eq!(entry.access_count, 0);
    assert!(entry.id > 0); // ID 应该被自动分配
}

#[test]
fn test_create_memory_with_metadata() {
    let mut metadata = HashMap::new();
    metadata.insert("timestamp".to_string(), serde_json::Value::Number(12345.into()));
    metadata.insert("source".to_string(), serde_json::Value::String("chat".to_string()));

    let entry = create_memory("测试记忆", MemoryType::ShortTerm, 0.6, metadata.clone());

    assert_eq!(entry.metadata.len(), 2);
    assert_eq!(entry.metadata["timestamp"], 12345);
    assert_eq!(entry.metadata["source"], "chat");
}

#[test]
fn test_create_memory_auto_increment_id() {
    let entry1 = create_memory("记忆1", MemoryType::LongTerm, 0.5, HashMap::new());
    let entry2 = create_memory("记忆2", MemoryType::LongTerm, 0.6, HashMap::new());

    assert!(entry2.id > entry1.id);
}

#[test]
fn test_relevance_score_exact_match() {
    let content = "用户喜欢Python编程和机器学习";
    let query = "Python编程";

    let score = relevance_score(content, query);

    // "python" 和 "编程" 都应该在内容中找到
    assert!(score > 0.5); // 应该有较高的相关性
}

#[test]
fn test_relevance_score_no_match() {
    let content = "用户喜欢JavaScript";
    let query = "Python编程";

    let score = relevance_score(content, query);

    // 没有匹配的词
    assert_eq!(score, 0.0);
}

#[test]
fn test_relevance_score_partial_match() {
    let content = "用户喜欢编程";
    let query = "Python编程";

    let score = relevance_score(content, query);

    // 只有 "编程" 匹配
    assert!(score > 0.0);
    assert!(score < 1.0);
}

#[test]
fn test_relevance_score_empty_content() {
    let score = relevance_score("", "查询");
    assert_eq!(score, 0.0);
}

#[test]
fn test_relevance_score_empty_query() {
    let score = relevance_score("内容", "");
    assert_eq!(score, 0.0);
}

#[test]
fn test_relevance_score_case_insensitive() {
    let content = "User Likes Python Programming";
    let query = "python programming";

    let score = relevance_score(content, query);

    // 应该忽略大小写
    assert!(score > 0.5);
}

#[test]
fn test_relevance_score_whitespace_splitting() {
    let content = "用户 喜欢 Python 编程";
    let query = "Python编程";

    let score = relevance_score(content, query);

    // 应该正确处理空格分词
    assert!(score > 0.0);
}

#[test]
fn test_memory_entry_id_uniqueness() {
    let entries = (0..100)
        .map(|i| create_memory(&format!("记忆{}", i), MemoryType::LongTerm, 0.5, HashMap::new()))
        .collect::<Vec<_>>();

    let ids: Vec<u64> = entries.iter().map(|e| e.id).collect();
    let unique_ids: std::collections::HashSet<_> = ids.iter().collect();

    assert_eq!(unique_ids.len(), 100); // 所有ID应该是唯一的
}

#[test]
fn test_memory_entry_short_term_type() {
    let entry = create_memory("临时记忆", MemoryType::ShortTerm, 0.3, HashMap::new());
    assert_eq!(entry.memory_type, MemoryType::ShortTerm);
}

#[test]
fn test_memory_entry_long_term_type() {
    let entry = create_memory("永久记忆", MemoryType::LongTerm, 0.8, HashMap::new());
    assert_eq!(entry.memory_type, MemoryType::LongTerm);
}

#[test]
fn test_calculate_importance_formula() {
    // 测试重要性计算公式的正确性
    let test_cases = vec![
        (0, 0.5, 0.5),     // 0.5 * (1 + 0 * 0.1) = 0.5
        (5, 0.5, 0.75),    // 0.5 * (1 + 5 * 0.1) = 0.75
        (10, 0.5, 1.0),    // 0.5 * (1 + 10 * 0.1) = 1.0
        (3, 0.3, 0.39),    // 0.3 * (1 + 3 * 0.1) = 0.39
    ];

    for (access_count, base, expected) in test_cases {
        let result = calculate_importance(access_count, base);
        assert_eq!(result, expected);
    }
}

#[test]
fn test_relevance_score_multi_word_query() {
    let content = "Python 是一种流行的编程语言，广泛用于机器学习和数据科学";
    let query = "Python 机器学习 编程";

    let score = relevance_score(content, query);

    // 所有查询词都应该匹配
    assert!(score > 0.8);
}

#[test]
fn test_relevance_score_chinese_text() {
    let content = "用户喜欢使用Python进行数据分析和机器学习";
    let query = "数据分析";

    let score = relevance_score(content, query);

    // 中文文本匹配
    assert!(score > 0.0);
}

#[test]
fn test_create_memory_with_various_importance() {
    let test_cases = vec![
        ("低重要性记忆", 0.1),
        ("中等重要性记忆", 0.5),
        ("高重要性记忆", 0.9),
    ];

    for (content, importance) in test_cases {
        let entry = create_memory(content, MemoryType::LongTerm, importance, HashMap::new());
        assert_eq!(entry.importance, importance);
    }
}

#[test]
fn test_relevance_score_repeated_terms() {
    let content = "Python Python Python";
    let query = "Python";

    let score = relevance_score(content, query);

    // 即使内容中重复出现查询词，评分也不应该超过1.0
    assert!(score <= 1.0);
}

#[test]
fn test_relevance_score_complex_query() {
    let content = "The quick brown fox jumps over the lazy dog";
    let query = "quick fox dog";

    let score = relevance_score(content, query);

    // 3个查询词中有3个匹配
    assert_eq!(score, 1.0);
}
