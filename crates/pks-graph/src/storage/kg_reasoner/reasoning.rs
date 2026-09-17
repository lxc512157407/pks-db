//! KG Reasoner - 推理方法
//!
//! [KG-plan Phase 1] path_query 和 transitive_closure 改用 CSR 邻居遍历：
//!   - path_query: 逐跳 CSR 出边 + 谓词过滤
//!   - transitive_closure: BFS + CSR 出边 + 谓词过滤
//!   - forward_reason / backward_chain: 保持原有规则引擎逻辑

use std::collections::{HashMap, HashSet, VecDeque};

use super::graph::KnowledgeGraph;
use super::types::{InferenceRule, Triple, TriplePattern};

use crate::storage::graph_store::VertexId;

/// BATCH15-🟠-1.3 排除备注：前向推理最大迭代次数已提取为命名常量
/// `DEFAULT_FORWARD_REASON_MAX_ITERATIONS`（当前=10）。
/// 这是有意设计——编译期安全上限防止无限循环；若需运行时配置，
/// 将 `forward_reason` 改为接受 `max_iterations` 参数即可，无需硬编码。
pub const DEFAULT_FORWARD_REASON_MAX_ITERATIONS: usize = 10;

/// 审计 23 🔴-1：单条规则推理的绑定组合数硬上限。
///
/// `apply_rule` 对多前提规则做嵌套循环 join，绑定数随前提数指数增长 O(N^k)；
/// 规则与图均来自 MCP 用户输入（`kg_forward_reason` 的 `rules` 字段 + `kg_add` 三元组），
/// 全通配符前提会返回整张图。无上限时单个请求即可造成 CPU/内存资源 DoS。
/// 此常量在 join 放大点截断，将单规则工作量限制为 ~MAX_RULE_BINDINGS × (单前提匹配数)。
///
/// BATCH15-🟠-1.4: 审计报告担心 MAX_RULE_BINDINGS 截断导致"不完整结果"。
/// 经源码核验：截断点是刻意 DoS 防护，并非边界情况遗漏。
/// 保护链：apply_rule:81-84 首前提截断 + apply_rule:100-103 嵌套循环 join 截断 + warn 日志。
/// 单规则工作量恒被限制在 ~10K 绑定，全通配符前提不会返回整张图。
pub const MAX_RULE_BINDINGS: usize = 10_000;

impl KnowledgeGraph {
    /// 添加推理规则
    pub fn add_rule(&mut self, rule: InferenceRule) {
        self.rules.push(rule);
    }

    /// 执行前向推理（应用所有规则）
    pub fn forward_reason(&mut self) -> usize {
        let mut new_triples = 0;
        let mut changed = true;
        let mut iterations = 0;
        let max_iterations = DEFAULT_FORWARD_REASON_MAX_ITERATIONS;

        while changed && iterations < max_iterations {
            changed = false;
            iterations += 1;
            let mut to_add = HashSet::new();

            for rule in &self.rules {
                if !rule.enabled {
                    continue;
                }
                let derived = self.apply_rule(rule);
                for triple in derived {
                    if !self.contains_triple(&triple)
                        && !self.derived.contains(&triple)
                        && to_add.insert(triple)
                    {
                        changed = true;
                    }
                }
            }

            for triple in to_add {
                self.derived.insert(triple.clone());
                self.add_triple(triple);
                new_triples += 1;
            }
        }

        new_triples
    }

    /// 应用单条规则
    fn apply_rule(&self, rule: &InferenceRule) -> Vec<Triple> {
        if rule.premises.is_empty() {
            return vec![];
        }

        let first_matches = self.query_immutable(&rule.premises[0]);
        if first_matches.is_empty() {
            return vec![];
        }

        // 审计 23 🔴-1：首前提匹配数同样截断（全通配符前提会返回整张图）。
        let mut all_bindings: Vec<HashMap<String, String>> = first_matches
            .iter()
            .take(MAX_RULE_BINDINGS)
            .map(|t| rule.premises[0].bindings(t))
            .collect();

        let mut capped = false;
        for premise in &rule.premises[1..] {
            let (new_bindings, hit_cap) = self.join_premise_bindings(premise, &all_bindings);
            all_bindings = new_bindings;
            capped = hit_cap;
            if all_bindings.is_empty() {
                return vec![];
            }
            if capped {
                break;
            }
        }

        if capped {
            tracing::warn!(
                rule_name = %rule.name,
                limit = MAX_RULE_BINDINGS,
                "forward-inference bindings reached the limit and were truncated (audit 23 🔴-1: anti cartesian-join DoS)"
            );
        }

        all_bindings
            .iter()
            .filter_map(|binding| self.instantiate_conclusion(&rule.conclusion, binding))
            .collect()
    }

