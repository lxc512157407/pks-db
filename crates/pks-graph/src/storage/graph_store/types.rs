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

impl GraphStore {
    /// 创建空图
    pub fn new() -> Self {
        GraphStore {
            out_edges: super::csr::CsrAdjacency::new(),
            in_edges: super::csr::CsrAdjacency::new(),
            vertex_labels: Vec::new(),
            vertex_rowids: Vec::new(),
            vertex_props: HashMap::new(),
            edge_labels: Vec::new(),
            edge_src: Vec::new(),
            edge_dst: Vec::new(),
            edge_props: HashMap::new(),
            rowid_to_vid: HashMap::new(),
            label_to_vids: HashMap::new(),
            next_edge_id: 0,
            vertex_count: 0,
            edge_count: 0,
            frozen: false,
            dirty: false,
        }
    }

    // ──────────────────────────────────────────────────────────
    // 批量构建
    // ──────────────────────────────────────────────────────────

    /// 批量构建（从边列表，自动构建 CSR）
    ///
    /// 比 `add_edge` 逐条插入快 10×（一次 freeze 统一构建 CSR）。
    /// 顶点 ID 从边中自动推断，标签默认为 None。
    pub fn build_from_edges(edges: &[(VertexId, VertexId, &str)]) -> Self {
        // BATCH4-🔴-4 修复：空 edges 直接返回空 GraphStore，
        // 避免 unwrap_or(0) → ensure_vertices_up_to(0) 创建幻影顶点 0。
        if edges.is_empty() {
            return GraphStore::new();
        }

        let mut store = GraphStore::new();

        // 推断最大顶点 ID，自动创建顶点
        let max_vid = edges
            .iter()
            .flat_map(|(s, d, _)| [*s, *d])
            .max()
            .unwrap_or(0);
        store.ensure_vertices_up_to(max_vid);

        // 批量加边
        for &(src, dst, label) in edges {
            store.add_edge(src, dst, label);
        }

        store.freeze();
        store
    }

    // ──────────────────────────────────────────────────────────
    // freeze / compact
    // ──────────────────────────────────────────────────────────

    /// 冻结 CSR — 之后的插入走 delta 区
    pub fn freeze(&mut self) {
        if self.frozen {
            return;
        }
        let vc = self.vertex_count as usize;
        self.out_edges.freeze(vc);
        self.in_edges.freeze(vc);
        self.frozen = true;
    }

    /// 合并 delta 到 CSR（周期性 compact，清理墓碑）
    pub fn compact(&mut self) {
        if !self.frozen {
            self.freeze();
            return;
        }
        let vc = self.vertex_count as usize;
        self.out_edges.compact(vc);
        self.in_edges.compact(vc);
        self.dirty = true;
    }

    // ──────────────────────────────────────────────────────────
    // 增删
    // ──────────────────────────────────────────────────────────

    /// 确保顶点 0..=vid 全部存在（不足则补齐）
    pub(crate) fn ensure_vertices_up_to(&mut self, vid: VertexId) {
        while self.vertex_labels.len() <= vid as usize {
            let new_vid = self.vertex_labels.len() as VertexId;
            self.vertex_labels.push(None);
            // 默认 rowid = vid
            let rowid = new_vid;
            self.vertex_rowids.push(rowid);
            self.rowid_to_vid.insert(rowid, new_vid);
            self.vertex_count += 1;
        }
    }

    /// 添加顶点
    ///
    /// 返回分配的 VertexId。如果 rowid 已存在则返回已有 VertexId。
    pub fn add_vertex(&mut self, rowid: u64, label: &str) -> VertexId {
        // 如果 rowid 已存在，更新标签并返回已有 vid
        if let Some(&vid) = self.rowid_to_vid.get(&rowid) {
            if !label.is_empty() {
                let old_label = self.vertex_labels[vid as usize].replace(label.to_string());
                if let Some(old) = old_label
                    && old != label
                {
                    self.label_to_vids
                        .entry(old)
                        .or_default()
                        .retain(|&v| v != vid);
                }
                self.label_to_vids
                    .entry(label.to_string())
                    .or_default()
                    .push(vid);
            }
            return vid;
        }

        let vid = self.vertex_labels.len() as VertexId;
        self.vertex_labels.push(if label.is_empty() {
            None
        } else {
            Some(label.to_string())
        });
        self.vertex_rowids.push(rowid);
        self.rowid_to_vid.insert(rowid, vid);
        if !label.is_empty() {
            self.label_to_vids
                .entry(label.to_string())
                .or_default()
                .push(vid);
        }
        self.vertex_count += 1;
        self.dirty = true;
        vid
    }

    /// 添加边
    ///
    /// 如果 src/dst 不存在会自动创建。返回分配的 EdgeId。
    pub fn add_edge(&mut self, src: VertexId, dst: VertexId, label: &str) -> EdgeId {
        self.ensure_vertices_up_to(src.max(dst));

        let edge_id = self.next_edge_id;
        self.next_edge_id += 1;

        // 存储边元数据
        let idx = edge_id as usize;
        while self.edge_labels.len() <= idx {
            self.edge_labels.push(None);
            self.edge_src.push(0);
            self.edge_dst.push(0);
        }
        self.edge_labels[idx] = if label.is_empty() {
            None
        } else {
            Some(label.to_string())
        };
        self.edge_src[idx] = src;
        self.edge_dst[idx] = dst;

        // 写入 CSR（或 delta 区）
        let target = EdgeTarget { dst, edge_id };
        let reverse_target = EdgeTarget { dst: src, edge_id };
        self.out_edges.add_edge(src, target);
        self.in_edges.add_edge(dst, reverse_target);

        self.edge_count += 1;
        self.dirty = true;
        edge_id
    }

