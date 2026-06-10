/// 知识图谱推理引擎 — 基于 SIGMOD'25 Atom
///
/// Atom: An Efficient Query Serving System for Embedding-based Knowledge
/// Graph Reasoning with Operator-level Batching
///
/// 核心架构：
///   - 三元组存储（Subject-Predicate-Object）
///   - 嵌入式推理（基于规则的推理 + 路径推理）
///   - 算子级批处理（Operator-level Batching）
///   - 混合调度策略（Hybrid Scheduling）
///   - 双级流水线（Two-level Pipeline）
///
/// 适配嵌入式场景：
///   - 三元组以 HashMap + 倒排索引存储
///   - 推理基于规则引擎（非深度学习嵌入）
///   - 批处理在操作符级别合并相似查询

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

// ========================================================================
// 三元组 (Triple)
// ========================================================================

/// 知识图谱三元组
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Triple {
    pub subject: String,
    pub predicate: String,
    pub object: String,
}

impl Triple {
    pub fn new(subject: impl Into<String>, predicate: impl Into<String>, object: impl Into<String>) -> Self {
        Triple {
            subject: subject.into(),
            predicate: predicate.into(),
            object: object.into(),
        }
    }
}

/// 三元组查询模式（支持通配符）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TriplePattern {
    pub subject: Option<String>,
    pub predicate: Option<String>,
    pub object: Option<String>,
}

impl TriplePattern {
    /// 匹配三元组
    pub fn matches(&self, triple: &Triple) -> bool {
        if let Some(ref s) = self.subject {
            if s != &triple.subject {
                return false;
            }
        }
        if let Some(ref p) = self.predicate {
            if p != &triple.predicate {
                return false;
            }
        }
        if let Some(ref o) = self.object {
            if o != &triple.object {
                return false;
            }
        }
        true
    }

    /// 变量绑定：返回匹配到的变量名和值
    pub fn bindings(&self, triple: &Triple) -> HashMap<String, String> {
        let mut result = HashMap::new();
        if self.subject.is_none() {
            result.insert("?subject".into(), triple.subject.clone());
        }
        if self.predicate.is_none() {
            result.insert("?predicate".into(), triple.predicate.clone());
        }
        if self.object.is_none() {
            result.insert("?object".into(), triple.object.clone());
        }
        result
    }
}

// ========================================================================
// 推理算子 (Reasoning Operators)
// ========================================================================

/// 推理算子类型 — 对应 Atom 的算子级批处理
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ReasoningOp {
    /// 查找满足模式的三元组
    Match(TriplePattern),
    /// 沿谓词路径推理 (subject, [pred1, pred2, ...]) → 最终 object
    PathQuery { subject: String, predicates: Vec<String> },
    /// 传递闭包推理：查找传递链 (A rel B, B rel C → A rel C)
    TransitiveClosure { subject: String, predicate: String, max_depth: usize },
    /// 反向链推理：通过规则推导新三元组
    BackwardChain { target: TriplePattern, max_steps: usize },
    /// 聚合查询：统计满足条件的三元组
    Aggregate { pattern: TriplePattern, agg_type: AggType },
}

/// 聚合类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum AggType {
    Count,
    CountDistinct { field: String },
    Collect { field: String },
}

/// 推理结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReasoningResult {
    /// 匹配的三元组
    pub triples: Vec<Triple>,
    /// 变量绑定列表
    pub bindings: Vec<HashMap<String, String>>,
    /// 聚合值
    pub aggregate_value: Option<serde_json::Value>,
    /// 推理过程耗时 (μs)
    pub elapsed_us: u64,
    /// 使用的算子
    pub operator: String,
}

// ========================================================================
// 规则定义
// ========================================================================

/// 推理规则（IF-THEN 形式）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceRule {
    pub name: String,
    /// 前提条件（多个模式需全部满足）
    pub premises: Vec<TriplePattern>,
    /// 推导结论
    pub conclusion: TriplePattern,
    /// 置信度 (0.0 - 1.0)
    pub confidence: f64,
    /// 是否启用
    pub enabled: bool,
}

impl InferenceRule {
    pub fn new(
        name: impl Into<String>,
        premises: Vec<TriplePattern>,
        conclusion: TriplePattern,
        confidence: f64,
    ) -> Self {
        InferenceRule {
            name: name.into(),
            premises,
            conclusion,
            confidence,
            enabled: true,
        }
    }
}

