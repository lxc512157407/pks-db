//! KG Reasoner - 查询方法（基于 GraphStore CSR 邻居查找）
//!
//! [KG-plan Phase 1] 查询策略从 HashMap 倒排索引交集改为 CSR 邻居遍历：
//!   - subject 固定 → out_neighbors_all（O(degree)）
//!   - object 固定 → in_neighbors_all（O(degree)）
//!   - predicate 固定 → predicate_to_eids 轻量倒排
//!   - 全通配 → 全图扫描

use super::graph::KnowledgeGraph;
use super::types::{Triple, TriplePattern};

impl KnowledgeGraph {
    /// 查询三元组（使用 CSR 邻居查找加速）
    pub fn query(&self, pattern: &TriplePattern) -> Vec<Triple> {
        self.query_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.query_immutable(pattern)
    }

    /// 不可变查询（用于推理内部调用，不更新统计）
    ///
    /// 根据字段是否固定选择最优遍历策略：
    /// - subject 固定 → CSR 出边邻居 + 过滤（O(degree)）
    /// - object 固定 → CSR 入边邻居 + 过滤（O(degree)）
    /// - predicate 固定 → predicate_to_eids 索引 + 过滤
    /// - 全通配 → 全图边扫描 + 过滤
    pub(crate) fn query_immutable(&self, pattern: &TriplePattern) -> Vec<Triple> {
        let is_fixed = |opt: &Option<String>| {
            opt.as_ref().is_some_and(|s| !s.starts_with('?'))
        };

        let s_fixed = is_fixed(&pattern.subject);
        let p_fixed = is_fixed(&pattern.predicate);
        let o_fixed = is_fixed(&pattern.object);

        if s_fixed {
            // subject 固定 → CSR 出边邻居
            let s = pattern.subject.as_ref().unwrap();
            let Some(&vid) = self.entity_to_vid.get(s) else {
                return vec![];
            };
            self.graph
                .out_neighbors_all(vid)
                .iter()
                .filter_map(|t| {
                    let p = self.graph.edge_label(t.edge_id).unwrap_or("");
                    let o = self.graph.vertex_label(t.dst).unwrap_or("");
                    let triple = Triple::new(s.as_str(), p, o);
                    if pattern.matches(&triple) {
                        Some(triple)
                    } else {
                        None
                    }
                })
                .collect()
        } else if o_fixed {
            // object 固定 → CSR 入边邻居
            let o = pattern.object.as_ref().unwrap();
            let Some(&vid) = self.entity_to_vid.get(o) else {
                return vec![];
            };
            self.graph
                .in_neighbors_all(vid)
                .iter()
                .filter_map(|t| {
                    let s = self.graph.vertex_label(t.dst).unwrap_or("");
                    let p = self.graph.edge_label(t.edge_id).unwrap_or("");
                    let triple = Triple::new(s, p, o.as_str());
                    if pattern.matches(&triple) {
                        Some(triple)
                    } else {
                        None
                    }
                })
                .collect()
        } else if p_fixed {
            // predicate 固定 → predicate_to_eids 轻量倒排
            let p = pattern.predicate.as_ref().unwrap();
            let Some(eids) = self.predicate_to_eids.get(p) else {
                return vec![];
            };
            eids.iter()
                .filter_map(|&eid| {
                    let (src, dst) = self.graph.edge_endpoints(eid)?;
                    let s = self.graph.vertex_label(src).unwrap_or("");
                    let o = self.graph.vertex_label(dst).unwrap_or("");
                    let triple = Triple::new(s, p.as_str(), o);
                    if pattern.matches(&triple) {
                        Some(triple)
                    } else {
                        None
                    }
                })
                .collect()
        } else {
            // 全通配 → 全图边扫描
            self.all_triples()
                .into_iter()
                .filter(|t| pattern.matches(t))
                .collect()
        }
    }
}
