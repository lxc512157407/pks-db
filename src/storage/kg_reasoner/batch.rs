//! KG Reasoner - 算子级批处理器

use std::collections::{HashMap, HashSet, VecDeque};

use super::graph::KnowledgeGraph;
use super::types::*;

/// 批处理请求
#[derive(Debug, Clone)]
pub struct BatchOp {
    pub op: ReasoningOp,
    pub id: usize,
}

/// 调度模式
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub enum ScheduleMode {
    LowLatency,
    HighThroughput,
    Hybrid { threshold: usize },
}

impl Default for ScheduleMode {
    fn default() -> Self {
        ScheduleMode::Hybrid { threshold: 4 }
    }
}

/// 批处理调度器 — Atom 核心：算子级批处理 + 混合调度
pub struct OpBatchProcessor {
    pending: VecDeque<BatchOp>,
    #[allow(dead_code)]
    results: HashMap<usize, ReasoningResult>,
    batch_size: usize,
    #[allow(dead_code)]
    mode: ScheduleMode,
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
    pub(crate) fn should_process_now(&self) -> bool {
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
                ReasoningOp::Match(p) => {
                    format!("match:{}:{}", p.subject.is_some(), p.predicate.is_some())
                }
                ReasoningOp::PathQuery { predicates, .. } => format!("path:{}", predicates.len()),
                ReasoningOp::TransitiveClosure { .. } => "transitive".into(),
                ReasoningOp::BackwardChain { .. } => "backward".into(),
                ReasoningOp::Aggregate { .. } => "aggregate".into(),
            };
            grouped.entry(key).or_default().push(op);
        }

        let mut results = Vec::new();
        let start = std::time::Instant::now();

        for ops in grouped.values() {
            for op in ops {
                let result = Self::execute_op(kg, &op.op, start);
                results.push((op.id, result));
            }
        }

        results
    }

    /// 执行单个算子
    pub(crate) fn execute_op(
        kg: &mut KnowledgeGraph,
        op: &ReasoningOp,
        start: std::time::Instant,
    ) -> ReasoningResult {
        match op {
            ReasoningOp::Match(pattern) => {
                let triples = kg.query(pattern);
                let bindings = triples.iter().map(|t| pattern.bindings(t)).collect();
                ReasoningResult {
                    triples,
                    bindings,
                    aggregate_value: None,
                    elapsed_us: start.elapsed().as_micros() as u64,
                    operator: "match".into(),
                }
            }
            ReasoningOp::PathQuery {
                subject,
                predicates,
            } => {
                let targets = kg.path_query(subject, predicates);
                let triples = targets
                    .iter()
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
            ReasoningOp::TransitiveClosure {
                subject,
                predicate,
                max_depth,
            } => {
                let closure = kg.transitive_closure(subject, predicate, *max_depth);
                let triples = closure
                    .iter()
                    .map(|o| Triple::new(subject.clone(), format!("{}*", predicate), o.clone()))
                    .collect();
                let closure_str = closure.iter().cloned().collect::<Vec<_>>().join(", ");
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
                        let values: HashSet<String> = triples
                            .iter()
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
                        let values: Vec<String> = triples
                            .iter()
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