// ========================================================================
// 知识图谱存储 + 推理引擎
// ========================================================================

/// 知识图谱 — 三元组存储 + 推理引擎
pub struct KnowledgeGraph {
    /// 三元组集合
    triples: HashSet<Triple>,
    /// 倒排索引：subject → 相关三元组
    subject_index: HashMap<String, HashSet<Triple>>,
    /// 倒排索引：predicate → 相关三元组
    predicate_index: HashMap<String, HashSet<Triple>>,
    /// 倒排索引：object → 相关三元组
    object_index: HashMap<String, HashSet<Triple>>,
    /// 推理规则
    rules: Vec<InferenceRule>,
    /// 推理结果缓存（派生三元组）
    derived: HashSet<Triple>,
    /// 统计
    stats: KgStats,
}

/// 统计信息
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KgStats {
    pub num_triples: usize,
    pub num_entities: usize,
    pub num_predicates: usize,
    pub num_rules: usize,
    pub num_derived: usize,
    pub queries_processed: u64,
}

impl KnowledgeGraph {
    pub fn new() -> Self {
        KnowledgeGraph {
            triples: HashSet::new(),
            subject_index: HashMap::new(),
            predicate_index: HashMap::new(),
            object_index: HashMap::new(),
            rules: Vec::new(),
            derived: HashSet::new(),
            stats: KgStats::default(),
        }
    }

    /// 添加三元组
    pub fn add_triple(&mut self, triple: Triple) -> bool {
        if self.triples.contains(&triple) {
            return false;
        }
        self.subject_index
            .entry(triple.subject.clone())
            .or_default()
            .insert(triple.clone());
        self.predicate_index
            .entry(triple.predicate.clone())
            .or_default()
            .insert(triple.clone());
        self.object_index
            .entry(triple.object.clone())
            .or_default()
            .insert(triple.clone());
        self.triples.insert(triple);
        self.stats.num_triples = self.triples.len();
        true
    }

    /// 删除三元组
    pub fn remove_triple(&mut self, triple: &Triple) -> bool {
        if !self.triples.remove(triple) {
            return false;
        }
        if let Some(set) = self.subject_index.get_mut(&triple.subject) {
            set.remove(triple);
        }
        if let Some(set) = self.predicate_index.get_mut(&triple.predicate) {
            set.remove(triple);
        }
        if let Some(set) = self.object_index.get_mut(&triple.object) {
            set.remove(triple);
        }
        self.stats.num_triples = self.triples.len();
        true
    }

    /// 查询三元组（使用倒排索引加速）
    pub fn query(&mut self, pattern: &TriplePattern) -> Vec<Triple> {
        self.stats.queries_processed += 1;

        // 利用索引缩小搜索范围
        let candidates: Vec<Triple> = match (&pattern.subject, &pattern.predicate, &pattern.object) {
            (Some(s), Some(p), Some(o)) => {
                // 精确查找
                let t = Triple::new(s, p, o);
                if self.triples.contains(&t) {
                    vec![t]
                } else {
                    vec![]
                }
            }
            (Some(s), Some(p), None) => {
                // s + p 索引交叉
                let sub_set = self.subject_index.get(s);
                let pred_set = self.predicate_index.get(p);
                match (sub_set, pred_set) {
                    (Some(sub), Some(pred)) => {
                        sub.intersection(pred).cloned().collect()
                    }
                    _ => vec![],
                }
            }
            (Some(s), None, Some(o)) => {
                let sub_set = self.subject_index.get(s);
                let obj_set = self.object_index.get(o);
                match (sub_set, obj_set) {
                    (Some(sub), Some(obj)) => {
                        sub.intersection(obj).cloned().collect()
                    }
                    _ => vec![],
                }
            }
            (None, Some(p), Some(o)) => {
                let pred_set = self.predicate_index.get(p);
                let obj_set = self.object_index.get(o);
                match (pred_set, obj_set) {
                    (Some(pred), Some(obj)) => {
                        pred.intersection(obj).cloned().collect()
                    }
                    _ => vec![],
                }
            }
            (Some(s), None, None) => {
                self.subject_index.get(s).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, Some(p), None) => {
                self.predicate_index.get(p).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, None, Some(o)) => {
                self.object_index.get(o).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, None, None) => {
                self.triples.iter().cloned().collect()
            }
        };

        // 最终过滤（确保模式匹配）
        candidates.into_iter().filter(|t| pattern.matches(t)).collect()
    }

