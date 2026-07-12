//! Agent Memory 集成测试（从 src/storage/agent_memory.rs 迁出，铁律 16）
//!
//! 覆盖：
//! - 短期/长期记忆创建
//! - 重要性评分计算（含封顶）
//! - 关键词匹配评分
//! - 序列化与默认值

use std::collections::HashMap;

use pks_db::storage::agent_memory::{
    MemoryEntry, MemoryType, RecallResult, RememberResult, calculate_importance, create_memory,
    relevance_score,
};
use serde_json::json;

/// 短期记忆应保留 content 与类型，访问计数初始化为 0
#[test]
fn agent_memory_create_short_term_preserves_content_and_type() {
    let mem = create_memory("用户喜欢Python", MemoryType::ShortTerm, 0.5, HashMap::new());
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

// ==================== 从 agent_memory_coverage_tests.rs 合并的测试 ====================

/// 无 filters 的 observe 应返回 subscription_id 和 push_mode。
#[test]
fn observe_without_filters_returns_subscription() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Observe,
        table: "events".into(),
        ..Default::default()
    }

/// 有 filters 的 observe 应注册带条件的订阅。
#[test]
fn observe_with_filters_returns_subscription() {
    // Arrange
    let exec = make_executor();
    let mut filters = HashMap::new();
    filters.insert("type".into(), json!("alert"));
    let req = DsqpRequest {
        operation: DsqpOperation::Observe,
        table: "events".into(),
        filters,
        ..Default::default()
    }

/// 默认 subscribe（无 watch_action）应走 pull 模式。
#[test]
fn subscribe_default_returns_pull_mode() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Subscribe,
        table: "events".into(),
        ..Default::default()
    }

/// watch_action=push 应路由到 push 拉取模式。
#[test]
fn subscribe_with_push_action_routes_to_push() {
    // Arrange — 先 observe 获取 subscription_id
    let exec = make_executor();
    let observe_req = DsqpRequest {
        operation: DsqpOperation::Observe,
        table: "push_events".into(),
        ..Default::default()
    }

/// watch_action=stop 应取消订阅。
#[test]
fn subscribe_with_stop_action_cancels_subscription() {
    // Arrange — 先 observe 获取 subscription_id
    let exec = make_executor();
    let observe_req = DsqpRequest {
        operation: DsqpOperation::Observe,
        table: "events".into(),
        ..Default::default()
    }

/// 空 content 应返回 ValidationError。
#[test]
fn remember_empty_content_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": ""}

/// 无 content 字段也应返回 ValidationError（unwrap_or("") 得到空字符串）。
#[test]
fn remember_missing_content_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        ..Default::default()
    }

/// 有 ttl 的 remember 应存储为 ShortTerm 记忆。
#[test]
fn remember_with_ttl_stores_short_term_memory() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "临时提醒", "importance": 0.8}

/// 无 ttl 的 remember 应存储为 LongTerm 记忆。
#[test]
fn remember_without_ttl_stores_long_term_memory() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "永久知识"}

/// 有 scope 的 remember 应在数据中包含 scope 字段。
#[test]
fn remember_with_scope_includes_scope_field() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "项目笔记"}

/// 无 importance 字段应使用默认值 0.5。
#[test]
fn remember_without_importance_uses_default() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "默认重要性"}

/// recall 应返回匹配的记忆（通过 TextSearch 或 Select 降级）。
#[test]
fn recall_returns_matching_memories() {
    // Arrange — 先存入记忆
    let exec = make_executor();
    let remember_req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "Rust 是一门系统编程语言"}

/// recall 在无匹配时不应 panic（空结果也是合法的）。
#[test]
fn recall_no_match_returns_empty_without_panic() {
    // Arrange
    let exec = make_executor();
    let remember_req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "完全不同的内容"}

/// recall 带 scope 过滤应只返回匹配作用域的记忆。
#[test]
fn recall_with_scope_filters_results() {
    // Arrange — 存入两条不同 scope 的记忆
    let exec = make_executor();
    for (content, scope) in [("项目A笔记", "project_a"), ("项目B笔记", "project_b")] {
        let req = DsqpRequest {
            operation: DsqpOperation::Remember,
            table: "scoped_memories".into(),
            data: json!({"content": content}

/// recall 默认 top_k 应为 10（无 top_k 字段时）。
#[test]
fn recall_uses_default_top_k_when_unspecified() {
    // Arrange
    let exec = make_executor();
    let remember_req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "默认 top_k 测试"}

/// 有有效 id 的 forget 应成功删除记忆。
#[test]
fn forget_with_valid_id_succeeds() {
    // Arrange — 先 remember 一条记忆获取 id
    let exec = make_executor();
    let remember_req = DsqpRequest {
        operation: DsqpOperation::Remember,
        table: "memories".into(),
        data: json!({"content": "待删除的记忆"}

/// 无 id 字段的 forget 应返回 ValidationError。
#[test]
fn forget_without_id_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Forget,
        table: "memories".into(),
        data: json!({}

