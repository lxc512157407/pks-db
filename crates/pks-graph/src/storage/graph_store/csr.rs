//! CSR（Compressed Sparse Row）压缩邻接表
//!
//! 内存布局：
//! ```text
//! node_offsets:  [0, 3, 5, 5, 8, ...]   长度 V+1
//!                  ↓     ↓     ↓
//! neighbors:     [A,B,C, D,E, , F,G,H, ...]  连续内存，cache 友好
//!                  ^^^^^^^  ^^^    ^^^^^
//!                  节点0    节点1  节点3
//! ```
//!
//! 生命周期：
//! 1. **构建期**（frozen=false）：边累积在 `build_edges` 临时缓冲
//! 2. **freeze()**：从 build_edges 批量构建 CSR（排序 + 前缀和）
//! 3. **冻结期**（frozen=true）：新增边走 `delta` HashMap
//! 4. **compact()**：合并 delta 到 CSR，清除墓碑

use std::collections::{HashMap, HashSet};

use super::types::{EdgeTarget, VertexId};

/// CSR 邻接表
pub struct CsrAdjacency {
    /// 长度 V+1，node_offsets[i] = 节点 i 的邻居在 neighbors 里的起始下标
    pub(crate) node_offsets: Vec<u64>,
    /// 所有邻居边紧凑排列（连续内存，cache 友好）
    pub(crate) neighbors: Vec<EdgeTarget>,
    /// 当前是否冻结（true=CSR 已构建，新增走 delta）
    pub(crate) frozen: bool,
    /// 构建期的临时边缓冲（freeze 后清空）
    pub(crate) build_edges: Vec<(VertexId, EdgeTarget)>,
    /// Delta 增量区（CSR 冻结后的新增边）
    pub(crate) delta: HashMap<VertexId, Vec<EdgeTarget>>,
    /// 墓碑（软删除的 edge_id 集合，compact 时物理清除）
    pub(crate) tombstones: HashSet<u64>,
}

impl Default for CsrAdjacency {
    fn default() -> Self {
        Self::new()
    }
}

impl CsrAdjacency {
    pub fn new() -> Self {
        CsrAdjacency {
            node_offsets: Vec::new(),
            neighbors: Vec::new(),
            frozen: false,
            build_edges: Vec::new(),
            delta: HashMap::new(),
            tombstones: HashSet::new(),
        }
    }

    /// 添加边
    ///
    /// frozen=false → 临时缓冲；frozen=true → delta 区
    pub fn add_edge(&mut self, src: VertexId, target: EdgeTarget) {
        if self.frozen {
            self.delta.entry(src).or_default().push(target);
        } else {
            self.build_edges.push((src, target));
        }
    }

    /// 软删除边（墓碑标记）。返回是否为首次标记（重复标记返回 false）。
    pub fn remove_edge(&mut self, edge_id: u64) -> bool {
        self.tombstones.insert(edge_id)
    }

    /// 构建 CSR（从 build_edges 批量构建）
    ///
    /// 算法：
    /// 1. 统计每个顶点的出度
    /// 2. 前缀和 → offsets 数组
    /// 3. 填充 neighbors 数组
    pub fn freeze(&mut self, vertex_count: usize) {
        if self.frozen {
            return;
        }

        // 统计出度
        let mut degrees = vec![0u64; vertex_count];
        for (src, _) in &self.build_edges {
            if (*src as usize) < vertex_count {
                degrees[*src as usize] += 1;
            }
        }

        // 前缀和 → offsets（长度 V+1）
        self.node_offsets = Vec::with_capacity(vertex_count + 1);
        let mut sum = 0u64;
        self.node_offsets.push(0);
        for &d in &degrees {
            sum += d;
            self.node_offsets.push(sum);
        }

        // 填充 neighbors
        let total = sum as usize;
        self.neighbors.clear();
        self.neighbors.reserve(total);
        for _ in 0..total {
            self.neighbors.push(EdgeTarget { dst: 0, edge_id: 0 });
        }

        // pos[v] = next write position for vertex v, starting at node_offsets[v]
        let mut pos = self.node_offsets[..vertex_count].to_vec();
        for (src, target) in self.build_edges.drain(..) {
            let s = src as usize;
            if s < vertex_count {
                let idx = pos[s] as usize;
                if idx < self.neighbors.len() {
                    self.neighbors[idx] = target;
                }
                pos[s] += 1;
            }
        }

        self.build_edges.shrink_to_fit();
        self.frozen = true;
    }

