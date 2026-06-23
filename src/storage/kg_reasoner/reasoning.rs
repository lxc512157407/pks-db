//! KG Reasoner - 推理方法

use std::collections::{HashMap, HashSet, VecDeque};

use super::graph::KnowledgeGraph;
use super::types::{InferenceRule, Triple, TriplePattern};

/// A-42 fix: 前向推理最大迭代次数不再是硬编码
pub const DEFAULT_FORWARD_REASON_MAX_ITERATIONS: usize = 10;

impl KnowledgeGraph {
    /// 添加推理规则
    pub fn add_rule(&mut self, rule: InferenceRule) {
        self.rules.push(rule);
        self.stats.num_rules = self.rules.len();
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
            let mut to_add = Vec::new();

            for rule in &self.rules {
                if !rule.enabled {
                    continue;
                }
                let derived = self.apply_rule(rule);
                for triple in derived {
                    if !self.triples.contains(&triple) && !self.derived.contains(&triple) {
                        to_add.push(triple);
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

        self.stats.num_derived = self.derived.len();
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

        let mut all_bindings: Vec<HashMap<String, String>> = first_matches
            .iter()
            .map(|t| rule.premises[0].bindings(t))
            .collect();

        for premise in &rule.premises[1..] {
            let mut new_bindings = Vec::new();
            for binding in &all_bindings {
                let concrete = self.bind_pattern(premise, binding);
                let matches = self.query_immutable(&concrete);
                for m in matches {
                    let mut new_binding = binding.clone();
                    for (k, v) in premise.bindings(&m) {
                        new_binding.insert(k, v);
                    }
                    new_bindings.push(new_binding);
                }
            }
            all_bindings = new_bindings;
            if all_bindings.is_empty() {
                return vec![];
            }
        }

        all_bindings
            .iter()
            .filter_map(|binding| self.instantiate_conclusion(&rule.conclusion, binding))
            .collect()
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

    /// 路径推理：沿谓词链推理
    pub fn path_query(&self, start: &str, predicates: &[String]) -> Vec<String> {
        self.query_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut current: HashSet<String> = vec![start.to_string()].into_iter().collect();

        for pred in predicates {
            let mut next = HashSet::new();
            for entity in &current {
                let pattern = TriplePattern {
                    subject: Some(entity.clone()),
                    predicate: Some(pred.clone()),
                    object: None,
                };
                for triple in self.query_immutable(&pattern) {
                    next.insert(triple.object.clone());
                }
            }
            current = next;
            if current.is_empty() {
                break;
            }
        }

        current.into_iter().collect()
    }

    /// 传递闭包推理
    pub fn transitive_closure(
        &self,
        start: &str,
        predicate: &str,
        max_depth: usize,
    ) -> HashSet<String> {
        self.query_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut visited = HashSet::new();
        visited.insert(start.to_string());
        let mut queue = VecDeque::new();
        queue.push_back((start.to_string(), 0usize));

        while let Some((entity, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            let pattern = TriplePattern {
                subject: Some(entity.clone()),
                predicate: Some(predicate.to_string()),
                object: None,
            };
            for triple in self.query_immutable(&pattern) {
                if visited.insert(triple.object.clone()) {
                    queue.push_back((triple.object.clone(), depth + 1));
                }
            }
        }

        visited.remove(start);
        visited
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
            let mut new_triples = Vec::new();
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
                        new_triples.push(triple);
                    }
                }
            }
            if new_triples.is_empty() {
                break;
            }
            // B93: 单次迭代派生三元组上限，防止规则链爆炸导致内存/时间耗尽
            const MAX_DERIVED_PER_STEP: usize = 10_000;
            if results.len() + new_triples.len() > MAX_DERIVED_PER_STEP {
                tracing::warn!(
                    step,
                    total = results.len() + new_triples.len(),
                    limit = MAX_DERIVED_PER_STEP,
                    "B93: backward_chain 单次迭代达到三元组上限，提前终止防止资源耗尽"
                );
                results.extend(new_triples.into_iter().take(
                    MAX_DERIVED_PER_STEP.saturating_sub(results.len()),
                ));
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
        if let (Some(ref c), Some(ref t)) = (&conclusion.predicate, &target.predicate) {
            if c != t {
                return false;
            }
        }
        true
    }
}