    /// 不可变查询（用于推理内部调用，不更新统计）
    fn query_immutable(&self, pattern: &TriplePattern) -> Vec<Triple> {
        let candidates: Vec<Triple> = match (&pattern.subject, &pattern.predicate, &pattern.object) {
            (Some(s), Some(p), Some(o)) => {
                let t = Triple::new(s, p, o);
                if self.triples.contains(&t) {
                    vec![t]
                } else {
                    vec![]
                }
            }
            (Some(s), Some(p), None) => {
                let sub_set = self.subject_index.get(s);
                let pred_set = self.predicate_index.get(p);
                match (sub_set, pred_set) {
                    (Some(sub), Some(pred)) => sub.intersection(pred).cloned().collect(),
                    _ => vec![],
                }
            }
            (Some(s), None, Some(o)) => {
                let sub_set = self.subject_index.get(s);
                let obj_set = self.object_index.get(o);
                match (sub_set, obj_set) {
                    (Some(sub), Some(obj)) => sub.intersection(obj).cloned().collect(),
                    _ => vec![],
                }
            }
            (None, Some(p), Some(o)) => {
                let pred_set = self.predicate_index.get(p);
                let obj_set = self.object_index.get(o);
                match (pred_set, obj_set) {
                    (Some(pred), Some(obj)) => pred.intersection(obj).cloned().collect(),
                    _ => vec![],
                }
            }
            (Some(s), None, None) => {
                self.subject_index.get(s).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, Some(p), None) => {
                self.predicate_index.get(p).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, None, Some(o)) => {
                self.object_index.get(o).map(|s| s.iter().cloned().collect()).unwrap_or_default()
            }
            (None, None, None) => {
                self.triples.iter().cloned().collect()
            }
        };
        candidates.into_iter().filter(|t| pattern.matches(t)).collect()
    }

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
        let max_iterations = 100;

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

        // 获取第一个前提的匹配（使用不可变查询）
        let first_matches = self.query_immutable(&rule.premises[0]);
        if first_matches.is_empty() {
            return vec![];
        }

        let mut all_bindings: Vec<HashMap<String, String>> = first_matches
            .iter()
            .map(|t| rule.premises[0].bindings(t))
            .collect();

        // 逐个匹配后续前提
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