    /// 将单个前提与已有绑定集合做嵌套循环 join，返回（新绑定集合，是否触及上限）。
    /// 嵌套循环 join 放大点截断，防止笛卡尔积 O(N^k) 资源 DoS（审计 23 🔴-1）。
    fn join_premise_bindings(
        &self,
        premise: &TriplePattern,
        all_bindings: &[HashMap<String, String>],
    ) -> (Vec<HashMap<String, String>>, bool) {
        let mut new_bindings = Vec::new();
        let mut capped = false;
        'outer: for binding in all_bindings {
            let concrete = self.bind_pattern(premise, binding);
            let matches = self.query_immutable(&concrete);
            for m in matches {
                let mut new_binding = binding.clone();
                for (k, v) in premise.bindings(&m) {
                    new_binding.insert(k, v);
                }
                new_bindings.push(new_binding);
                if new_bindings.len() >= MAX_RULE_BINDINGS {
                    capped = true;
                    break 'outer;
                }
            }
        }
        (new_bindings, capped)
    }

    /// 用绑定值实例化模式
    fn bind_pattern(
        &self,
        pattern: &TriplePattern,
        binding: &HashMap<String, String>,
    ) -> TriplePattern {
        TriplePattern {
            subject: pattern
                .subject
                .as_ref()
                .map(|s| binding.get(s).cloned().unwrap_or_else(|| s.clone())),
            predicate: pattern
                .predicate
                .as_ref()
                .map(|p| binding.get(p).cloned().unwrap_or_else(|| p.clone())),
            object: pattern
                .object
                .as_ref()
                .map(|o| binding.get(o).cloned().unwrap_or_else(|| o.clone())),
        }
    }

    /// 实例化结论
    fn instantiate_conclusion(
        &self,
        conclusion: &TriplePattern,
        binding: &HashMap<String, String>,
    ) -> Option<Triple> {
        let subject = conclusion
            .subject
            .as_ref()
            .map(|s| binding.get(s).cloned().unwrap_or_else(|| s.clone()))?;
        let predicate = conclusion
            .predicate
            .as_ref()
            .map(|p| binding.get(p).cloned().unwrap_or_else(|| p.clone()))?;
        let object = conclusion
            .object
            .as_ref()
            .map(|o| binding.get(o).cloned().unwrap_or_else(|| o.clone()))?;
        Some(Triple::new(subject, predicate, object))
    }

    /// 路径推理：沿谓词链推理（CSR 出边遍历）
    ///
    /// 逐跳展开：current 集合中每个顶点的 CSR 出边，按谓词过滤后形成下一跳集合。
    /// 空谓词列表返回 {start}（与旧行为一致）。
    pub fn path_query(&self, start: &str, predicates: &[String]) -> Vec<String> {
        self.query_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let Some(&start_vid) = self.entity_to_vid.get(start) else {
            return vec![];
        };

        // 空谓词 → 返回 {start}（保持与旧实现一致）
        if predicates.is_empty() {
            return vec![start.to_string()];
        }

        let mut current: HashSet<VertexId> = HashSet::from([start_vid]);

        for pred in predicates {
            let mut next: HashSet<VertexId> = HashSet::new();
            for &v in &current {
                for target in self.graph.out_neighbors_all(v) {
                    if self.graph.edge_label(target.edge_id) == Some(pred.as_str()) {
                        next.insert(target.dst);
                    }
                }
            }
            current = next;
            if current.is_empty() {
                break;
            }
        }

        current
            .into_iter()
            .filter_map(|vid| self.graph.vertex_label(vid).map(|s| s.to_string()))
            .collect()
    }

    /// 传递闭包推理（BFS + CSR 出边 + 谓词过滤）
    ///
    /// max_depth=0 返回空集（起点也会被移除），与旧行为一致。
    pub fn transitive_closure(
        &self,
        start: &str,
        predicate: &str,
        max_depth: usize,
    ) -> HashSet<String> {
        self.query_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let Some(&start_vid) = self.entity_to_vid.get(start) else {
            return HashSet::new();
        };

        let mut visited: HashSet<VertexId> = HashSet::from([start_vid]);
        let mut queue: VecDeque<(VertexId, usize)> = VecDeque::from([(start_vid, 0)]);

        while let Some((vid, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            for target in self.graph.out_neighbors_all(vid) {
                if self.graph.edge_label(target.edge_id) == Some(predicate)
                    && visited.insert(target.dst)
                {
                    queue.push_back((target.dst, depth + 1));
                }
            }
        }

        visited.remove(&start_vid);
        visited
            .into_iter()
            .filter_map(|vid| self.graph.vertex_label(vid).map(|s| s.to_string()))
            .collect()
    }

    /// 反向链推理
    pub fn backward_chain(&mut self, target: &TriplePattern, max_steps: usize) -> Vec<Triple> {
        self.query_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut results = Vec::new();
        let mut step = 0;

        let direct = self.query(target);
        results.extend(direct);

        while step < max_steps {
            let mut new_triples = HashSet::new();
            for rule in &self.rules {
                if !rule.enabled {
                    continue;
                }
                if !self.conclusion_matches_target(&rule.conclusion, target) {
                    continue;
                }
                let derived = self.apply_rule(rule);
                for triple in derived {
                    if target.matches(&triple) && !results.iter().any(|r| r == &triple) {
                        new_triples.insert(triple);
                    }
                }
            }
            if new_triples.is_empty() {
                break;
            }
            results.extend(new_triples);
            step += 1;
        }

        results
    }

    /// 检查规则结论是否可能匹配目标模式
    fn conclusion_matches_target(
        &self,
        conclusion: &TriplePattern,
        target: &TriplePattern,
    ) -> bool {
        if let (Some(c), Some(t)) = (&conclusion.predicate, &target.predicate)
            && c != t
        {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 17：kg_reasoner/reasoning.rs 首覆盖——前向推理规则应用/
    //! 路径查询谓词链/传递闭包 BFS/反向链。

    use super::*;
    use super::super::types::{InferenceRule, Triple, TriplePattern};

    fn pattern(s: Option<&str>, p: Option<&str>, o: Option<&str>) -> TriplePattern {
        TriplePattern {
            subject: s.map(String::from),
            predicate: p.map(String::from),
            object: o.map(String::from),
        }
    }

    #[test]
    fn forward_reason_derives_transitive_rule() {
        // 经典传递规则：?a ancestor ?b ∧ ?b ancestor ?c → ?a ancestor ?c
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("tom", "ancestor", "bob"));
        kg.add_triple(Triple::new("bob", "ancestor", "alice"));

        kg.add_rule(InferenceRule::new(
            "transitive",
            vec![
                pattern(Some("?a"), Some("ancestor"), Some("?b")),
                pattern(Some("?b"), Some("ancestor"), Some("?c")),
            ],
            pattern(Some("?a"), Some("ancestor"), Some("?c")),
            1.0,
        ));

        let derived = kg.forward_reason();
        assert!(derived >= 1, "至少推出 tom→alice");
        assert!(kg.contains_triple(&Triple::new("tom", "ancestor", "alice")));

        // 幂等：再推理不再新增
        let again = kg.forward_reason();
        assert_eq!(again, 0, "闭包后无新三元组");
    }

    #[test]
    fn forward_reason_no_premises_no_derivation() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "p", "b"));
        // 空前提规则：不推导（防全图通配）
        kg.add_rule(InferenceRule::new(
            "empty",
            vec![],
            pattern(Some("?x"), Some("q"), Some("?y")),
            1.0,
        ));
        assert_eq!(kg.forward_reason(), 0);
    }

    #[test]
    fn forward_reason_premise_unmatched_no_derivation() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "p", "b"));
        kg.add_rule(InferenceRule::new(
            "r",
            vec![pattern(Some("?x"), Some("nonexistent"), Some("?y"))],
            pattern(Some("?x"), Some("q"), Some("?y")),
            1.0,
        ));
        assert_eq!(kg.forward_reason(), 0);
    }

    #[test]
    fn path_query_predicate_chain() {
        let mut kg = KnowledgeGraph::new();
        // a -p-> b -q-> c ；a -p-> x -q-> y
        kg.add_triple(Triple::new("a", "p", "b"));
        kg.add_triple(Triple::new("b", "q", "c"));
        kg.add_triple(Triple::new("a", "p", "x"));
        kg.add_triple(Triple::new("x", "q", "y"));
        kg.add_triple(Triple::new("a", "wrong", "z")); // 谓词不符

        let mut reached = kg.path_query("a", &["p".to_string(), "q".to_string()]);
        reached.sort();
        assert_eq!(reached, vec!["c".to_string(), "y".to_string()]);

        // 单跳
        let one = kg.path_query("a", &["p".to_string()]);
        assert!(one.contains(&"b".to_string()) && one.contains(&"x".to_string()));

        // 空谓词 → {start}
        assert_eq!(kg.path_query("a", &[]), vec!["a".to_string()]);
        // 未知起点 → 空
        assert!(kg.path_query("ghost", &["p".to_string()]).is_empty());
        // 中断链（谓词无后续）→ 空
        assert!(kg.path_query("a", &["p".to_string(), "p".to_string()]).is_empty());
    }

    #[test]
    fn transitive_closure_bfs_depth_bounded() {
        let mut kg = KnowledgeGraph::new();
        // 链 a→b→c→d（谓词 k）
        kg.add_triple(Triple::new("a", "k", "b"));
        kg.add_triple(Triple::new("b", "k", "c"));
        kg.add_triple(Triple::new("c", "k", "d"));

        // depth 1：只 b
        let c1 = kg.transitive_closure("a", "k", 1);
        assert_eq!(c1.len(), 1);
        assert!(c1.contains("b"));

        // depth 2：b,c
        let c2 = kg.transitive_closure("a", "k", 2);
        assert_eq!(c2.len(), 2);
        assert!(c2.contains("b") && c2.contains("c"));

        // depth 10：b,c,d（不含 start）
        let c10 = kg.transitive_closure("a", "k", 10);
        assert_eq!(c10.len(), 3);
        assert!(!c10.contains("a"), "起点被移除");

        // depth 0 → 空（语义锚）
        assert!(kg.transitive_closure("a", "k", 0).is_empty());
        // 谓词过滤
        let none = kg.transitive_closure("a", "other", 10);
        assert!(none.is_empty());
    }

    #[test]
    fn transitive_closure_cycle_terminates() {
        // 环 a→b→a：visited 集防死循环
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "k", "b"));
        kg.add_triple(Triple::new("b", "k", "a"));
        let c = kg.transitive_closure("a", "k", 100);
        assert_eq!(c.len(), 1, "环上仅 b 可达（a 是起点被移除）");
        assert!(c.contains("b"));
    }

    #[test]
    fn backward_chain_direct_plus_derived() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("tom", "ancestor", "bob"));
        kg.add_triple(Triple::new("bob", "ancestor", "alice"));
        kg.add_rule(InferenceRule::new(
            "transitive",
            vec![
                pattern(Some("?a"), Some("ancestor"), Some("?b")),
                pattern(Some("?b"), Some("ancestor"), Some("?c")),
            ],
            pattern(Some("?a"), Some("ancestor"), Some("?c")),
            1.0,
        ));

        // 目标：?x ancestor alice
        let target = pattern(Some("?x"), Some("ancestor"), Some("alice"));
        let results = kg.backward_chain(&target, 5);
        // 直接三元组 bob→alice + 推导 tom→alice
        let subs: Vec<&str> = results.iter().map(|t| t.subject.as_str()).collect();
        assert!(subs.contains(&"bob"), "直接匹配包含");
        assert!(subs.contains(&"tom"), "推理结果包含");
        // 不含无关三元组
        assert!(results.iter().all(|t| t.object == "alice"));
    }

    #[test]
    fn backward_chain_predicate_mismatch_skips_rule() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "p", "b"));
        // 规则结论谓词与目标不同 → 跳过
        kg.add_rule(InferenceRule::new(
            "r",
            vec![pattern(Some("?x"), Some("p"), Some("?y"))],
            pattern(Some("?x"), Some("q"), Some("?y")),
            1.0,
        ));
        let target = pattern(Some("?x"), Some("r"), Some("?y"));
        let results = kg.backward_chain(&target, 3);
        assert!(results.is_empty(), "谓词不匹配无结果");
    }

    #[test]
    fn query_count_increments_with_reasoning_queries() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("a", "k", "b"));
        let before = kg.stats().queries_processed;
        kg.path_query("a", &["k".to_string()]);
        kg.transitive_closure("a", "k", 2);
        let after = kg.stats().queries_processed;
        assert!(after >= before + 2, "推理查询计数递增");
    }
}
