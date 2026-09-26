//! 构建与写面：CSR 构建 / freeze / compact / 增删顶点边。

use std::collections::HashMap;

use pks_common::column_value::ColumnValue;

use super::{EdgeDir, EdgeTarget, EdgeId, GraphStats, GraphStore, VertexId};

impl GraphStore {
    /// 创建空图
    pub fn new() -> Self {
        GraphStore {
            out_edges: super::super::csr::CsrAdjacency::new(),
            in_edges: super::super::csr::CsrAdjacency::new(),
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
    ///
    /// 返回是否发生了实际删除（首次墓碑）。重复删除 / 幻影 id 不再扣减
    /// edge_count——墓碑集合幂等但计数原先无条件递减，双删路径下
    /// edge_count 相对活边数持续漂移（R17 graph_proptests B1 最小反例实锤：
    /// 5 边双删 1 条 → edge_count=3 vs 活边 4），stats / 序列化随之失真。
    pub fn remove_edge(&mut self, edge_id: EdgeId) -> bool {
        let newly_removed = self.out_edges.remove_edge(edge_id);
        self.in_edges.remove_edge(edge_id);
        if newly_removed && edge_id < self.next_edge_id && self.edge_count > 0 {
            self.edge_count -= 1;
        }
        self.dirty = true;
        newly_removed
    }

    // ──────────────────────────────────────────────────────────
    // 邻居查找（CSR 原生 O(degree)）
    // ──────────────────────────────────────────────────────────
}