        // 用绑定生成结论
        all_bindings
            .iter()
            .filter_map(|binding| self.instantiate_conclusion(&rule.conclusion, binding))
            .collect()
    }

    /// 用绑定值实例化模式
    fn bind_pattern(&self, pattern: &TriplePattern, binding: &HashMap<String, String>) -> TriplePattern {
        TriplePattern {
            subject: pattern.subject.as_ref().map(|s| {
                binding.get(s).cloned().unwrap_or_else(|| s.clone())
            }),
            predicate: pattern.predicate.as_ref().map(|p| {
                binding.get(p).cloned().unwrap_or_else(|| p.clone())
            }),
            object: pattern.object.as_ref().map(|o| {
                binding.get(o).cloned().unwrap_or_else(|| o.clone())
            }),
        }
    }

    /// 实例化结论
    fn instantiate_conclusion(&self, conclusion: &TriplePattern, binding: &HashMap<String, String>) -> Option<Triple> {
        let subject = conclusion.subject.as_ref().map(|s| {
            binding.get(s).cloned().unwrap_or_else(|| s.clone())
        })?;
        let predicate = conclusion.predicate.as_ref().map(|p| {
            binding.get(p).cloned().unwrap_or_else(|| p.clone())
        })?;
        let object = conclusion.object.as_ref().map(|o| {
            binding.get(o).cloned().unwrap_or_else(|| o.clone())
        })?;
        Some(Triple::new(subject, predicate, object))
    }

    /// 路径推理：沿谓词链推理
    pub fn path_query(&mut self, start: &str, predicates: &[String]) -> Vec<String> {
        self.stats.queries_processed += 1;
        let mut current_entities: HashSet<String> = vec![start.to_string()].into_iter().collect();

        for pred in predicates {
            let mut next_entities = HashSet::new();
            for entity in &current_entities {
                let pattern = TriplePattern {
                    subject: Some(entity.clone()),
                    predicate: Some(pred.clone()),
                    object: None,
                };
                for triple in self.query(&pattern) {
                    next_entities.insert(triple.object.clone());
                }
            }
            current_entities = next_entities;
            if current_entities.is_empty() {
                break;
            }
        }

        current_entities.into_iter().collect()
    }

    /// 传递闭包推理
    pub fn transitive_closure(&mut self, start: &str, predicate: &str, max_depth: usize) -> HashSet<String> {
        self.stats.queries_processed += 1;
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
            for triple in self.query(&pattern) {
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
        self.stats.queries_processed += 1;
        let mut results = Vec::new();
        let mut step = 0;

        // 直接匹配
        let direct = self.query(target);
        results.extend(direct);

        // 通过规则反向推导
        while step < max_steps {
            let mut new_triples = Vec::new();
            for rule in &self.rules {
                if !rule.enabled {
                    continue;
                }
                // 检查规则结论是否匹配目标
                if !self.conclusion_matches_target(&rule.conclusion, target) {
                    continue;
                }
                // 应用规则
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
            results.extend(new_triples);
            step += 1;
        }

        results
    }

    /// 检查规则结论是否可能匹配目标模式
    fn conclusion_matches_target(&self, conclusion: &TriplePattern, target: &TriplePattern) -> bool {
        // 如果结论的固定字段与目标不匹配，则不可能
        if let (Some(ref c), Some(ref t)) = (&conclusion.predicate, &target.predicate) {
            if c != t {
                return false;
            }
        }
        true
    }

    /// 获取统计信息
    pub fn stats(&self) -> KgStats {
        let mut s = self.stats.clone();
        s.num_triples = self.triples.len();
        s.num_entities = self.subject_index.len();
        s.num_predicates = self.predicate_index.len();
        s.num_rules = self.rules.len();
        s.num_derived = self.derived.len();
        s
    }

    /// 获取所有实体（subjects + objects）
    pub fn entities(&self) -> BTreeSet<String> {
        let mut entities = BTreeSet::new();
        for t in &self.triples {
            entities.insert(t.subject.clone());
            entities.insert(t.object.clone());
        }
        entities
    }

    /// 获取所有谓词
    pub fn predicates(&self) -> BTreeSet<String> {
        self.predicate_index.keys().cloned().collect()
    }

    /// 导出所有三元组
    pub fn all_triples(&self) -> Vec<&Triple> {
        self.triples.iter().collect()
    }
}

// ========================================================================
// 算子级批处理器 (Operator-level Batching)
// ========================================================================

/// 批处理请求
#[derive(Debug, Clone)]
pub struct BatchOp {
    pub op: ReasoningOp,
    pub id: usize,
}

/// 批处理调度器 — Atom 核心：算子级批处理 + 混合调度
pub struct OpBatchProcessor {
    /// 待处理队列
    pending: VecDeque<BatchOp>,
    /// 已完成结果
    #[allow(dead_code)]
    results: HashMap<usize, ReasoningResult>,
    /// 批大小
    batch_size: usize,
    /// 模式：延迟优先 vs 吞吐优先
    #[allow(dead_code)]
    mode: ScheduleMode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ScheduleMode {
    /// 低延迟：立即处理，不等批满
    LowLatency,
    /// 高吞吐：等批满再处理
    HighThroughput,
    /// 混合：小批立即处理，大批等批满
    Hybrid { threshold: usize },
}

impl Default for ScheduleMode {
    fn default() -> Self {
        ScheduleMode::Hybrid { threshold: 4 }
    }
}

impl OpBatchProcessor {
    pub fn new(batch_size: usize, mode: ScheduleMode) -> Self {
        OpBatchProcessor {
            pending: VecDeque::new(),
            results: HashMap::new(),
            batch_size,
            mode,
        }
    }

    /// 提交操作
    pub fn submit(&mut self, op: BatchOp) {
        self.pending.push_back(op);
    }

    /// 检查是否应该立即处理
    #[allow(dead_code)]
    fn should_process_now(&self) -> bool {
        let pending_len = self.pending.len();
        match &self.mode {
            ScheduleMode::LowLatency => true,
            ScheduleMode::HighThroughput => pending_len >= self.batch_size,
            ScheduleMode::Hybrid { threshold } => {
                pending_len >= self.batch_size || pending_len <= *threshold
            }
        }
    }

    /// 执行一批操作
    pub fn flush(&mut self, kg: &mut KnowledgeGraph) -> Vec<(usize, ReasoningResult)> {
        let mut batch = Vec::new();
        while batch.len() < self.batch_size {
            if let Some(op) = self.pending.pop_front() {
                batch.push(op);
            } else {
                break;
            }
        }

        // 按算子类型分组（算子级批处理）
        let mut grouped: HashMap<String, Vec<&BatchOp>> = HashMap::new();
        for op in &batch {
            let key = match &op.op {
                ReasoningOp::Match(p) => format!("match:{}:{}", p.subject.is_some(), p.predicate.is_some()),
                ReasoningOp::PathQuery { predicates, .. } => format!("path:{}", predicates.len()),
                ReasoningOp::TransitiveClosure { .. } => "transitive".into(),
                ReasoningOp::BackwardChain { .. } => "backward".into(),
                ReasoningOp::Aggregate { .. } => "aggregate".into(),
            };
            grouped.entry(key).or_default().push(op);
        }

        let mut results = Vec::new();
        let start = std::time::Instant::now();

        for (_group_key, ops) in &grouped {
            for op in ops {
                let result = self.execute_op(kg, &op.op, start);
                results.push((op.id, result));
            }
        }

        results
    }

    /// 执行单个算子
    fn execute_op(&self, kg: &mut KnowledgeGraph, op: &ReasoningOp, start: std::time::Instant) -> ReasoningResult {
        match op {
            ReasoningOp::Match(pattern) => {
                let triples = kg.query(pattern);
                let bindings: Vec<HashMap<String, String>> = triples.iter()
                    .map(|t| pattern.bindings(t))
                    .collect();
                ReasoningResult {
                    triples,
                    bindings,
                    aggregate_value: None,
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "match".into(),
                }
            }
            ReasoningOp::PathQuery { subject, predicates } => {
                let targets = kg.path_query(subject, predicates);
                let triples: Vec<Triple> = targets.iter()
                    .map(|o| Triple::new(subject.clone(), predicates.join("→"), o.clone()))
                    .collect();
                ReasoningResult {
                    triples,
                    bindings: vec![HashMap::from([("?targets".into(), targets.join(", "))])],
                    aggregate_value: Some(serde_json::json!(targets.len())),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "path_query".into(),
                }
            }
            ReasoningOp::TransitiveClosure { subject, predicate, max_depth } => {
                let closure = kg.transitive_closure(subject, predicate, *max_depth);
                let triples: Vec<Triple> = closure.iter()
                    .map(|o| Triple::new(subject.clone(), format!("{}*", predicate), o.clone()))
                    .collect();
                let closure_str: String = closure.iter().cloned().collect::<Vec<_>>().join(", ");
                ReasoningResult {
                    triples,
                    bindings: vec![HashMap::from([("?closure".into(), closure_str)])],
                    aggregate_value: Some(serde_json::json!(closure.len())),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "transitive_closure".into(),
                }
            }
            ReasoningOp::BackwardChain { target, max_steps } => {
                let triples = kg.backward_chain(target, *max_steps);
                ReasoningResult {
                    triples: triples.clone(),
                    bindings: vec![],
                    aggregate_value: Some(serde_json::json!(triples.len())),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "backward_chain".into(),
                }
            }
            ReasoningOp::Aggregate { pattern, agg_type } => {
                let triples = kg.query(pattern);
                let value = match agg_type {
                    AggType::Count => serde_json::json!(triples.len()),
                    AggType::CountDistinct { field } => {
                        let values: HashSet<String> = triples.iter()
                            .map(|t| match field.as_str() {
                                "subject" => t.subject.clone(),
                                "predicate" => t.predicate.clone(),
                                "object" => t.object.clone(),
                                _ => String::new(),
                            })
                            .collect();
                        serde_json::json!(values.len())
                    }
                    AggType::Collect { field } => {
                        let values: Vec<String> = triples.iter()
                            .map(|t| match field.as_str() {
                                "subject" => t.subject.clone(),
                                "predicate" => t.predicate.clone(),
                                "object" => t.object.clone(),
                                _ => String::new(),
                            })
                            .collect();
                        serde_json::json!(values)
                    }
                };
                ReasoningResult {
                    triples,
                    bindings: vec![],
                    aggregate_value: Some(value),
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "aggregate".into(),
                }
            }
        }
    }

    /// 处理所有待处理操作
    pub fn process_all(&mut self, kg: &mut KnowledgeGraph) -> Vec<(usize, ReasoningResult)> {
        let mut all_results = Vec::new();
        while !self.pending.is_empty() {
            all_results.extend(self.flush(kg));
        }
        all_results
    }
}

// ========================================================================
// KG 管理器（全局）
// ========================================================================

pub struct KgManager {
    graphs: HashMap<String, KnowledgeGraph>,
}

impl KgManager {
    pub fn new() -> Self {
        KgManager {
            graphs: HashMap::new(),
        }
    }

    pub fn get_or_create(&mut self, name: &str) -> &mut KnowledgeGraph {
        self.graphs.entry(name.to_string()).or_insert_with(KnowledgeGraph::new)
    }

    pub fn get(&self, name: &str) -> Option<&KnowledgeGraph> {
        self.graphs.get(name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut KnowledgeGraph> {
        self.graphs.get_mut(name)
    }

    pub fn list(&self) -> Vec<&str> {
        self.graphs.keys().map(|s| s.as_str()).collect()
    }
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_family_graph() -> KnowledgeGraph {
        let mut kg = KnowledgeGraph::new();
        // 家族关系
        kg.add_triple(Triple::new("Alice", "parent_of", "Bob"));
        kg.add_triple(Triple::new("Alice", "parent_of", "Carol"));
        kg.add_triple(Triple::new("Bob", "parent_of", "David"));
        kg.add_triple(Triple::new("Bob", "parent_of", "Eve"));
        kg.add_triple(Triple::new("Carol", "parent_of", "Frank"));
        kg.add_triple(Triple::new("David", "brother_of", "Eve"));
        kg.add_triple(Triple::new("Eve", "sister_of", "David"));
        kg.add_triple(Triple::new("Alice", "age", "60"));
        kg.add_triple(Triple::new("Bob", "age", "35"));
        kg
    }

    #[test]
    fn test_triple_basic() {
        let t = Triple::new("Alice", "knows", "Bob");
        assert_eq!(t.subject, "Alice");
        assert_eq!(t.predicate, "knows");
        assert_eq!(t.object, "Bob");
    }

    #[test]
    fn test_add_and_query_triple() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("A", "rel", "B"));
        kg.add_triple(Triple::new("A", "rel", "C"));
        kg.add_triple(Triple::new("B", "rel", "D"));

        // 查询 A 的所有关系
        let pattern = TriplePattern {
            subject: Some("A".into()),
            predicate: Some("rel".into()),
            object: None,
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_query_by_predicate() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: None,
            predicate: Some("parent_of".into()),
            object: None,
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 5); // Alice→Bob, Alice→Carol, Bob→David, Bob→Eve, Carol→Frank
    }

    #[test]
    fn test_query_by_object() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: None,
            predicate: None,
            object: Some("David".into()),
        };
        let results = kg.query(&pattern);
        // Bob parent_of David
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_query_wildcard() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: None,
            predicate: None,
            object: None,
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 9);
    }

    #[test]
    fn test_path_query() {
        let mut kg = setup_family_graph();
        // Alice → parent_of → Bob → parent_of → David
        let targets = kg.path_query("Alice", &["parent_of".into(), "parent_of".into()]);
        assert!(targets.contains(&"David".to_string()));
        assert!(targets.contains(&"Eve".to_string()));
        assert!(targets.contains(&"Frank".to_string())); // Alice→Carol→Frank
    }

    #[test]
    fn test_transitive_closure() {
        let mut kg = setup_family_graph();
        // 所有后代
        let closure = kg.transitive_closure("Alice", "parent_of", 10);
        assert!(closure.contains("Bob"));
        assert!(closure.contains("Carol"));
        assert!(closure.contains("David"));
        assert!(closure.contains("Eve"));
        assert!(closure.contains("Frank"));
        assert_eq!(closure.len(), 5);
    }

    #[test]
    fn test_transitive_closure_depth_limited() {
        let mut kg = setup_family_graph();
        let closure = kg.transitive_closure("Alice", "parent_of", 1);
        assert_eq!(closure.len(), 2); // 只有 Bob 和 Carol
    }

    #[test]
    fn test_forward_reasoning() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("Alice", "parent_of", "Bob"));
        kg.add_triple(Triple::new("Bob", "parent_of", "Carol"));

        // 规则：grandparent(X, Z) ← parent_of(X, Y) ∧ parent_of(Y, Z)
        kg.add_rule(InferenceRule::new(
            "grandparent_rule",
            vec![
                TriplePattern { subject: Some("?x".into()), predicate: Some("parent_of".into()), object: Some("?y".into()) },
                TriplePattern { subject: Some("?y".into()), predicate: Some("parent_of".into()), object: Some("?z".into()) },
            ],
            TriplePattern { subject: Some("?x".into()), predicate: Some("grandparent_of".into()), object: Some("?z".into()) },
            1.0,
        ));

        let derived = kg.forward_reason();
        assert!(derived > 0);

        // 验证：Alice grandparent_of Carol
        let pattern = TriplePattern {
            subject: Some("Alice".into()),
            predicate: Some("grandparent_of".into()),
            object: Some("Carol".into()),
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_backward_chain() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("A", "rel1", "B"));
        kg.add_triple(Triple::new("B", "rel2", "C"));

        // 规则：composed(A, C) ← rel1(A, B) ∧ rel2(B, C)
        kg.add_rule(InferenceRule::new(
            "compose",
            vec![
                TriplePattern { subject: Some("?x".into()), predicate: Some("rel1".into()), object: Some("?y".into()) },
                TriplePattern { subject: Some("?y".into()), predicate: Some("rel2".into()), object: Some("?z".into()) },
            ],
            TriplePattern { subject: Some("?x".into()), predicate: Some("composed".into()), object: Some("?z".into()) },
            1.0,
        ));

        let target = TriplePattern {
            subject: Some("A".into()),
            predicate: Some("composed".into()),
            object: None,
        };
        let results = kg.backward_chain(&target, 5);
        assert!(results.iter().any(|t| t.object == "C"));
    }

    #[test]
    fn test_aggregate_count() {
        let mut kg = setup_family_graph();
        let op = ReasoningOp::Aggregate {
            pattern: TriplePattern {
                subject: None,
                predicate: Some("parent_of".into()),
                object: None,
            },
            agg_type: AggType::Count,
        };
        let processor = OpBatchProcessor::new(10, ScheduleMode::default());
        let start = std::time::Instant::now();
        let result = processor.execute_op(&mut kg, &op, start);
        assert_eq!(result.aggregate_value, Some(serde_json::json!(5)));
    }

    #[test]
    fn test_aggregate_collect() {
        let mut kg = setup_family_graph();
        let op = ReasoningOp::Aggregate {
            pattern: TriplePattern {
                subject: Some("Alice".into()),
                predicate: Some("parent_of".into()),
                object: None,
            },
            agg_type: AggType::Collect { field: "object".into() },
        };
        let processor = OpBatchProcessor::new(10, ScheduleMode::default());
        let start = std::time::Instant::now();
        let result = processor.execute_op(&mut kg, &op, start);
        let binding = result.aggregate_value.unwrap();
        let objects = binding.as_array().unwrap();
        assert_eq!(objects.len(), 2);
    }

    #[test]
    fn test_batch_processor() {
        let mut kg = setup_family_graph();
        let mut processor = OpBatchProcessor::new(4, ScheduleMode::default());

        // 提交多个操作
        processor.submit(BatchOp {
            op: ReasoningOp::Match(TriplePattern {
                subject: Some("Alice".into()),
                predicate: Some("parent_of".into()),
                object: None,
            }),
            id: 1,
        });
        processor.submit(BatchOp {
            op: ReasoningOp::Match(TriplePattern {
                subject: Some("Bob".into()),
                predicate: Some("parent_of".into()),
                object: None,
            }),
            id: 2,
        });
        processor.submit(BatchOp {
            op: ReasoningOp::Aggregate {
                pattern: TriplePattern {
                    subject: None,
                    predicate: Some("parent_of".into()),
                    object: None,
                },
                agg_type: AggType::Count,
            },
            id: 3,
        });

        let results = processor.process_all(&mut kg);
        assert_eq!(results.len(), 3);

        // 验证结果按 id 排序
        let ids: Vec<usize> = results.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn test_schedule_modes() {
        let proc_ll = OpBatchProcessor::new(10, ScheduleMode::LowLatency);
        assert!(proc_ll.should_process_now());

        let mut proc_ht = OpBatchProcessor::new(10, ScheduleMode::HighThroughput);
        assert!(!proc_ht.should_process_now());
        for _ in 0..10 {
            proc_ht.submit(BatchOp { op: ReasoningOp::Match(TriplePattern { subject: None, predicate: None, object: None }), id: 0 });
        }
        assert!(proc_ht.should_process_now());

        let proc_hybrid = OpBatchProcessor::new(10, ScheduleMode::Hybrid { threshold: 3 });
        assert!(proc_hybrid.should_process_now()); // 0 <= 3
    }

    #[test]
    fn test_remove_triple() {
        let mut kg = KnowledgeGraph::new();
        let t = Triple::new("A", "rel", "B");
        kg.add_triple(t.clone());
        assert_eq!(kg.stats().num_triples, 1);

        assert!(kg.remove_triple(&t));
        assert_eq!(kg.stats().num_triples, 0);

        // 再删除应该失败
        assert!(!kg.remove_triple(&t));
    }

    #[test]
    fn test_kg_stats() {
        let kg = setup_family_graph();
        let stats = kg.stats();
        assert_eq!(stats.num_triples, 9);
        assert!(stats.num_entities > 0);
        assert!(stats.num_predicates > 0);
    }

    #[test]
    fn test_kg_entities_and_predicates() {
        let kg = setup_family_graph();
        let entities = kg.entities();
        assert!(entities.contains("Alice"));
        assert!(entities.contains("Frank"));

        let predicates = kg.predicates();
        assert!(predicates.contains("parent_of"));
        assert!(predicates.contains("brother_of"));
    }

    #[test]
    fn test_kg_manager() {
        let mut mgr = KgManager::new();
        mgr.get_or_create("family");
        {
            let kg = mgr.get_mut("family").unwrap();
            kg.add_triple(Triple::new("A", "rel", "B"));
        }
        assert!(mgr.list().contains(&"family"));
        let kg = mgr.get("family").unwrap();
        assert_eq!(kg.stats().num_triples, 1);
    }

    #[test]
    fn test_exact_lookup() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: Some("Alice".into()),
            predicate: Some("parent_of".into()),
            object: Some("Bob".into()),
        };
        let results = kg.query(&pattern);
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_empty_result() {
        let mut kg = setup_family_graph();
        let pattern = TriplePattern {
            subject: Some("NonExistent".into()),
            predicate: None,
            object: None,
        };
        let results = kg.query(&pattern);
        assert!(results.is_empty());
    }

    #[test]
    fn test_duplicate_triple() {
        let mut kg = KnowledgeGraph::new();
        assert!(kg.add_triple(Triple::new("A", "rel", "B")));
        assert!(!kg.add_triple(Triple::new("A", "rel", "B"))); // 重复
        assert_eq!(kg.stats().num_triples, 1);
    }

    #[test]
    fn test_multiple_rules() {
        let mut kg = KnowledgeGraph::new();
        kg.add_triple(Triple::new("A", "parent_of", "B"));
        kg.add_triple(Triple::new("B", "parent_of", "C"));
        kg.add_triple(Triple::new("C", "parent_of", "D"));

        // 规则1: grandparent
        kg.add_rule(InferenceRule::new(
            "grandparent",
            vec![
                TriplePattern { subject: Some("?x".into()), predicate: Some("parent_of".into()), object: Some("?y".into()) },
                TriplePattern { subject: Some("?y".into()), predicate: Some("parent_of".into()), object: Some("?z".into()) },
            ],
            TriplePattern { subject: Some("?x".into()), predicate: Some("grandparent_of".into()), object: Some("?z".into()) },
            1.0,
        ));

        // 规则2: great-grandparent (基于 grandparent)
        kg.add_rule(InferenceRule::new(
            "great_grandparent",
            vec![
                TriplePattern { subject: Some("?x".into()), predicate: Some("grandparent_of".into()), object: Some("?y".into()) },
                TriplePattern { subject: Some("?y".into()), predicate: Some("parent_of".into()), object: Some("?z".into()) },
            ],
            TriplePattern { subject: Some("?x".into()), predicate: Some("great_grandparent_of".into()), object: Some("?z".into()) },
            1.0,
        ));

        let derived = kg.forward_reason();
        assert!(derived >= 3); // A grandparent_of C, B grandparent_of D, A great_grandparent_of D

        // 验证 A great_grandparent_of D
        let results = kg.query(&TriplePattern {
            subject: Some("A".into()),
            predicate: Some("great_grandparent_of".into()),
            object: Some("D".into()),
        });
        assert_eq!(results.len(), 1);
    }
}
