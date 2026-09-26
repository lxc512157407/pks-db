//! GraphPattern 匹配主路径（自 pattern_engine/mod.rs impl 块 1:1 下沉）。

use std::collections::{HashMap, HashSet};

use super::super::pattern::{CompareOp, EdgeDir, FilterExpr, GraphPattern, MatchResult};
use super::super::types::{GraphStore, VertexId};

impl GraphStore {
    /// 图模式匹配（Cypher 子集）
    ///
    /// 执行流程：
    ///   1. 从 seed_node（有属性约束的节点）开始 IndexSeek
    ///   2. 沿 edges 逐条展开（CSR 邻居遍历）
    ///   3. 每条结果应用 filters 过滤
    ///   4. 按 returns 投影返回
    pub fn match_pattern(&self, pattern: &GraphPattern) -> Vec<MatchResult> {
        if pattern.nodes.is_empty() || pattern.edges.is_empty() {
            return self.match_nodes_only(pattern);
        }

        // Step 1: 确定起始节点（有属性约束的优先）
        let (start_var, start_vids) = self.resolve_start_nodes(pattern);

        // Step 2: 逐边展开（join）
        let bindings = self.expand_edges(pattern, &start_var, start_vids);

        // Step 3: 过滤
        let filtered = self.apply_filters(pattern, bindings);

        // Step 4: 投影
        filtered
    }

    /// 无边的纯节点查询（MATCH (a:Person) RETURN a）
    ///
    /// 2026-09-18 批 18 修复：无边形态此前不应用 where_clause——
    /// `MATCH (a) WHERE a.age > 28 RETURN a` 返回全图节点（WHERE 被静默忽略）。
    /// 带边路径经 apply_filters → eval_filter 求值 WHERE，无边路径补齐同款语义。
    fn match_nodes_only(&self, pattern: &GraphPattern) -> Vec<MatchResult> {
        let mut results = Vec::new();
        if let Some(node) = pattern.nodes.first() {
            // 遍历所有顶点
            for vid in 0..self.vertex_count() {
                if let Some(label) = self.vertex_label(vid)
                    && node.matches_label(label)
                    && self.matches_props(node, vid, label)
                {
                    // WHERE 过滤（无边形态此前缺失——eval_filter 以 vid 绑定求值）
                    if let Some(ref expr) = pattern.where_clause {
                        let mut binding = std::collections::HashMap::new();
                        binding.insert(node.var.clone(), vid);
                        if !self.eval_filter(expr, &binding) {
                            continue;
                        }
                    }
                    let mut mr = MatchResult::new();
                    mr.bind(&node.var, label);
                    results.push(mr);
                }
            }
        }
        results
    }

    /// 解析起始节点 → 候选 VertexId 列表
    fn resolve_start_nodes(&self, pattern: &GraphPattern) -> (String, Vec<VertexId>) {
        // 策略 1: 有属性约束的节点 → IndexSeek
        if let Some(seed) = pattern.seed_node() {
            // 尝试按 name 属性查找
            if let Some(name) = seed.props.get("name").and_then(|v| v.as_str()) {
                if let Some(vid) = self.find_vertex_by_label(name) {
                    return (seed.var.clone(), vec![vid]);
                }
                return (seed.var.clone(), vec![]);
            }
        }

        // 策略 2: 第一条边的 from 节点 → 全图扫描（带标签过滤）
        let first_edge = &pattern.edges[0];
        let start_var = first_edge.from.clone();

        if let Some(node) = pattern.find_node(&start_var) {
            let vids: Vec<VertexId> = (0..self.vertex_count())
                .filter(|&vid| {
                    self.vertex_label(vid)
                        .is_some_and(|label| node.matches_label(label))
                })
                .collect();
            (start_var, vids)
        } else {
            // 无节点约束 → 全部顶点
            (start_var, (0..self.vertex_count()).collect())
        }
    }

