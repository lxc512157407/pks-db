//! Agent Memory — AI Agent 记忆管理
//!
//! 短期记忆：会话级，TTL 自动过期（复用 storage::ttl）
//! 长期记忆：持久化，自动 BM25 + Vector 索引
//! 重要性评分：基于访问频率和衰减因子
//!
//! 论文支撑：
//!   - MemGPT (Packer et al., ICLR 2024) — LLM 记忆管理
//!   - Generative Agents (Park et al., UIST 2023) — 记忆检索与衰减
//!
//! DSQP 用法：
//! ```json
//! // 记住
//! {"operation": "remember", "table": "agent_mem", "data": {"content": "用户喜欢Python"}, "ttl": 3600}
//!
//! // 回忆
//! {"operation": "recall", "table": "agent_mem", "query_text": "用户喜欢什么", "top_k": 5}
//!
//! // 遗忘
//! {"operation": "forget", "table": "agent_mem", "filters": {"id": 42}}
//! ```

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
// STATIC_OK: 原子内存ID生成器
static MEMORY_ID: AtomicU64 = AtomicU64::new(1);

/// 记忆类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum MemoryType {
    /// 短期记忆（会话级，TTL 过期）
    ShortTerm,
    /// 长期记忆（持久化，BM25+Vector 索引）
    #[default]
    LongTerm,
}

/// 记忆条目
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: u64,
    pub content: String,
    pub memory_type: MemoryType,
    /// 重要性评分（0.0 - 1.0）
    pub importance: f32,
    /// 访问次数
    pub access_count: u32,
    /// 关联元数据
    pub metadata: HashMap<String, Value>,
}

/// 记忆存储结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RememberResult {
    pub id: u64,
    pub memory_type: MemoryType,
    pub importance: f32,
}

/// 记忆检索结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallResult {
    pub memories: Vec<MemoryEntry>,
    pub total: usize,
}

/// 重要性计算
///
/// 基于 Generative Agents (Park et al.) 的衰减公式：
///   importance = recency * frequency * relevance
/// 简化版：importance = base * (1 + access_count * 0.1)
pub fn calculate_importance(access_count: u32, base: f32) -> f32 {
    (base * (1.0 + access_count as f32 * 0.1)).min(1.0)
}

/// 创建记忆条目
pub fn create_memory(
    content: &str,
    memory_type: MemoryType,
    importance: f32,
    metadata: HashMap<String, Value>,
) -> MemoryEntry {
    MemoryEntry {
        id: MEMORY_ID.fetch_add(1, Ordering::SeqCst),
        content: content.to_string(),
        memory_type,
        importance,
        access_count: 0,
        metadata,
    }
}

