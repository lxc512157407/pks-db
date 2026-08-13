//! GraphPattern — Cypher 子集 AST 表示
//!
//! [KG-plan Phase 4] 支持 Cypher 风格的声明式图查询：
//! ```cypher
//! MATCH (a:Person {name:'张三'})-[:KNOWS]->(b) RETURN b.name
//! ```
//!
//! AST 结构图：
//! ```text
//! GraphPattern
//! ├── nodes: Vec<NodePattern>     // 节点变量绑定
//! ├── edges: Vec<EdgePattern>     // 边连接关系
//! ├── filters: Vec<PatternFilter> // WHERE 条件
//! └── returns: Vec<String>        // RETURN 字段
//! ```

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

// EdgeDir 统一使用 types.rs 的定义（避免重复）
pub use super::types::EdgeDir;

/// 属性值（Cypher 子集支持的值类型）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PropValue {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
}

impl PropValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            PropValue::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            PropValue::Int(i) => Some(*i),
            PropValue::Float(f) => Some(*f as i64),
            _ => None,
        }
    }
}

impl std::fmt::Display for PropValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PropValue::Str(s) => write!(f, "'{}'", s),
            PropValue::Int(i) => write!(f, "{}", i),
            PropValue::Float(v) => write!(f, "{}", v),
            PropValue::Bool(b) => write!(f, "{}", b),
        }
    }
}

/// 节点模式
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodePattern {
    /// 变量名，如 "a"
    pub var: String,
    /// 标签，如 "Person"（可选）
    pub label: Option<String>,
    /// 属性约束，如 {"name": "张三"}
    pub props: HashMap<String, PropValue>,
}

impl NodePattern {
    pub fn new(var: &str) -> Self {
        NodePattern {
            var: var.to_string(),
            label: None,
            props: HashMap::new(),
        }
    }

    pub fn with_label(mut self, label: &str) -> Self {
        self.label = Some(label.to_string());
        self
    }

    pub fn with_prop(mut self, key: &str, val: PropValue) -> Self {
        self.props.insert(key.to_string(), val);
        self
    }

    /// 检查顶点标签是否匹配（label 在 PKS-DB 中等于 vertex label）
    pub fn matches_label(&self, vertex_label: &str) -> bool {
        match &self.label {
            None => true,
            Some(l) => l == vertex_label,
        }
    }
}

/// 边模式
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgePattern {
    /// 变量名（可选）
    pub var: Option<String>,
    /// 源节点变量名
    pub from: String,
    /// 目标节点变量名
    pub to: String,
    /// 边标签/谓词，如 "KNOWS"（可选 = 任意谓词）
    pub label: Option<String>,
    /// 方向
    pub direction: EdgeDir,
    /// 最小跳数（变长边 *min..max）
    pub min_hops: usize,
    /// 最大跳数（0 = 固定 1 跳）
    pub max_hops: usize,
}

impl EdgePattern {
    /// 创建固定 1 跳的边模式
    pub fn one_hop(from: &str, to: &str, dir: EdgeDir) -> Self {
        EdgePattern {
            var: None,
            from: from.to_string(),
            to: to.to_string(),
            label: None,
            direction: dir,
            min_hops: 1,
            max_hops: 1,
        }
    }

    /// 是否为变长边（*min..max）
    pub fn is_variable_length(&self) -> bool {
        self.max_hops > 1 || self.min_hops != 1
    }
}

/// WHERE 过滤条件（旧版，仅支持 = 相等匹配，保留做向后兼容）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatternFilter {
    /// 节点变量名
    pub var: String,
    /// 属性名
    pub prop: String,
    /// 比较值
    pub value: PropValue,
}

impl PatternFilter {
    pub fn new(var: &str, prop: &str, value: PropValue) -> Self {
        PatternFilter {
            var: var.to_string(),
            prop: prop.to_string(),
            value,
        }
    }
}

/// 比较运算符
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompareOp {
    /// =
    Eq,
    /// !=
    Ne,
    /// >
    Gt,
    /// <
    Lt,
    /// >=
    Ge,
    /// <=
    Le,
}

/// WHERE 表达式树（支持 AND/OR/比较/IN/LIKE）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FilterExpr {
    /// 比较运算：var.prop op value
    Compare {
        var: String,
        prop: String,
        op: CompareOp,
        value: PropValue,
    },
    /// IN 运算：var.prop IN (v1, v2, ...)
    In {
        var: String,
        prop: String,
        values: Vec<PropValue>,
    },
    /// LIKE 运算：var.prop LIKE 'pattern'
    /// pattern 支持 %（任意字符序列）和 _（单个字符）
    Like {
        var: String,
        prop: String,
        pattern: String,
    },
    /// AND 连接
    And(Box<FilterExpr>, Box<FilterExpr>),
    /// OR 连接
    Or(Box<FilterExpr>, Box<FilterExpr>),
}

/// 完整图模式（Cypher 子集 AST）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphPattern {
    /// 节点变量绑定
    pub nodes: Vec<NodePattern>,
    /// 边连接关系
    pub edges: Vec<EdgePattern>,
    /// WHERE 过滤条件（旧版扁平列表，仅 = 相等匹配；向后兼容保留）
    pub filters: Vec<PatternFilter>,
    /// WHERE 表达式树（新版，支持 >/</!=/OR/IN/LIKE）
    pub where_clause: Option<FilterExpr>,
    /// RETURN 字段（格式："var" 或 "var.prop"）
    pub returns: Vec<String>,
}

impl GraphPattern {
    pub fn new() -> Self {
        GraphPattern {
            nodes: Vec::new(),
            edges: Vec::new(),
            filters: Vec::new(),
            where_clause: None,
            returns: Vec::new(),
        }
    }

    /// 查找节点模式 by 变量名
    pub fn find_node(&self, var: &str) -> Option<&NodePattern> {
        self.nodes.iter().find(|n| n.var == var)
    }

    /// 是否有属性约束的起始节点（用于 IndexSeek 优化）
    pub fn seed_node(&self) -> Option<&NodePattern> {
        self.nodes.iter().find(|n| !n.props.is_empty())
    }
}

impl Default for GraphPattern {
    fn default() -> Self {
        Self::new()
    }
}

/// 匹配结果（一行绑定）
///
/// key = 节点变量名，value = 顶点标签（实体名）
/// 对 "var.prop" 返回，prop 固定为 "name"（顶点标签）
#[derive(Debug, Clone)]
pub struct MatchResult {
    /// 变量名 → 绑定值（顶点标签字符串）
    pub bindings: HashMap<String, String>,
}

impl MatchResult {
    pub fn new() -> Self {
        MatchResult {
            bindings: HashMap::new(),
        }
    }

    pub fn bind(&mut self, var: &str, label: &str) {
        self.bindings.insert(var.to_string(), label.to_string());
    }

    pub fn get(&self, var: &str) -> Option<&str> {
        self.bindings.get(var).map(|s| s.as_str())
    }
}

impl Default for MatchResult {
    fn default() -> Self {
        Self::new()
    }
}
