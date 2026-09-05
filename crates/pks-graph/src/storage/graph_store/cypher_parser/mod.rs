//! Cypher 子集解析器
//!
//! [KG-plan Phase 4] 将 Cypher 查询字符串解析为 GraphPattern AST。
//!
//! 支持的语法子集：
//! ```cypher
//! // 1. 基本节点查询
//! MATCH (a:Person) RETURN a
//!
//! // 2. 1-hop 边查询
//! MATCH (a {name:'张三'})-[:KNOWS]->(b) RETURN b.name
//!
//! // 3. 变长边
//! MATCH (a)-[:KNOWS*1..3]->(b) WHERE b.name='李四' RETURN b
//!
//! // 4. 多跳路径
//! MATCH (a)-[:AUTHORED]->(p)-[:CITES]->(q) RETURN q.name
//!
//! // 5. 双向匹配
//! MATCH (a)-[:KNOWS]-(b) RETURN a, b
//! ```
//!
//! 不支持的 Cypher 特性：
//! - OPTIONAL MATCH / MERGE / CREATE / DELETE
//! - WITH / UNION / UNWIND
//! - 聚合函数 (collect, count, sum)
//! - 子查询

use std::collections::HashMap;

use super::pattern::{
    CompareOp, EdgeDir, EdgePattern, FilterExpr, GraphPattern, MatchResult, NodePattern, PropValue,
};

pub use fmt::format_results;
pub use parse::parse_cypher;

mod cursor;
mod fmt;
mod parse;

#[cfg(test)]
mod tests;
