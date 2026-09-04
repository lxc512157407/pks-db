//! HourglassSketch — 图流摘要数据结构
//!
//! 论文: "HourglassSketch: An Efficient and Scalable Framework for Graph Stream Summarization"
//! 作者: Jiarui Guo, Boxuan Chen, Kaicheng Yang, Tong Yang, et al. (Peking University)
//! 来源: ICDE 2025, pp. 114-127
//!
//! 核心思想:
//! - 图流 (Graph Stream): 每个数据项代表动态图中的一条边 (src, dst, weight)
//! - 两阶段结构: Stage 1 粗粒度过滤 + Stage 2 精确计数
//! - 支持边权重查询、节点度数查询、子图摘要
//! - O(1) 摊销插入，O(1) 查询
//!
//! 应用场景:
//! - AI Agent 实体关系追踪（哪些实体被频繁关联）
//! - 知识图谱动态更新（边权衰减 + 新边插入）
//! - 时序数据流分析（传感器关联图）
//!
//! DSQP 集成:
//! ```json
//! {"operation": "graph_add_edge", "table": "relations", "data": {"src": "user:1", "dst": "order:5", "weight": 1.0}}
//! {"operation": "graph_query_edge", "table": "relations", "data": {"src": "user:1", "dst": "order:5"}}
//! {"operation": "graph_query_degree", "table": "relations", "data": {"node": "user:1"}}
//! ```
//!
//! 实现成熟度: [Partial]
//!
//! BATCH15-⚪-3.2: 审计报告指出 GraphStreamIndex 与 KnowledgeGraph 均持有 GraphStore，
//! 存在架构重叠。经源码核验：两者职责明确分离——
//!   - KnowledgeGraph（kg_reasoner）：推理引擎底座，支持规则推理/路径查询/传递闭包，
//!     数据来自 kg_add/kg_forward_reason 等知识图谱操作，强调逻辑推导。
//!   - GraphStreamIndex（graph_stream）：流式加速层，实时摄入边并维护权重摘要，
//!     数据来自 graph_add_edge 等流式操作，强调低延迟度数/权重查询。
//!
//! 两者共享 GraphStore 类型但独立实例，互不干扰。若未来需融合（如流式边进入推理图），
//! 应在 KgManager 层统一注入同一 GraphStore 实例，而非在存储层合并模块。

pub mod index;
pub mod sketch;
pub mod types;

#[cfg(test)]
mod tests;

// 重新导出公共 API
pub use index::{
    GraphStreamIndex, build_add_edge_response, build_degree_query_response,
    build_edge_query_response,
};
pub use sketch::HourglassSketch;
pub use types::{DegreeQueryResult, EdgeEntry, EdgeQueryResult, HourglassConfig, NodeDegree};
