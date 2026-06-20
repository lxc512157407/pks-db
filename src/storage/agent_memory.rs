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

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_create_short_term_memory() {
        let mem = create_memory("用户喜欢Python", MemoryType::ShortTerm, 0.5, HashMap::new());
        assert_eq!(mem.memory_type, MemoryType::ShortTerm);
        assert_eq!(mem.content, "用户喜欢Python");
        assert_eq!(mem.access_count, 0);
    }

    #[test]
    fn test_create_long_term_memory() {
        let mut meta = HashMap::new();
        meta.insert("source".into(), json!("chat"));
        let mem = create_memory("用户是工程师", MemoryType::LongTerm, 0.8, meta);
        assert_eq!(mem.memory_type, MemoryType::LongTerm);
        assert!(mem.metadata.contains_key("source"));
    }

    #[test]
    fn test_importance_calculation() {
        assert!((calculate_importance(0, 0.5) - 0.5).abs() < 0.01);
        assert!((calculate_importance(5, 0.5) - 0.75).abs() < 0.01);
        assert!((calculate_importance(100, 0.5) - 1.0).abs() < 0.01); // capped
    }

    #[test]
    fn test_relevance_score_exact() {
        let score = relevance_score("用户喜欢Python编程", "用户喜欢");
        assert!(score > 0.5);
    }

    #[test]
    fn test_relevance_score_no_match() {
        let score = relevance_score("今天天气不错", "Python编程");
        assert_eq!(score, 0.0);
    }

    #[test]
    fn test_relevance_score_partial() {
        let score = relevance_score("用户喜欢Python和Rust", "Python Java");
        assert!((score - 0.5).abs() < 0.01);
    }

    #[test]
    fn test_relevance_score_empty() {
        assert_eq!(relevance_score("", "query"), 0.0);
        assert_eq!(relevance_score("content", ""), 0.0);
    }

    #[test]
    fn test_memory_type_default() {
        assert_eq!(MemoryType::default(), MemoryType::LongTerm);
    }

    #[test]
    fn test_memory_entry_serialize() {
        let mem = create_memory("test", MemoryType::ShortTerm, 0.5, HashMap::new());
        let json_str = serde_json::to_string(&mem).unwrap();
        assert!(json_str.contains("short_term"));
        assert!(json_str.contains("test"));
    }

    #[test]
    fn test_remember_result() {
        let result = RememberResult {
            id: 1,
            memory_type: MemoryType::LongTerm,
            importance: 0.8,
        };
        assert_eq!(result.id, 1);
        assert_eq!(result.importance, 0.8);
    }

    #[test]
    fn test_recall_result() {
        let result = RecallResult {
            memories: vec![],
            total: 0,
        };
        assert!(result.memories.is_empty());
    }
}