    /// 合并 delta 到 CSR（清除墓碑 + 重建 CSR）
    pub fn compact(&mut self, vertex_count: usize) {
        if !self.frozen {
            self.freeze(vertex_count);
            return;
        }

        // 收集所有存活边（CSR + delta，排除墓碑）
        let mut all_edges: Vec<(VertexId, EdgeTarget)> = Vec::new();

        // CSR 中的存活边
        for v in 0..vertex_count {
            let slice = self.neighbors_slice(v as VertexId);
            for t in slice {
                if !self.tombstones.contains(&t.edge_id) {
                    all_edges.push((v as VertexId, *t));
                }
            }
        }

        // delta 中的存活边
        for (src, targets) in &self.delta {
            for t in targets {
                if !self.tombstones.contains(&t.edge_id) {
                    all_edges.push((*src, *t));
                }
            }
        }

        // 清除 delta 和墓碑
        self.delta.clear();
        self.tombstones.clear();

        // 重建 CSR
        self.frozen = false;
        self.build_edges = all_edges;
        self.freeze(vertex_count);
    }

    /// CSR 邻居切片（仅 CSR 部分，不含 delta）
    ///
    /// freeze 前返回空切片。
    pub fn neighbors_slice(&self, v: VertexId) -> &[EdgeTarget] {
        if !self.frozen || self.node_offsets.is_empty() {
            return &[];
        }
        let idx = v as usize;
        if idx + 1 >= self.node_offsets.len() {
            return &[];
        }
        let start = self.node_offsets[idx] as usize;
        let end = self.node_offsets[idx + 1] as usize;
        if start <= end && end <= self.neighbors.len() {
            &self.neighbors[start..end]
        } else {
            &[]
        }
    }

    /// 全量邻居（CSR + delta，排除墓碑），返回 owned Vec
    ///
    /// freeze 前扫描 build_edges（O(E)），freeze 后走 CSR + delta（O(degree)）。
    pub fn neighbors_vec(&self, v: VertexId) -> Vec<EdgeTarget> {
        if !self.frozen {
            // Pre-freeze: scan build_edges
            return self
                .build_edges
                .iter()
                .filter(|(src, _)| *src == v)
                .filter(|(_, t)| !self.tombstones.contains(&t.edge_id))
                .map(|(_, t)| *t)
                .collect();
        }

        // Post-freeze: CSR + delta
        let mut result: Vec<EdgeTarget> = self
            .neighbors_slice(v)
            .iter()
            .filter(|t| !self.tombstones.contains(&t.edge_id))
            .copied()
            .collect();

        if let Some(delta_targets) = self.delta.get(&v) {
            result.extend(
                delta_targets
                    .iter()
                    .filter(|t| !self.tombstones.contains(&t.edge_id))
                    .copied(),
            );
        }
        result
    }

    /// 度数（CSR + delta，排除墓碑）
    pub fn degree(&self, v: VertexId) -> usize {
        if !self.frozen {
            // Pre-freeze: scan build_edges
            return self
                .build_edges
                .iter()
                .filter(|(src, _)| *src == v)
                .filter(|(_, t)| !self.tombstones.contains(&t.edge_id))
                .count();
        }

        // Post-freeze: CSR + delta
        let csr_slice = self.neighbors_slice(v);
        let csr_alive = csr_slice
            .iter()
            .filter(|t| !self.tombstones.contains(&t.edge_id))
            .count();
        let delta_alive = self
            .delta
            .get(&v)
            .map(|targets| {
                targets
                    .iter()
                    .filter(|t| !self.tombstones.contains(&t.edge_id))
                    .count()
            })
            .unwrap_or(0);
        csr_alive + delta_alive
    }

    /// delta 区条目数（调试/统计用）
    pub fn delta_len(&self) -> usize {
        self.delta.values().map(|v| v.len()).sum()
    }

    /// 墓碑数量
    pub fn tombstone_count(&self) -> usize {
        self.tombstones.len()
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }
}

#[cfg(test)]
mod csr_adjacency_tests {
    use super::*;

    fn edge(dst: u64, edge_id: u64) -> EdgeTarget {
        EdgeTarget { dst, edge_id }
    }

