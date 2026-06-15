//! KG Reasoner - 类型定义

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ========================================================================
// 三元组 (Triple)
// ========================================================================

/// 知识图谱三元组
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Triple {
    pub subject: String,
    pub predicate: String,
    pub object: String,
}

impl Triple {
    pub fn new(
        subject: impl Into<String>,
        predicate: impl Into<String>,
        object: impl Into<String>,
    ) -> Self {
        Triple {
            subject: subject.into(),
            predicate: predicate.into(),
            object: object.into(),
        }
    }
}

/// 三元组查询模式（支持通配符）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriplePattern {
    pub subject: Option<String>,
    pub predicate: Option<String>,
    pub object: Option<String>,
}

impl TriplePattern {
    /// 匹配三元组（`?` 前缀的字段视为变量通配符）
    pub fn matches(&self, triple: &Triple) -> bool {
        if let Some(ref s) = self.subject {
            if !s.starts_with('?') && s != &triple.subject {
                return false;
            }
        }
        if let Some(ref p) = self.predicate {
            if !p.starts_with('?') && p != &triple.predicate {
                return false;
            }
        }
        if let Some(ref o) = self.object {
            if !o.starts_with('?') && o != &triple.object {
                return false;
            }
        }
        true
    }

    /// 变量绑定：返回模式值到三元组实际值的映射
    pub fn bindings(&self, triple: &Triple) -> HashMap<String, String> {
        let mut result = HashMap::new();
        if let Some(ref s) = self.subject {
            result.insert(s.clone(), triple.subject.clone());
        }
        if let Some(ref p) = self.predicate {
            result.insert(p.clone(), triple.predicate.clone());
        }
        if let Some(ref o) = self.object {
            result.insert(o.clone(), triple.object.clone());
        }
        result
    }
}

// ========================================================================
// 推理算子 (Reasoning Operators)
// ========================================================================

/// 推理算子类型 — 对应 Atom 的算子级批处理
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ReasoningOp {
    /// 查找满足模式的三元组
    Match(TriplePattern),
    /// 沿谓词路径推理 (subject, [pred1, pred2, ...]) → 最终 object
    PathQuery {
        subject: String,
        predicates: Vec<String>,
    },
    /// 传递闭包推理：查找传递链 (A rel B, B rel C → A rel C)
    TransitiveClosure {
        subject: String,
        predicate: String,
        max_depth: usize,
    },
    /// 反向链推理：通过规则推导新三元组
    BackwardChain {
        target: TriplePattern,
        max_steps: usize,
    },
    /// 聚合查询：统计满足条件的三元组
    Aggregate {
        pattern: TriplePattern,
        agg_type: AggType,
    },
}

/// 聚合类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum AggType {
    Count,
    CountDistinct { field: String },
    Collect { field: String },
}

/// 推理结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReasoningResult {
    /// 匹配的三元组
    pub triples: Vec<Triple>,
    /// 变量绑定列表
    pub bindings: Vec<HashMap<String, String>>,
    /// 聚合值
    pub aggregate_value: Option<serde_json::Value>,
    /// 推理过程耗时 (μs)
    pub elapsed_us: u64,
    /// 使用的算子
    pub operator: String,
}

// ========================================================================
// 规则定义
// ========================================================================

/// 推理规则（IF-THEN 形式）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceRule {
    pub name: String,
    /// 前提条件（多个模式需全部满足）
    pub premises: Vec<TriplePattern>,
    /// 推导结论
    pub conclusion: TriplePattern,
    /// 置信度 (0.0 - 1.0)
    pub confidence: f64,
    /// 是否启用
    pub enabled: bool,
}

impl InferenceRule {
    pub fn new(
        name: impl Into<String>,
        premises: Vec<TriplePattern>,
        conclusion: TriplePattern,
        confidence: f64,
    ) -> Self {
        InferenceRule {
            name: name.into(),
            premises,
            conclusion,
            confidence,
            enabled: true,
        }
    }
}
