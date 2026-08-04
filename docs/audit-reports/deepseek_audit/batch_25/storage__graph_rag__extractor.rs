//! 实体抽取模块
//!
//! 策略 1：共现窗口 — 滑动窗口内相邻的显著词对 → co_occurs_with 关系
//! 策略 2：模式匹配 — "A verb B" 模式 → (A, verb, B)
//! 策略 3：大写实体 — 连续大写词序列作为实体
//!
//! 实现成熟度: [Partial]

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// 实体抽取配置
#[derive(Debug, Clone)]
pub struct ExtractorConfig {
    /// 共现窗口大小（词数）
    pub window_size: usize,
    /// 最小实体长度（字符）
    pub min_entity_len: usize,
    /// 最大实体长度（字符）
    pub max_entity_len: usize,
    /// 关系动词列表（用于模式匹配）
    pub relation_patterns: Vec<String>,
}

impl Default for ExtractorConfig {
    fn default() -> Self {
        ExtractorConfig {
            window_size: 5,
            min_entity_len: 2,
            max_entity_len: 50,
            relation_patterns: vec![
                "is".into(),
                "has".into(),
                "contains".into(),
                "belongs_to".into(),
                "related_to".into(),
                "part_of".into(),
                "uses".into(),
                "creates".into(),
                "supports".into(),
                "enables".into(),
                "includes".into(),
                "connects".into(),
            ],
        }
    }
}

/// 抽取结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedTriple {
    pub subject: String,
    pub predicate: String,
    pub object: String,
    /// 置信度 (0.0 - 1.0)
    pub confidence: f64,
    /// 来源文档 ID
    pub source_doc_id: Option<u64>,
}

/// 简单实体抽取器
pub struct EntityExtractor {
    config: ExtractorConfig,
}

impl EntityExtractor {
    pub fn new(config: ExtractorConfig) -> Self {
        EntityExtractor { config }
    }

    pub fn with_default() -> Self {
        Self::new(ExtractorConfig::default())
    }

    /// 从文本抽取三元组
    pub fn extract(&self, text: &str, doc_id: Option<u64>) -> Vec<ExtractedTriple> {
        let mut triples = Vec::new();

        // 策略 1：共现窗口提取
        triples.extend(self.extract_cooccurrence(text, doc_id));

        // 策略 2：模式匹配（A verb B）
        triples.extend(self.extract_patterns(text, doc_id));

        // 去重
        let mut seen = HashSet::new();
        triples.retain(|t| seen.insert((t.subject.clone(), t.predicate.clone(), t.object.clone())));

        triples
    }

    /// 共现窗口提取
    fn extract_cooccurrence(&self, text: &str, doc_id: Option<u64>) -> Vec<ExtractedTriple> {
        let tokens: Vec<&str> = text
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .filter(|t| {
                t.len() >= self.config.min_entity_len && t.len() <= self.config.max_entity_len
            })
            .collect();

        let mut triples = Vec::new();
        let window = self.config.window_size;

        for i in 0..tokens.len() {
            for j in (i + 1)..tokens.len().min(i + window) {
                let a = tokens[i].to_lowercase();
                let b = tokens[j].to_lowercase();
                if a != b {
                    triples.push(ExtractedTriple {
                        subject: a,
                        predicate: "co_occurs_with".into(),
                        object: b,
                        confidence: 1.0 / (j - i) as f64,
                        source_doc_id: doc_id,
                    });
                }
            }
        }

        triples
    }

    /// 模式匹配：A verb B
    fn extract_patterns(&self, text: &str, doc_id: Option<u64>) -> Vec<ExtractedTriple> {
        let mut triples = Vec::new();
        let lower = text.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();

        for pattern in &self.config.relation_patterns {
            for (i, word) in words.iter().enumerate() {
                if word == pattern && i > 0 && i + 1 < words.len() {
                    let subject = words[i - 1].to_string();
                    let object = words[i + 1].to_string();
                    if subject.len() >= self.config.min_entity_len
                        && object.len() >= self.config.min_entity_len
                    {
                        triples.push(ExtractedTriple {
                            subject,
                            predicate: pattern.clone(),
                            object,
                            confidence: 0.8,
                            source_doc_id: doc_id,
                        });
                    }
                }
            }
        }

        triples
    }

    /// 从文档批量抽取
    pub fn extract_batch(&self, docs: &[(u64, &str)]) -> Vec<ExtractedTriple> {
        let mut all = Vec::new();
        for (doc_id, text) in docs {
            all.extend(self.extract(text, Some(*doc_id)));
        }
        all
    }
}
