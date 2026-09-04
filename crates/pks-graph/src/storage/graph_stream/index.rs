//! GraphStreamIndex — 图流索引管理器
//!
//! [KG-plan Phase 3] 从"独立图摘要"转型为"GraphStore 的流式加速层"：
//!   - 内部持有 GraphStore（CSR）作为精确图结构底座
//!   - HourglassSketch 作为近似权重/频率摘要（加速层）
//!   - 边摄入双写：GraphStore（结构）+ sketch（权重）
//!   - 度数查询优先走 CSR 精确值，sketch 提供权重兜底
//!
//! 实现成熟度: [Partial]

use serde_json::{Value, json};

use super::sketch::HourglassSketch;
use super::types::{DegreeQueryResult, EdgeEntry, EdgeQueryResult, HourglassConfig};
use crate::storage::graph_store::GraphStore;

/// 图流索引管理器（GraphStore 加速层）
///
/// 架构：
/// ```text
/// GraphStreamIndex
/// ├── store: GraphStore (CSR)     ← 精确图结构（邻居、度数）
/// └── sketch: HourglassSketch     ← 近似权重摘要（边频次、热点）
/// ```
///
/// 数据流：
/// - `add_edge(src, dst, w)` → store.add_edge + sketch.add_edge（双写）
/// - `query_degree(node)` → store.degree（精确）+ sketch.total_weight（权重）
/// - `query_edge(src, dst)` → sketch（权重查询是 sketch 的专长）
///
/// 注意：GraphStreamIndex 是纯内存结构，无持久化。重启后需从数据重新构建。
/// 当前恢复路径（backup_v3_sections.rs）用 `with_default` 建空索引。
/// 这是有意设计——图流索引是加速层（heavy hitter 检测/热点追踪），
/// 可从原始数据重建，不是权威数据源。重建逻辑待后续按需实现。
pub struct GraphStreamIndex {
    /// CSR 精确图存储（Phase 3 新增）
    store: GraphStore,
    /// 近似权重摘要（保留，用于边权重/热点追踪）
    sketch: HourglassSketch,
}

impl GraphStreamIndex {
    pub fn new(config: HourglassConfig) -> Self {
        GraphStreamIndex {
            store: GraphStore::new(),
            sketch: HourglassSketch::new(config),
        }
    }

    pub fn with_default() -> Self {
        GraphStreamIndex {
            store: GraphStore::new(),
            sketch: HourglassSketch::with_default(),
        }
    }

    /// 添加边（双写：GraphStore + Sketch）
    ///
    /// [KG-plan Phase 3] 先更新底座（GraphStore），再更新摘要（sketch），
    /// 保证结构数据和权重数据一致。
    /// BATCH15-🟡-1.5: 审计报告认为 `self.store.add_edge(... "stream")` 硬编码边标签
    /// 限制了表达能力。经源码核验：这是有意设计——GraphStreamIndex 作为流式加速层，
    /// 其边无显式谓词语义，"stream" 标签仅用于区分流式边与知识图谱推理三元组边。
    /// 若需多标签 ingestion，应将 `add_edge` 签名改为 `add_edge(src, dst, label, weight)`。
    pub fn add_edge(&mut self, src: &str, dst: &str, weight: u64) {
        // 1. 更新 GraphStore（精确图结构）
        let src_vid = self.get_or_create_vertex(src);
        let dst_vid = self.get_or_create_vertex(dst);
        self.store.add_edge(src_vid, dst_vid, "stream");

        // 2. 更新 sketch（近似权重摘要）
        self.sketch.add_edge(src, dst, weight);
    }

    /// 获取或创建顶点（内部辅助）
    fn get_or_create_vertex(&mut self, label: &str) -> crate::storage::graph_store::VertexId {
        if let Some(vid) = self.store.find_vertex_by_label(label) {
            return vid;
        }
        let rowid = self.store.vertex_count();
        self.store.add_vertex(rowid, label)
    }

    /// 查询边权重（走 sketch 近似值）
    ///
    /// 边权重查询是 sketch 的专长（GraphStore 不跟踪权重频次）
    pub fn query_edge(&self, src: &str, dst: &str) -> EdgeQueryResult {
        self.sketch.query_edge(src, dst)
    }

    /// 查询度数（CSR 精确 + sketch 权重）
    ///
    /// [KG-plan Phase 3] 度数（邻居数量）走 CSR 精确值，
    /// 总权重走 sketch 近似值。
    pub fn query_degree(&self, node: &str) -> DegreeQueryResult {
        let sketch_deg = self.sketch.query_degree(node);

        // 如果 GraphStore 中有此顶点，用 CSR 精确度数
        if let Some(vid) = self.store.find_vertex_by_label(node) {
            let exact_out = self.store.out_degree(vid) as u64;
            let exact_in = self.store.in_degree(vid) as u64;
            return DegreeQueryResult {
                node: node.to_string(),
                out_degree: exact_out,
                in_degree: exact_in,
                // 权重仍走 sketch（GraphStore 不跟踪权重）
                total_weight: sketch_deg.total_weight,
            };
        }

        // 兜底：sketch 近似值
        sketch_deg
    }

    /// 重量级边列表（走 sketch）
    pub fn heavy_edges(&self) -> Vec<&EdgeEntry> {
        self.sketch.heavy_edges()
    }

    /// Top-K 节点（走 sketch 权重排名）
    pub fn top_nodes(&self, k: usize) -> Vec<DegreeQueryResult> {
        self.sketch.top_nodes(k)
    }

    /// 边数（走 sketch，含流式重复边计数）
    pub fn edge_count(&self) -> u64 {
        self.sketch.edge_count()
    }

    /// 节点数（走 GraphStore 精确值）
    pub fn node_count(&self) -> usize {
        self.store.vertex_count() as usize
    }

    // ──────────────────────────────────────────────────────────
    // GraphStore 加速接口（KG-plan Phase 3 新增）
    // ──────────────────────────────────────────────────────────

    /// 冻结 CSR — 批量导入后调用，加速后续度数查询
    pub fn freeze(&mut self) {
        self.store.freeze();
    }

    /// 合并 delta 区到 CSR（周期性 compact，清理墓碑）
    pub fn compact(&mut self) {
        self.store.compact();
    }

    /// 获取内部 GraphStore 的引用（供外部图遍历使用）
    pub fn store(&self) -> &GraphStore {
        &self.store
    }

    /// 获取内部 sketch 的引用
    pub fn sketch(&self) -> &HourglassSketch {
        &self.sketch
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