/// 记忆匹配评分（简单的关键词匹配）
///
/// 返回 content 与 query 的相关度（0.0 - 1.0）
pub fn relevance_score(content: &str, query: &str) -> f32 {
    if content.is_empty() || query.is_empty() {
        return 0.0;
    }
    let content_lower = content.to_lowercase();
    let query_lower = query.to_lowercase();
    let query_terms: Vec<&str> = query_lower.split_whitespace().collect();
    if query_terms.is_empty() {
        return 0.0;
    }
    let matched = query_terms
        .iter()
        .filter(|t| content_lower.contains(*t))
        .count();
    matched as f32 / query_terms.len() as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    // === MemoryType 枚举测试 ===
    #[test]
    fn test_memory_type_default() {
        let mt: MemoryType = MemoryType::default();
        assert_eq!(mt, MemoryType::LongTerm);
    }

    #[test]
    fn test_memory_type_variant_count() {
        // 验证只有两个变体
        match MemoryType::default() {
            MemoryType::ShortTerm => {}
            MemoryType::LongTerm => {}
        }
    }

    // === calculate_importance 函数测试 ===
    #[test]
    fn test_calculate_importance_base() {
        let imp = calculate_importance(0, 0.5);
        assert_eq!(imp, 0.5);
    }

    #[test]
    fn test_calculate_importance_with_access() {
        let imp = calculate_importance(5, 0.5);
        // base * (1 + 5 * 0.1) = 0.5 * 1.5 = 0.75
        assert_eq!(imp, 0.75);
    }

    #[test]
    fn test_calculate_importance_clamp_to_one() {
        // 100 次访问应该超过 1.0，需要 clamp
        let imp = calculate_importance(100, 1.0);
        assert_eq!(imp, 1.0);
    }

    #[test]
    fn test_calculate_importance_zero_base() {
        let imp = calculate_importance(10, 0.0);
        assert_eq!(imp, 0.0);
    }

    // === create_memory 函数测试 ===
    #[test]
    fn test_create_memory_short_term() {
        let entry = create_memory("test content", MemoryType::ShortTerm, 0.8, HashMap::new());
        assert!(entry.id > 0);
        assert_eq!(entry.content, "test content");
        assert_eq!(entry.memory_type, MemoryType::ShortTerm);
        assert_eq!(entry.importance, 0.8);
        assert_eq!(entry.access_count, 0);
    }

    #[test]
    fn test_create_memory_long_term() {
        let entry = create_memory("persistent memory", MemoryType::LongTerm, 0.5, HashMap::new());
        assert_eq!(entry.memory_type, MemoryType::LongTerm);
    }

    #[test]
    fn test_create_memory_unique_ids() {
        let id1 = create_memory("content1", MemoryType::default(), 0.5, HashMap::new()).id;
        let id2 = create_memory("content2", MemoryType::default(), 0.5, HashMap::new()).id;
        assert_ne!(id1, id2);
    }

    #[test]
    fn test_create_memory_with_metadata() {
        let mut meta = HashMap::new();
        meta.insert("source".to_string(), serde_json::json!("user_input"));
        let entry = create_memory("content", MemoryType::default(), 0.5, meta);
        assert_eq!(entry.metadata.get("source").unwrap(), "user_input");
    }

    // === relevance_score 函数测试 ===
    #[test]
    fn test_relevance_score_empty_content() {
        let score = relevance_score("", "query");
        assert_eq!(score, 0.0);
    }

    #[test]
    fn test_relevance_score_empty_query() {
        let score = relevance_score("content", "");
        assert_eq!(score, 0.0);
    }

    #[test]
    fn test_relevance_score_both_empty() {
        let score = relevance_score("", "");
        assert_eq!(score, 0.0);
    }

    #[test]
    fn test_relevance_score_full_match() {
        // "python rust" 完全匹配 "python rust"
        let score = relevance_score("python rust", "python rust");
        assert_eq!(score, 1.0);
    }

    #[test]
    fn test_relevance_score_partial_match() {
        // 单词查询 "python" 命中 content（1/1 = 1.0）
        let score = relevance_score("python rust", "python");
        assert_eq!(score, 1.0);
    }

    #[test]
    fn test_relevance_score_no_match() {
        let score = relevance_score("python rust", "java");
        assert_eq!(score, 0.0);
    }

    #[test]
    fn test_relevance_score_case_insensitive() {
        let score = relevance_score("Python Rust", "PYTHON RUST");
        assert_eq!(score, 1.0);
    }

    #[test]
    fn test_relevance_score_partial_case_match() {
        let score = relevance_score("Hello World", "hello");
        assert_eq!(score, 1.0);
    }

    #[test]
    fn test_relevance_score_multiple_terms() {
        // "python rust go" 匹配 "python rust" (2/2 = 1.0)
        let score = relevance_score("python rust go", "python rust");
        assert_eq!(score, 1.0);
    }

    #[test]
    fn test_relevance_score_one_of_two_terms() {
        // "python rust" 匹配 "python java" (1/2 = 0.5)
        let score = relevance_score("python rust", "python java");
        assert_eq!(score, 0.5);
    }

    #[test]
    fn test_relevance_score_whitespace_handling() {
        // 多个空格/tab 应该被正确处理
        let score = relevance_score("python    rust", "python rust");
        assert_eq!(score, 1.0);
    }

    // === RememberResult 结构测试 ===
    #[test]
    fn test_remember_result_fields() {
        let result = RememberResult {
            id: 42,
            memory_type: MemoryType::LongTerm,
            importance: 0.9,
        };
        assert_eq!(result.id, 42);
        assert_eq!(result.memory_type, MemoryType::LongTerm);
        assert_eq!(result.importance, 0.9);
    }

    // === RecallResult 结构测试 ===
    #[test]
    fn test_recall_result_fields() {
        let entry = create_memory("test", MemoryType::default(), 0.5, HashMap::new());
        let result = RecallResult {
            memories: vec![entry],
            total: 1,
        };
        assert_eq!(result.total, 1);
        assert_eq!(result.memories.len(), 1);
    }

    #[test]
    fn test_recall_result_empty() {
        let result = RecallResult {
            memories: vec![],
            total: 0,
        };
        assert_eq!(result.total, 0);
        assert!(result.memories.is_empty());
    }
}
