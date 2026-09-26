//! 读面：邻居遍历 / 度数 / 标签与 rowid 查找 / 端点与属性访问。

use std::collections::HashMap;

use pks_common::column_value::ColumnValue;

use super::{EdgeDir, EdgeTarget, EdgeId, GraphStats, GraphStore, VertexId};

impl GraphStore {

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