    /// 逐边展开（join）
    ///
    /// 从起始节点集合出发，沿每条边做 CSR 邻居展开，
    /// 每步产生新的绑定集合。
    fn expand_edges(
        &self,
        pattern: &GraphPattern,
        start_var: &str,
        start_vids: Vec<VertexId>,
    ) -> Vec<HashMap<String, VertexId>> {
        // 初始绑定：start_var → start_vids
        let mut current: Vec<HashMap<String, VertexId>> = start_vids
            .iter()
            .map(|vid| {
                let mut m = HashMap::new();
                m.insert(start_var.to_string(), *vid);
                m
            })
            .collect();

        // 逐边展开
        for edge in &pattern.edges {
            let mut next: Vec<HashMap<String, VertexId>> = Vec::new();

            for binding in &current {
                let from_vid = match binding.get(&edge.from) {
                    Some(&vid) => vid,
                    None => continue,
                };

                // CSR 展开邻居
                let neighbors = self.expand_neighbors(from_vid, edge);
                for reached_vid in neighbors {
                    // 标签过滤
                    if let Some(to_node) = pattern.find_node(&edge.to)
                        && let Some(label) = self.vertex_label(reached_vid)
                        && !to_node.matches_label(label)
                    {
                        continue;
                    }

                    let mut new_binding = binding.clone();
                    new_binding.insert(edge.to.clone(), reached_vid);
                    next.push(new_binding);
                }
            }

            current = next;
            if current.is_empty() {
                break;
            }
        }

        current
    }

    /// CSR 邻居展开（支持变长边）
    fn expand_neighbors(&self, src: VertexId, edge: &super::super::pattern::EdgePattern) -> Vec<VertexId> {
        if !edge.is_variable_length() {
            // 固定 1 跳
            return self.neighbors_by_dir(src, edge.direction, edge.label.as_deref());
        }

        // 变长边 *min..max → BFS 到 max_hops
        self.variable_length_expand(src, edge)
    }

    /// 按方向获取邻居
    fn neighbors_by_dir(
        &self,
        v: VertexId,
        dir: EdgeDir,
        label_filter: Option<&str>,
    ) -> Vec<VertexId> {
        let mut result = Vec::new();

        match dir {
            EdgeDir::Out => {
                for t in self.out_neighbors_all(v) {
                    if self.edge_matches(t.edge_id, label_filter) {
                        result.push(t.dst);
                    }
                }
            }
            EdgeDir::In => {
                for t in self.in_neighbors_all(v) {
                    if self.edge_matches(t.edge_id, label_filter) {
                        result.push(t.dst);
                    }
                }
            }
            EdgeDir::Both => {
                for t in self.out_neighbors_all(v) {
                    if self.edge_matches(t.edge_id, label_filter) {
                        result.push(t.dst);
                    }
                }
                for t in self.in_neighbors_all(v) {
                    if self.edge_matches(t.edge_id, label_filter) {
                        result.push(t.dst);
                    }
                }
            }
        }

        result
    }

    /// 变长边展开（BFS, min_hops..max_hops）
    fn variable_length_expand(
        &self,
        src: VertexId,
        edge: &super::super::pattern::EdgePattern,
    ) -> Vec<VertexId> {
        let max = edge.max_hops.max(edge.min_hops);
        let label = edge.label.as_deref();

        // BFS 层级展开
        let mut visited: HashSet<VertexId> = HashSet::from([src]);
        // 第 0 层 = src
        let mut current_layer: Vec<VertexId> = vec![src];
        let mut reached: Vec<VertexId> = Vec::new();

        for hop in 1..=max {
            let mut next_layer: Vec<VertexId> = Vec::new();

            for &v in &current_layer {
                let neighbors = self.neighbors_by_dir(v, edge.direction, label);
                for nb in neighbors {
                    if visited.insert(nb) {
                        next_layer.push(nb);
                    }
                }
            }

            // 收集 >= min_hops 的结果
            if hop >= edge.min_hops {
                reached.extend(next_layer.iter().copied());
            }

            current_layer = next_layer;
            if current_layer.is_empty() {
                break;
            }
        }

        reached
    }

    /// 检查边标签是否匹配
    fn edge_matches(&self, edge_id: super::super::types::EdgeId, label_filter: Option<&str>) -> bool {
        match label_filter {
            None => true,
            Some(l) => self.edge_label(edge_id) == Some(l),
        }
    }
}