    /// freeze 前后邻居可见性（build_edges → CSR）
    #[test]
    fn freeze_makes_neighbors_visible_via_csr() {
        let mut csr = CsrAdjacency::new();
        csr.add_edge(0, edge(1, 100));
        csr.add_edge(0, edge(2, 101));
        csr.add_edge(1, edge(0, 102));

        // freeze 前：build_edges 扫描可见
        assert_eq!(csr.neighbors_vec(0).len(), 2);
        assert!(!csr.is_frozen());

        csr.freeze(3);
        assert!(csr.is_frozen());
        assert_eq!(csr.neighbors_slice(0).len(), 2, "CSR 切片");
        assert_eq!(csr.degree(0), 2);
        assert_eq!(csr.degree(1), 1);
        assert_eq!(csr.degree(2), 0, "孤立点度 0");
        // freeze 幂等
        csr.freeze(3);
        assert_eq!(csr.degree(0), 2);
    }

    /// 冻结后新增边走 delta 区，neighbors_vec 合并两区
    #[test]
    fn post_freeze_delta_edges_merge_in_view() {
        let mut csr = CsrAdjacency::new();
        csr.add_edge(0, edge(1, 1));
        csr.freeze(2);

        csr.add_edge(0, edge(5, 2)); // delta
        assert_eq!(csr.delta_len(), 1);
        // neighbors_slice 只含 CSR；neighbors_vec 合并
        assert_eq!(csr.neighbors_slice(0).len(), 1);
        assert_eq!(csr.neighbors_vec(0).len(), 2, "CSR+delta 合并视图");
        assert_eq!(csr.degree(0), 2);
    }

    /// 墓碑软删除：过滤视图 + compact 物理清除
    #[test]
    fn tombstones_filter_then_compact_purges() {
        let mut csr = CsrAdjacency::new();
        csr.add_edge(0, edge(1, 10));
        csr.add_edge(0, edge(2, 11));
        csr.freeze(3);
        csr.add_edge(0, edge(3, 12)); // delta

        csr.remove_edge(11); // 软删 CSR 边
        csr.remove_edge(12); // 软删 delta 边

        assert_eq!(csr.tombstone_count(), 2);
        assert_eq!(csr.degree(0), 1, "墓碑边不可见");
        assert_eq!(csr.neighbors_vec(0), vec![edge(1, 10)]);

        // compact：物理清除墓碑 + 合并 delta
        csr.compact(3);
        assert_eq!(csr.tombstone_count(), 0, "compact 清墓碑");
        assert_eq!(csr.delta_len(), 0, "compact 清 delta");
        assert_eq!(csr.degree(0), 1);
        assert_eq!(csr.neighbors_slice(0).len(), 1, "重建后 CSR 含存活边");
    }

    /// compact 未 freeze 时自动 freeze
    #[test]
    fn compact_before_freeze_freezes() {
        let mut csr = CsrAdjacency::new();
        csr.add_edge(0, edge(1, 1));
        csr.compact(2);
        assert!(csr.is_frozen(), "compact 隐式 freeze");
        assert_eq!(csr.degree(0), 1);
    }

    /// 边界：越界顶点/空图
    #[test]
    fn boundary_vertices_and_empty() {
        let mut csr = CsrAdjacency::new();
        csr.freeze(0); // 空图
        assert_eq!(csr.degree(0), 0);
        assert!(csr.neighbors_slice(0).is_empty());

        let mut csr2 = CsrAdjacency::new();
        csr2.add_edge(0, edge(1, 1));
        csr2.freeze(1); // 顶点数 1，src=0 合法
        assert_eq!(csr2.degree(0), 1);
        assert_eq!(csr2.degree(99), 0, "越界顶点度 0");
        assert!(csr2.neighbors_slice(99).is_empty());
    }

    /// freeze 前墓碑同样过滤 build_edges 视图
    #[test]
    fn pre_freeze_tombstone_filters_build_edges() {
        let mut csr = CsrAdjacency::new();
        csr.add_edge(0, edge(1, 1));
        csr.add_edge(0, edge(2, 2));
        csr.remove_edge(1);
        assert_eq!(csr.degree(0), 1, "freeze 前墓碑生效");
        csr.freeze(2);
        assert_eq!(csr.degree(0), 1, "freeze 后仍过滤");
    }
}
