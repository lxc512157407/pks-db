//! GraphPattern 匹配引擎 — 基于 CSR 的图模式匹配
//!
//! [KG-plan Phase 4] 将 GraphPattern AST 编译为 CSR 遍历序列：
//!
//! ```text
//! MATCH (a:Person {name:'张三'})-[:KNOWS]->(b:Person)
//!   ↓ 编译
//! Plan:
//!   1. IndexSeek(name='张三') → [a]        // 属性索引定位起点
//!   2. CsrExpand(a, -[:KNOWS]->, OUT) → [b] // CSR 邻居展开
//!   3. Filter(b, label=Person)              // 标签过滤
//!   4. Project(b.name)                      // 投影返回
//! ```
//!
//! 支持的模式：
//!   1. 1-hop 查询: (a)-[:R]->(b)
//!   2. 变长边: (a)-[:R*1..3]->(b)
//!   3. 多跳路径: (a)-[:R1]->(x)-[:R2]->(b)
//!   4. 链式查询: 任意长度的节点-边-节点-边-... 链

use std::collections::{HashMap, HashSet};

use super::pattern::{CompareOp, EdgeDir, FilterExpr, GraphPattern, MatchResult};
use super::types::{GraphStore, VertexId};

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
    fn expand_neighbors(&self, src: VertexId, edge: &super::pattern::EdgePattern) -> Vec<VertexId> {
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
        edge: &super::pattern::EdgePattern,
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
    fn edge_matches(&self, edge_id: super::types::EdgeId, label_filter: Option<&str>) -> bool {
        match label_filter {
            None => true,
            Some(l) => self.edge_label(edge_id) == Some(l),
        }
    }

    /// 检查节点属性约束。
    ///
    /// name 属性比较 vertex_label（label 就是 name）；
    /// 其他属性比较 vertex_props 中存储的实际值（vertex_property(vid, key)）。
    fn matches_props(
        &self,
        node: &super::pattern::NodePattern,
        vid: super::types::VertexId,
        vertex_label: &str,
    ) -> bool {
        for (key, val) in &node.props {
            if key == "name" {
                if val.as_str() != Some(vertex_label) {
                    return false;
                }
            } else {
                // 从 vertex_props 取实际属性值做比较
                if let Some(prop_val) = self.vertex_property(vid, key) {
                    // prop_val 是 ColumnValue，val 是 PropValue，分别取值比较
                    let matches = match (prop_val.as_str(), val) {
                        (Some(prop_s), super::pattern::PropValue::Str(val_s)) => prop_s == val_s,
                        _ => {
                            // 数值比较
                            let prop_n = prop_val.as_f64();
                            let val_n = match val {
                                super::pattern::PropValue::Int(i) => Some(*i as f64),
                                super::pattern::PropValue::Float(f) => Some(*f),
                                _ => None,
                            };
                            match (prop_n, val_n) {
                                (Some(a), Some(b)) => (a - b).abs() < f64::EPSILON,
                                _ => false,
                            }
                        }
                    };
                    if !matches {
                        return false;
                    }
                } else {
                    // 属性不存在 → 不匹配
                    return false;
                }
            }
        }
        true
    }

    /// 应用 WHERE 过滤
    fn apply_filters(
        &self,
        pattern: &GraphPattern,
        bindings: Vec<HashMap<String, VertexId>>,
    ) -> Vec<MatchResult> {
        let mut results = Vec::new();

        for binding in bindings {
            let pass = if let Some(ref expr) = pattern.where_clause {
                self.eval_filter(expr, &binding)
            } else {
                // 旧版 filters（向后兼容：全部 = 相等匹配的合取）
                let mut ok = true;
                for filter in &pattern.filters {
                    let vid = match binding.get(&filter.var) {
                        Some(&v) => v,
                        None => {
                            ok = false;
                            break;
                        }
                    };
                    let label = self.vertex_label(vid).unwrap_or("");
                    if filter.prop == "name" && filter.value.as_str() != Some(label) {
                        ok = false;
                        break;
                    }
                }
                ok
            };

            if pass {
                let mut mr = MatchResult::new();
                for (var, vid) in &binding {
                    if let Some(label) = self.vertex_label(*vid) {
                        mr.bind(var, label);
                    }
                }
                results.push(mr);
            }
        }

        results
    }

    /// 递归求值 WHERE 表达式树
    fn eval_filter(&self, expr: &FilterExpr, binding: &HashMap<String, VertexId>) -> bool {
        match expr {
            FilterExpr::And(left, right) => {
                self.eval_filter(left, binding) && self.eval_filter(right, binding)
            }
            FilterExpr::Or(left, right) => {
                self.eval_filter(left, binding) || self.eval_filter(right, binding)
            }
            FilterExpr::Compare {
                var,
                prop,
                op,
                value,
            } => {
                let vid = match binding.get(var) {
                    Some(&v) => v,
                    None => return false,
                };
                self.eval_compare(vid, prop, *op, value)
            }
            FilterExpr::In { var, prop, values } => {
                let vid = match binding.get(var) {
                    Some(&v) => v,
                    None => return false,
                };
                // name 特殊处理（映射到 vertex label）
                if prop == "name" {
                    let label = self.vertex_label(vid).unwrap_or("");
                    return values.iter().any(|v| v.as_str() == Some(label));
                }
                // 通用属性
                if let Some(col_val) = self.vertex_property(vid, prop) {
                    return values.iter().any(|v| self.prop_matches_column(v, col_val));
                }
                false
            }
            FilterExpr::Like { var, prop, pattern } => {
                let vid = match binding.get(var) {
                    Some(&v) => v,
                    None => return false,
                };
                let text = if prop == "name" {
                    self.vertex_label(vid).unwrap_or("").to_string()
                } else {
                    self.vertex_property(vid, prop)
                        .and_then(|cv| cv.as_str().map(|s| s.to_string()))
                        .unwrap_or_default()
                };
                like_match(&text, pattern)
            }
        }
    }

    /// 求值单个比较运算 var.prop op value
    fn eval_compare(
        &self,
        vid: VertexId,
        prop: &str,
        op: CompareOp,
        value: &super::pattern::PropValue,
    ) -> bool {
        // name 特殊处理（映射到 vertex label，不是存储属性）
        let actual_str: Option<String> = if prop == "name" {
            self.vertex_label(vid).map(|s| s.to_string())
        } else {
            self.vertex_property(vid, prop)
                .and_then(|cv| cv.as_str().map(|s| s.to_string()))
        };

        // 字符串比较
        if let Some(actual) = actual_str.as_deref()
            && let Some(expected) = value.as_str()
        {
            return match op {
                CompareOp::Eq => actual == expected,
                CompareOp::Ne => actual != expected,
                CompareOp::Gt => actual > expected,
                CompareOp::Lt => actual < expected,
                CompareOp::Ge => actual >= expected,
                CompareOp::Le => actual <= expected,
            };
        }

        // 数值比较
        if prop != "name"
            && let Some(col_val) = self.vertex_property(vid, prop)
        {
            let actual_f64 = col_val.as_f64();
            let expected_f64 = match value {
                super::pattern::PropValue::Int(i) => Some(*i as f64),
                super::pattern::PropValue::Float(f) => Some(*f),
                _ => None,
            };
            if let (Some(a), Some(b)) = (actual_f64, expected_f64) {
                return match op {
                    CompareOp::Eq => (a - b).abs() < f64::EPSILON,
                    CompareOp::Ne => (a - b).abs() >= f64::EPSILON,
                    CompareOp::Gt => a > b,
                    CompareOp::Lt => a < b,
                    CompareOp::Ge => a >= b,
                    CompareOp::Le => a <= b,
                };
            }
        }

        // 类型不匹配或属性不存在
        op == CompareOp::Ne
    }

    /// 检查 PropValue 是否等于 ColumnValue（用于 IN 匹配）
    fn prop_matches_column(
        &self,
        prop: &super::pattern::PropValue,
        col_val: &pks_common::column_value::ColumnValue,
    ) -> bool {
        use super::pattern::PropValue;
        match prop {
            PropValue::Str(s) => col_val.as_str() == Some(s.as_str()),
            PropValue::Int(i) => col_val.as_i64() == Some(*i),
            PropValue::Float(f) => col_val
                .as_f64()
                .map(|v| (v - f).abs() < f64::EPSILON)
                .unwrap_or(false),
            PropValue::Bool(b) => col_val.as_bool() == Some(*b),
        }
    }
}