    /// 删除边（软删除 — 墓碑标记，compact 时物理清除）
    pub fn remove_edge(&mut self, edge_id: EdgeId) {
        self.out_edges.remove_edge(edge_id);
        self.in_edges.remove_edge(edge_id);
        if self.edge_count > 0 {
            self.edge_count -= 1;
        }
        self.dirty = true;
    }

    // ──────────────────────────────────────────────────────────
    // 邻居查找（CSR 原生 O(degree)）
    // ──────────────────────────────────────────────────────────

    /// 出边邻居 — CSR 切片（不含 delta 区，最快路径）
    ///
    /// 仅在 freeze 后可用。不含已被墓碑标记的边（通过 neighbors_all 过滤）。
    pub fn out_neighbors(&self, v: VertexId) -> &[EdgeTarget] {
        self.out_edges.neighbors_slice(v)
    }

    /// 入边邻居 — CSR 切片（不含 delta 区）
    pub fn in_neighbors(&self, v: VertexId) -> &[EdgeTarget] {
        self.in_edges.neighbors_slice(v)
    }

    /// 出边邻居 — 全量（CSR + delta，排除墓碑），返回 owned Vec
    pub fn out_neighbors_all(&self, v: VertexId) -> Vec<EdgeTarget> {
        self.out_edges.neighbors_vec(v)
    }

    /// 入边邻居 — 全量（CSR + delta，排除墓碑），返回 owned Vec
    pub fn in_neighbors_all(&self, v: VertexId) -> Vec<EdgeTarget> {
        self.in_edges.neighbors_vec(v)
    }

    /// 按方向获取邻居
    pub fn neighbors_all(&self, v: VertexId, dir: EdgeDir) -> Vec<EdgeTarget> {
        match dir {
            EdgeDir::Out => self.out_neighbors_all(v),
            EdgeDir::In => self.in_neighbors_all(v),
            EdgeDir::Both => {
                let mut result = self.out_neighbors_all(v);
                result.extend(self.in_neighbors_all(v));
                result
            }
        }
    }

    /// 出度（CSR + delta，排除墓碑）
    pub fn out_degree(&self, v: VertexId) -> usize {
        self.out_edges.degree(v)
    }

    /// 入度（CSR + delta，排除墓碑）
    pub fn in_degree(&self, v: VertexId) -> usize {
        self.in_edges.degree(v)
    }

    // ──────────────────────────────────────────────────────────
    // 查询辅助
    // ──────────────────────────────────────────────────────────

    /// 按标签查找顶点
    pub fn find_vertices_by_label(&self, label: &str) -> &[VertexId] {
        self.label_to_vids
            .get(label)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// 按标签查找第一个顶点
    pub fn find_vertex_by_label(&self, label: &str) -> Option<VertexId> {
        self.label_to_vids
            .get(label)
            .and_then(|v| v.first().copied())
    }

    /// rowid → VertexId
    pub fn vertex_id_by_rowid(&self, rowid: u64) -> Option<VertexId> {
        self.rowid_to_vid.get(&rowid).copied()
    }

    /// VertexId → rowid
    pub fn rowid_by_vertex_id(&self, vid: VertexId) -> Option<u64> {
        self.vertex_rowids.get(vid as usize).copied()
    }

    /// 获取顶点标签
    pub fn vertex_label(&self, vid: VertexId) -> Option<&str> {
        self.vertex_labels
            .get(vid as usize)
            .and_then(|l| l.as_deref())
    }

    /// 获取边标签
    pub fn edge_label(&self, edge_id: EdgeId) -> Option<&str> {
        self.edge_labels
            .get(edge_id as usize)
            .and_then(|l| l.as_deref())
    }

    /// 获取边的源/目标顶点
    pub fn edge_endpoints(&self, edge_id: EdgeId) -> Option<(VertexId, VertexId)> {
        let idx = edge_id as usize;
        if idx < self.edge_src.len() {
            Some((self.edge_src[idx], self.edge_dst[idx]))
        } else {
            None
        }
    }

    /// 获取顶点属性
    pub fn vertex_property(&self, vid: VertexId, key: &str) -> Option<&ColumnValue> {
        self.vertex_props.get(&vid).and_then(|m| m.get(key))
    }

    /// 设置顶点属性
    pub fn set_vertex_property(&mut self, vid: VertexId, key: &str, value: ColumnValue) {
        self.vertex_props
            .entry(vid)
            .or_default()
            .insert(key.to_string(), value);
        self.dirty = true;
    }

    // ──────────────────────────────────────────────────────────
    // 基本访问器
    // ──────────────────────────────────────────────────────────

    pub fn vertex_count(&self) -> u64 {
        self.vertex_count
    }

    pub fn edge_count(&self) -> u64 {
        self.edge_count
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn stats(&self) -> GraphStats {
        GraphStats {
            vertex_count: self.vertex_count,
            edge_count: self.edge_count,
            frozen: self.frozen,
            delta_out_count: self.out_edges.delta_len(),
            delta_in_count: self.in_edges.delta_len(),
        }
    }

    /// 导出所有边（用于持久化和测试）
    pub(crate) fn all_edges(&self) -> Vec<(VertexId, VertexId, EdgeId, Option<&str>)> {
        let mut result = Vec::with_capacity(self.edge_count as usize);
        for vid in 0..self.vertex_count {
            let targets = self.out_edges.neighbors_vec(vid);
            for t in targets {
                let label = self
                    .edge_labels
                    .get(t.edge_id as usize)
                    .and_then(|l| l.as_deref());
                result.push((vid, t.dst, t.edge_id, label));
            }
        }
        result
    }
}
