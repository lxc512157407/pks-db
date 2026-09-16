//! 统一图存储层（GraphStore）— KG-plan Phase 0
//!
//! 架构：「一个图存储 + N 个上层能力」
//!
//! ```text
//! ┌──────────────────────────────────────────────────────────┐
//! │                  统一图存储层（GraphStore）                │
//! │  ┌────────────────────────────────────────────────────┐  │
//! │  │  CSR 压缩邻接表（千万节点级图遍历 O(degree)）        │  │
//! │  │  freeze / delta / compact 增量更新机制               │  │
//! │  │  顶点 ID ↔ rowid 双向映射                           │  │
//! │  └────────────────────────────────────────────────────┘  │
//! │                            ▲                              │
//! │            ┌───────────────┼───────────────┐              │
//! │            │               │               │              │
//! │  ┌─────────┴────┐  ┌───────┴───────┐  ┌────┴─────────┐    │
//! │  │  查询层       │  │  摘要层        │  │  智能层       │    │
//! │  │  K-hop        │  │  GraphStream   │  │  GraphRAG    │    │
//! │  │  最短路径     │  │  (Phase 3)     │  │  (Phase 2)   │    │
//! │  │  PageRank     │  │                │  │              │    │
//! │  │  模式匹配     │  │                │  │              │    │
//! │  └──────────────┘  └───────────────┘  └──────────────┘    │
//! │                            ▲                              │
//! │                   ┌────────┴────────┐                     │
//! │                   │  推理层          │                     │
//! │                   │  KgReasoner      │                     │
//! │                   │  (Phase 1)       │                     │
//! │                   └─────────────────┘                     │
//! └──────────────────────────────────────────────────────────┘
//! ```
//!
//! 实现成熟度: [Phase 0+4 — 核心存储 + 遍历算法 + Cypher 子集]

pub mod csr;
pub mod cypher_parser;
pub mod pattern;
pub mod pattern_engine;
pub mod persist;
pub mod query;
pub mod types;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod pattern_engine_tests;

// 重导出公共接口
pub use cypher_parser::{format_results, parse_cypher};
pub use pattern::{EdgePattern, GraphPattern, MatchResult, NodePattern, PatternFilter, PropValue};
pub use types::{EdgeDir, EdgeId, EdgeTarget, GraphStats, GraphStore, VertexId};