/// 辅助：按标签查找顶点对的最短路径（字符串接口）
pub fn shortest_path_by_label(
    store: &GraphStore,
    src_label: &str,
    dst_label: &str,
) -> Option<Vec<String>> {
    let src = store.find_vertex_by_label(src_label)?;
    let dst = store.find_vertex_by_label(dst_label)?;
    store.shortest_path(src, dst).map(|path| {
        path.iter()
            .filter_map(|&vid| store.vertex_label(vid).map(|s| s.to_string()))
            .collect()
    })
}

/// SQL LIKE 模式匹配（% = 任意字符序列，_ = 单个字符，大小写不敏感）
fn like_match(text: &str, pattern: &str) -> bool {
    let text_lc = text.to_lowercase();
    let pattern_lc = pattern.to_lowercase();
    like_match_inner(text_lc.as_bytes(), pattern_lc.as_bytes())
}

/// LIKE 匹配递归核心（动态规划思路，O(n*m)）
fn like_match_inner(text: &[u8], pattern: &[u8]) -> bool {
    // 由于 % 匹配任意长度，使用迭代式匹配
    let mut ti = 0;
    let mut pi = 0;
    let mut star: Option<(usize, usize)> = None; // (pattern 位置 after %, text 位置 to retry)

    while ti < text.len() {
        if pi < pattern.len() {
            match pattern[pi] {
                b'%' => {
                    star = Some((pi + 1, ti));
                    pi += 1;
                    continue;
                }
                b'_' => {
                    ti += 1;
                    pi += 1;
                    continue;
                }
                c if c == text[ti] => {
                    ti += 1;
                    pi += 1;
                    continue;
                }
                _ => {}
            }
        }
        // 不匹配，尝试回溯到上一个 %
        if let Some((p_after_star, t_retry)) = star {
            pi = p_after_star;
            ti = t_retry + 1;
            star = Some((p_after_star, t_retry + 1));
        } else {
            return false;
        }
    }

    // 跳过尾部多余的 %
    while pi < pattern.len() && pattern[pi] == b'%' {
        pi += 1;
    }
    pi == pattern.len()
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 18：pattern_engine.rs 补真空——属性约束/数值比较/WHERE 求值树/
    //! LIKE 通配/最短路径（既有 tests.rs 只测 happy path 无属性过滤面）。

    use super::*;
    use crate::storage::graph_store::cypher_parser::parse_cypher;

    fn store_with_people() -> GraphStore {
        let mut s = GraphStore::new();
        let alice = s.add_vertex(0, "Alice");
        let bob = s.add_vertex(1, "Bob");
        let carol = s.add_vertex(2, "Carol");
        let _ = s.add_edge(alice, bob, "KNOWS");
        let _ = s.add_edge(bob, carol, "KNOWS");
        s.set_vertex_property(alice, "age", pks_common::column_value::ColumnValue::I64(30));
        s.set_vertex_property(bob, "age", pks_common::column_value::ColumnValue::I64(25));
        s.set_vertex_property(carol, "age", pks_common::column_value::ColumnValue::I64(35));
        s
    }

    #[test]
    fn where_numeric_comparison_filters() {
        let s = store_with_people();
        // age > 28：Alice(30) Carol(35) 命中，Bob(25) 排除
        let p = parse_cypher("MATCH (a) WHERE a.age > 28 RETURN a").unwrap();
        let r = s.match_pattern(&p);
        assert_eq!(r.len(), 2);
        let names: Vec<&str> = r.iter().filter_map(|m| m.get("a")).collect();
        assert!(names.contains(&"Alice") && names.contains(&"Carol"));
        assert!(!names.contains(&"Bob"));

        // age <= 25：仅 Bob
        let p = parse_cypher("MATCH (a) WHERE a.age <= 25 RETURN a").unwrap();
        assert_eq!(s.match_pattern(&p).len(), 1);
    }

    #[test]
    fn where_and_or_precedence() {
        let s = store_with_people();
        // AND 合取：26 < age < 32 → Alice(30)（Bob=25 被下界排除）
        let p = parse_cypher("MATCH (a) WHERE a.age > 26 AND a.age < 32 RETURN a").unwrap();
        let r = s.match_pattern(&p);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].get("a"), Some("Alice"));

        // OR 析取：age=25 OR age=35 → Bob, Carol
        let p = parse_cypher("MATCH (a) WHERE a.age = 25 OR a.age = 35 RETURN a").unwrap();
        assert_eq!(s.match_pattern(&p).len(), 2);
    }

    #[test]
    fn where_in_list_filters() {
        let s = store_with_people();
        let p = parse_cypher("MATCH (a) WHERE a.age IN (25, 35) RETURN a").unwrap();
        let r = s.match_pattern(&p);
        assert_eq!(r.len(), 2, "Bob(25) + Carol(35)");
        // name IN（label 特殊路径）
        let p = parse_cypher("MATCH (a) WHERE a.name IN ('Alice', 'Carol') RETURN a").unwrap();
        assert_eq!(s.match_pattern(&p).len(), 2);
    }

    #[test]
    fn where_like_wildcards() {
        let s = store_with_people();
        // % 前缀
        let p = parse_cypher("MATCH (a) WHERE a.name LIKE 'A%' RETURN a").unwrap();
        assert_eq!(s.match_pattern(&p).len(), 1, "Alice");
        // _ 单字符（大小写不敏感）
        let p = parse_cypher("MATCH (a) WHERE a.name LIKE 'bob' RETURN a").unwrap();
        assert_eq!(s.match_pattern(&p).len(), 1, "LIKE 大小写不敏感");
        // 无命中
        let p = parse_cypher("MATCH (a) WHERE a.name LIKE 'X%' RETURN a").unwrap();
        assert_eq!(s.match_pattern(&p).len(), 0);
    }

    #[test]
    fn node_props_numeric_constraint() {
        // 节点属性约束（非 name）走 vertex_props 数值比较
        let mut s = GraphStore::new();
        let a = s.add_vertex(0, "A");
        let b = s.add_vertex(1, "B");
        s.set_vertex_property(a, "score", pks_common::column_value::ColumnValue::F64(1.5));
        s.set_vertex_property(b, "score", pks_common::column_value::ColumnValue::F64(9.5));

        let p = parse_cypher("MATCH (n {score:9.5}) RETURN n").unwrap();
        let r = s.match_pattern(&p);
        assert_eq!(r.len(), 1, "浮点属性约束命中 B");
        assert_eq!(r[0].get("n"), Some("B"));
    }

    #[test]
    fn property_missing_no_match_not_panic() {
        let s = store_with_people();
        // 属性不存在的节点不匹配（不 panic）
        let p = parse_cypher("MATCH (a {ghost_prop:1}) RETURN a").unwrap();
        assert_eq!(s.match_pattern(&p).len(), 0);
    }

    #[test]
    fn shortest_path_by_label_two_hops() {
        let s = store_with_people();
        let path = shortest_path_by_label(&s, "Alice", "Carol").unwrap();
        assert_eq!(path, vec!["Alice".to_string(), "Bob".to_string(), "Carol".to_string()]);
        // 直接邻居 1 跳
        let path = shortest_path_by_label(&s, "Alice", "Bob").unwrap();
        assert_eq!(path.len(), 2);
        // 不可达（Carol 无出边到 Alice）
        assert!(shortest_path_by_label(&s, "Carol", "Alice").is_none());
        // 未知标签
        assert!(shortest_path_by_label(&s, "Ghost", "Alice").is_none());
        assert!(shortest_path_by_label(&s, "Alice", "Ghost").is_none());
    }

    #[test]
    fn like_match_unit_matrix() {
        use super::like_match;
        assert!(like_match("hello", "hello"));
        assert!(like_match("hello", "h%"));
        assert!(like_match("hello", "%llo"));
        assert!(like_match("hello", "%ell%"));
        assert!(like_match("hello", "h_llo"), "_ 单字符");
        assert!(!like_match("hello", "h_ll"), "长度不符");
        assert!(!like_match("hello", "x%"));
        assert!(like_match("HELLO", "hello%"), "大小写不敏感");
        assert!(like_match("", "%"), "空串配 %");
        assert!(!like_match("", "_"), "空串不配 _");
    }
}
