//! GraphStore — 图查询引擎
//!
//! 算法（均基于 CSR 邻居查找，O(degree) per hop）：
//!   - K-hop BFS 遍历（可带边标签过滤）
//!   - 最短路径（无权 BFS）
//!   - 全连通分量（BFS / Union-Find）
//!   - PageRank（迭代算法）
//!   - 图模式匹配（Cypher 子集 — Phase 0 基础版）

use std::collections::{HashMap, HashSet, VecDeque};

use super::types::{EdgeDir, EdgeTarget, GraphStore, VertexId};

impl GraphStore {
    /// K-hop 遍历（BFS，限制深度）
    ///
    /// 返回从 src 出发、k 跳以内可达的所有顶点（不含 src 自身）。
    /// `edge_filter` 可选过滤边标签（如 Some("KNOWS") 只走 KNOWS 边）。
    pub fn k_hop(&self, src: VertexId, k: usize, edge_filter: Option<&str>) -> Vec<VertexId> {
        if (src as u64) >= self.vertex_count || k == 0 {
            return Vec::new();
        }

        let mut visited = HashSet::new();
        visited.insert(src);
        let mut current = vec![src];

        for _ in 0..k {
            let mut next = Vec::new();
            for &v in &current {
                for target in self.out_neighbors_all(v) {
                    // 边标签过滤
                    if let Some(filter) = edge_filter {
                        let label_matches = self
                            .edge_label(target.edge_id)
                            .map(|l| l == filter)
                            .unwrap_or(false);
                        if !label_matches {
                            continue;
                        }
                    }
                    if visited.insert(target.dst) {
                        next.push(target.dst);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            current = next;
        }

        visited.remove(&src);
        visited.into_iter().collect()
    }

    /// K-hop 遍历（带逐跳谓词列表过滤）
    ///
    /// `predicates[i]` 限制第 i+1 跳的边标签。
    /// 用于 KgReasoner 的 PathQuery：沿指定谓词链推理。
    pub fn k_hop_filtered(&self, src: VertexId, predicates: &[&str]) -> Vec<VertexId> {
        if (src as u64) >= self.vertex_count || predicates.is_empty() {
            return Vec::new();
        }

        let mut visited = HashSet::new();
        visited.insert(src);
        let mut current = vec![src];

        for hop_pred in predicates {
            let mut next = Vec::new();
            for &v in &current {
                for target in self.out_neighbors_all(v) {
                    let label_matches = self
                        .edge_label(target.edge_id)
                        .map(|l| l == *hop_pred)
                        .unwrap_or(false);
                    if label_matches && visited.insert(target.dst) {
                        next.push(target.dst);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            current = next;
        }

        visited.remove(&src);
        visited.into_iter().collect()
    }

    /// 最短路径（无权 BFS）
    ///
    /// 返回 src → dst 的最短路径（含两端），不存在则返回 None。
    pub fn shortest_path(&self, src: VertexId, dst: VertexId) -> Option<Vec<VertexId>> {
        if src == dst {
            return if (src as u64) < self.vertex_count {
                Some(vec![src])
            } else {
                None
            };
        }
        if (src as u64) >= self.vertex_count || (dst as u64) >= self.vertex_count {
            return None;
        }

        let mut parent: HashMap<VertexId, VertexId> = HashMap::new();
        let mut visited = HashSet::new();
        let mut queue = VecDeque::new();
        visited.insert(src);
        queue.push_back(src);

        while let Some(v) = queue.pop_front() {
            for target in self.out_neighbors_all(v) {
                if visited.insert(target.dst) {
                    parent.insert(target.dst, v);
                    if target.dst == dst {
                        // 重建路径
                        let mut path = vec![dst];
                        let mut cur = dst;
                        while cur != src {
                            cur = *parent.get(&cur).unwrap();
                            path.push(cur);
                        }
                        path.reverse();
                        return Some(path);
                    }
                    queue.push_back(target.dst);
                }
            }
        }
        None
    }

    /// 全连通分量（BFS）
    ///
    /// 返回所有连通分量，每个分量是顶点列表。
    /// 使用出边 + 入边双向遍历（无向连通性）。
    pub fn connected_components(&self) -> Vec<Vec<VertexId>> {
        if self.vertex_count == 0 {
            return Vec::new();
        }

        let mut visited = vec![false; self.vertex_count as usize];
        let mut components = Vec::new();

        for start in 0..self.vertex_count {
            if visited[start as usize] {
                continue;
            }
            let mut component = Vec::new();
            let mut queue = VecDeque::new();
            queue.push_back(start);
            visited[start as usize] = true;

            while let Some(v) = queue.pop_front() {
                component.push(v);
                // 出边 + 入边（无向连通性）
                for target in self.neighbors_all(v, EdgeDir::Both) {
                    let next = target.dst;
                    if (next as usize) < visited.len() && !visited[next as usize] {
                        visited[next as usize] = true;
                        queue.push_back(next);
                    }
                }
            }
            components.push(component);
        }
        components
    }

    /// PageRank（迭代算法）
    ///
    /// `iterations`: 迭代轮数（通常 20-100）
    /// `damping`: 阻尼系数（通常 0.85）
    ///
    /// 返回 `(VertexId, score)` 列表，按分数降序排列。
    pub fn pagerank(&self, iterations: usize, damping: f64) -> Vec<(VertexId, f64)> {
        let n = self.vertex_count as usize;
        if n == 0 {
            return Vec::new();
        }

        let mut rank = vec![1.0 / n as f64; n];
        let base = (1.0 - damping) / n as f64;

        for _ in 0..iterations {
            let mut new_rank = vec![base; n];
            let mut dangling_sum = 0.0_f64;

            for v in 0..n {
                let neighbors = self.out_neighbors_all(v as VertexId);
                let out_deg = neighbors.len();
                if out_deg == 0 {
                    // 悬挂节点：均分给所有节点
                    dangling_sum += rank[v];
                } else {
                    let share = damping * rank[v] / out_deg as f64;
                    for target in neighbors {
                        let d = target.dst as usize;
                        if d < n {
                            new_rank[d] += share;
                        }
                    }
                }
            }

            // 分配悬挂节点的 rank
            if dangling_sum > 0.0 {
                let redistribution = damping * dangling_sum / n as f64;
                for v in &mut new_rank {
                    *v += redistribution;
                }
            }

            rank = new_rank;
        }

        let mut result: Vec<(VertexId, f64)> = (0..n)
            .map(|i| (i as VertexId, rank[i]))
            .collect();
        result.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        result
    }

    // ──────────────────────────────────────────────────────────
    // 图模式匹配（Cypher 子集 — 基础版，Phase 4 扩展完整解析器）
    // ──────────────────────────────────────────────────────────

    /// 1-hop 模式匹配
    ///
    /// 等价 Cypher: `MATCH (src)-[:label]->(dst) RETURN dst`
    ///
    /// `src_label`: 起点标签过滤（None = 不过滤）
    /// `edge_label`: 边标签过滤（None = 不过滤）
    /// `dst_label`: 终点标签过滤（None = 不过滤）
    /// `dir`: 遍历方向
    pub fn match_1hop(
        &self,
        src_label: Option<&str>,
        edge_label: Option<&str>,
        dst_label: Option<&str>,
        dir: EdgeDir,
    ) -> Vec<(VertexId, EdgeTarget)> {
        let mut results = Vec::new();

        // 确定起点集合
        let starts: Vec<VertexId> = match src_label {
            Some(label) => self.find_vertices_by_label(label).to_vec(),
            None => (0..self.vertex_count).collect(),
        };

        for src in starts {
            for target in self.neighbors_all(src, dir) {
                // 边标签过滤
                if let Some(el) = edge_label {
                    if !self
                        .edge_label(target.edge_id)
                        .map(|l| l == el)
                        .unwrap_or(false)
                    {
                        continue;
                    }
                }
                // 终点标签过滤
                if let Some(dl) = dst_label {
                    if !self
                        .vertex_label(target.dst)
                        .map(|l| l == dl)
                        .unwrap_or(false)
                    {
                        continue;
                    }
                }
                results.push((src, target));
            }
        }
        results
    }

    /// 多跳链式匹配
    ///
    /// 等价 Cypher: `MATCH (a)-[:l0]->(b)-[:l1]->(c) RETURN a, c`
    ///
    /// `edge_labels`: 逐跳的边标签列表（每跳一个标签，长度 = 跳数）
    /// `start_vertices`: 起点集合（空 = 全部顶点）
    ///
    /// 返回所有匹配的路径（顶点序列）。
    pub fn match_chain(
        &self,
        edge_labels: &[&str],
        start_vertices: &[VertexId],
    ) -> Vec<Vec<VertexId>> {
        if edge_labels.is_empty() {
            return Vec::new();
        }

        let starts: Vec<VertexId> = if start_vertices.is_empty() {
            (0..self.vertex_count).collect()
        } else {
            start_vertices.to_vec()
        };

        let mut paths = Vec::new();
        for &start in &starts {
            let mut visited = HashSet::new();
            visited.insert(start);
            self.dfs_chain(start, edge_labels, 0, &mut vec![start], &mut paths, &mut visited);
        }
        paths
    }

    fn dfs_chain(
        &self,
        current: VertexId,
        edge_labels: &[&str],
        depth: usize,
        path: &mut Vec<VertexId>,
        results: &mut Vec<Vec<VertexId>>,
        visited: &mut HashSet<VertexId>,
    ) {
        if depth >= edge_labels.len() {
            results.push(path.clone());
            return;
        }

        let expected_label = edge_labels[depth];
        for target in self.out_neighbors_all(current) {
            let label_matches = self
                .edge_label(target.edge_id)
                .map(|l| l == expected_label)
                .unwrap_or(false);
            if label_matches {
                if !visited.insert(target.dst) {
                    continue;
                }
                path.push(target.dst);
                self.dfs_chain(target.dst, edge_labels, depth + 1, path, results, visited);
                path.pop();
                visited.remove(&target.dst);
            }
        }
    }
}
