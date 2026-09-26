//! GraphStore — 统一图存储层（CSR 压缩邻接表）
//!
//! 架构（KG-plan Phase 0）：
//!   - CSR 压缩邻接表：千万节点级图遍历 O(degree)
//!   - freeze / delta / compact 机制：批量构建后增量更新
//!   - 出边 + 入边双向 CSR
//!   - 顶点/边属性列存（复用 TypedColumn）
//!   - rowid ↔ VertexId 双向映射
//!
//! 上层能力（后续 Phase）：
//!   - KgReasoner 推理（Phase 1）
//!   - GraphRAG 融合（Phase 2）
//!   - GraphStream 摘要（Phase 3）
//!   - Cypher 子集查询（Phase 4）

use std::collections::HashMap;

use pks_common::column_value::ColumnValue;

/// 顶点 ID（内部连续编号，和 rowid 双向映射）
pub type VertexId = u64;

/// 边 ID
pub type EdgeId = u64;

/// 边目标 — CSR 邻居数组的元素
///
/// 在出边 CSR 中：`dst` 是目标顶点
/// 在入边 CSR 中：`dst` 是源顶点（边的来源）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeTarget {
    pub dst: VertexId,
    pub edge_id: EdgeId,
}

/// 边方向
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EdgeDir {
    Out,
    In,
    Both,
}

impl EdgeDir {
    /// 根据箭头方向构建（left=true 表示 <-，right=true 表示 ->）
    pub fn from_arrow(left: bool, right: bool) -> Self {
        match (left, right) {
            (false, true) => EdgeDir::Out,
            (true, false) => EdgeDir::In,
            (true, true) | (false, false) => EdgeDir::Both,
        }
    }
}

/// 图统计信息
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct GraphStats {
    pub vertex_count: u64,
    pub edge_count: u64,
    pub frozen: bool,
    pub delta_out_count: usize,
    pub delta_in_count: usize,
}

/// 图存储主体 — 一个统一底座，N 个上层能力共享
///
/// 内存布局：
/// ```text
/// ┌─────────────────────────────────────┐
/// │ out_edges: CsrAdjacency (CSR 出边)   │
/// │ in_edges:  CsrAdjacency (CSR 入边)   │
/// ├─────────────────────────────────────┤
/// │ vertex_labels[rowid] → 标签/类型     │
/// │ vertex_rowids[vid] → 外部 rowid      │
/// │ edge_labels[eid] → 谓词/类型         │
/// │ edge_src[eid] / edge_dst[eid]        │
/// ├─────────────────────────────────────┤
/// │ rowid_to_vid: HashMap 反向映射       │
/// │ label_to_vids: 标签倒排              │
/// └─────────────────────────────────────┘
/// ```
pub struct GraphStore {
    /// CSR 邻接表（出边）
    pub(crate) out_edges: super::csr::CsrAdjacency,
    /// CSR 邻接表（入边，逆向遍历用）
    pub(crate) in_edges: super::csr::CsrAdjacency,

    // ── 顶点元数据（按 VertexId 索引）──
    /// 顶点标签/类型（None = 未设置）
    pub(crate) vertex_labels: Vec<Option<String>>,
    /// 顶点对应的外部 rowid
    pub(crate) vertex_rowids: Vec<u64>,
    /// 顶点属性（稀疏存储，后续 Phase 可改为 TypedColumn 列存）
    pub(crate) vertex_props: HashMap<VertexId, HashMap<String, ColumnValue>>,

    // ── 边元数据（按 EdgeId 索引）──
    /// 边标签/谓词（None = 未设置）
    pub(crate) edge_labels: Vec<Option<String>>,
    /// 边的源顶点
    pub(crate) edge_src: Vec<VertexId>,
    /// 边的目标顶点
    pub(crate) edge_dst: Vec<VertexId>,
    /// 边属性（稀疏存储；读路径接线中，先落 schema）
    #[allow(dead_code)]
    pub(crate) edge_props: HashMap<EdgeId, HashMap<String, ColumnValue>>,

    // ── 映射与索引 ──
    /// 外部 rowid → 内部 VertexId
    pub(crate) rowid_to_vid: HashMap<u64, VertexId>,
    /// 标签 → 顶点列表（倒排索引，用于按标签查找）
    pub(crate) label_to_vids: HashMap<String, Vec<VertexId>>,

    // ── 状态 ──
    /// 下一个可用的 EdgeId
    pub(crate) next_edge_id: u64,
    /// 顶点数量
    pub(crate) vertex_count: u64,
    /// 边数量（不含墓碑标记的已删除边）
    pub(crate) edge_count: u64,
    /// CSR 是否已冻结
    pub(crate) frozen: bool,
    /// 是否有未持久化的修改
    pub(crate) dirty: bool,
}

impl Default for GraphStore {
    fn default() -> Self {
        Self::new()
    }
}

mod build;
mod query;

#[cfg(test)]
mod coverage_tests;
