//! GraphPattern 匹配引擎 — 基于 CSR 的图模式匹配
//!
//! [KG-plan Phase 4] 将 GraphPattern AST 编译为 CSR 遍历序列：
//!
//! ```text
//! MATCH (a:Person {name:'张三'})-[:KNOWS]->(b:Person)
//!   ↓ 编译
//! Plan:
//!   1. IndexSeek(name='张三') → [a]        // 属性索引定位起点
//!   2. CsrExpand(a, -[:KNOWS]->, OUT) → [b] // CSR 邻居展开
//!   3. Filter(b, label=Person)              // 标签过滤
//!   4. Project(b.name)                      // 投影返回
//! ```
//!
//! 支持的模式：
//!   1. 1-hop 查询: (a)-[:R]->(b)
//!   2. 变长边: (a)-[:R*1..3]->(b)
//!   3. 多跳路径: (a)-[:R1]->(x)-[:R2]->(b)
//!   4. 链式查询: 任意长度的节点-边-节点-边-... 链

use std::collections::{HashMap, HashSet};

use super::pattern::{CompareOp, EdgeDir, FilterExpr, GraphPattern, MatchResult};
use super::types::{GraphStore, VertexId};

mod filter;
mod match_;

/// 辅助：按标签查找顶点对的最短路径（字符串接口）
pub fn shortest_path_by_label(
    store: &GraphStore,
    src_label: &str,
    dst_label: &str,
) -> Option<Vec<String>> {
    let src = store.find_vertex_by_label(src_label)?;
    let dst = store.find_vertex_by_label(dst_label)?;
    store.shortest_path(src, dst).map(|path| {
        path.iter()
            .filter_map(|&vid| store.vertex_label(vid).map(|s| s.to_string()))
            .collect()
    })
}

#[cfg(test)]
mod coverage_tests;
