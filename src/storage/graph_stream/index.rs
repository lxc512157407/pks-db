//! 实现成熟度: [Partial]
//!
use serde_json::{Value, json};

use super::sketch::HourglassSketch;
use super::types::{DegreeQueryResult, EdgeEntry, EdgeQueryResult, HourglassConfig};

/// 图流索引管理器
pub struct GraphStreamIndex {
    sketch: HourglassSketch,
}

impl GraphStreamIndex {
    pub fn new(config: HourglassConfig) -> Self {
        GraphStreamIndex {
            sketch: HourglassSketch::new(config),
        }
    }

    pub fn with_default() -> Self {
        GraphStreamIndex {
            sketch: HourglassSketch::with_default(),
        }
    }

    /// 添加边
    pub fn add_edge(&mut self, src: &str, dst: &str, weight: u64) {
        self.sketch.add_edge(src, dst, weight);
    }

    /// 查询边
    pub fn query_edge(&self, src: &str, dst: &str) -> EdgeQueryResult {
        self.sketch.query_edge(src, dst)
    }

    /// 查询度数
    pub fn query_degree(&self, node: &str) -> DegreeQueryResult {
        self.sketch.query_degree(node)
    }

    /// 重量级边列表
    pub fn heavy_edges(&self) -> Vec<&EdgeEntry> {
        self.sketch.heavy_edges()
    }

    /// Top-K 节点
    pub fn top_nodes(&self, k: usize) -> Vec<DegreeQueryResult> {
        self.sketch.top_nodes(k)
    }

    /// 边数
    pub fn edge_count(&self) -> u64 {
        self.sketch.edge_count()
    }

    /// 节点数
    pub fn node_count(&self) -> usize {
        self.sketch.node_count()
    }
}

// ========================================================================
// 响应构造器
// ========================================================================

/// 构造边添加响应
pub fn build_add_edge_response(table: &str, src: &str, dst: &str, weight: u64) -> Value {
    json!({
        "action": "edge_added",
        "table": table,
        "src": src,
        "dst": dst,
        "weight": weight,
    })
}

/// 构造边查询响应
pub fn build_edge_query_response(table: &str, result: &EdgeQueryResult) -> Value {
    json!({
        "table": table,
        "src": result.src,
        "dst": result.dst,
        "estimated_weight": result.estimated_weight,
        "is_heavy": result.is_heavy,
    })
}

/// 构造度数查询响应
pub fn build_degree_query_response(table: &str, result: &DegreeQueryResult) -> Value {
    json!({
        "table": table,
        "node": result.node,
        "out_degree": result.out_degree,
        "in_degree": result.in_degree,
        "total_weight": result.total_weight,
    })
}
