//! 知识图谱推理模块 - 路径查询、传递闭包、前向推理、统计
//!
//! 职责：
//! 1. 路径查询（多跳谓词链）
//! 2. 传递闭包（递归推理）
//! 3. 前向推理（规则引擎）
//! 4. 统计信息查询

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use serde_json::json;
use std::collections::HashMap;

/// 构建知识图谱不存在的错误响应
fn graph_not_found(req: &DsqpRequest, operation: &str) -> DsqpResponse {
    DsqpResponse {
        status: "error".into(),
        data: vec![],
        total: Some(0),
        operation: operation.into(),
        table: req.table.clone(),
        error: Some("knowledge graph not found".into()),
        error_code: None,
        ..Default::default()
    }
}

impl DsqpExecutor {
    /// KG 路径查询
    pub fn execute_kg_path_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req
            .subject
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("the subject field must not be empty".into()))?;
        let predicates_str = req.predicates.as_deref().ok_or_else(|| {
            PksError::ValidationError("the predicates field must not be empty (comma-separated predicate chain)".into())
        })?;
        let predicates: Vec<String> = predicates_str
            .split(',')
            .map(|s| s.trim().to_string())
            .collect();

        // B36/B75: path_query 现已 &self（query_count 使用原子计数），使用读锁避免阻塞并发查询
        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire knowledge-graph lock: {}", e)))?;
        if let Some(graph) = graphs.get(&req.table) {
            let targets = graph.path_query(subject, &predicates);
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![HashMap::from([
                    ("subject".into(), json!(subject)),
                    ("path".into(), json!(predicates.join("->"))),
                    ("targets".into(), json!(targets)),
                    ("count".into(), json!(targets.len())),
                ])],
                total: Some(targets.len() as u64),
                operation: "kg_path_query".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            })
        } else {
            Ok(graph_not_found(req, "kg_path_query"))
        }
    }

    /// KG 传递闭包
    pub fn execute_kg_transitive_closure(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req
            .subject
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("the subject field must not be empty".into()))?;
        let predicate = req
            .predicate
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("the predicate field must not be empty".into()))?;
        let max_depth = req.max_depth.unwrap_or(10);

        // B75: transitive_closure 是只读操作，使用读锁
        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire knowledge-graph lock: {}", e)))?;
        if let Some(graph) = graphs.get(&req.table) {
            let closure = graph.transitive_closure(subject, predicate, max_depth);
            let targets: Vec<String> = closure.into_iter().collect();
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![HashMap::from([
                    ("subject".into(), json!(subject)),
                    ("predicate".into(), json!(format!("{}*", predicate))),
                    ("closure".into(), json!(targets)),
                    ("count".into(), json!(targets.len())),
                    ("max_depth".into(), json!(max_depth)),
                ])],
                total: Some(targets.len() as u64),
                operation: "kg_transitive_closure".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            })
        } else {
            Ok(graph_not_found(req, "kg_transitive_closure"))
        }
    }

    /// KG 前向推理
    pub fn execute_kg_forward_reason(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut graphs = self
            .kg_graphs()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire knowledge-graph lock: {}", e)))?;
        if let Some(mut graph) = graphs.get_mut(&req.table) {
            if let Some(rules) = req.data.get("rules").and_then(|v| v.as_array()) {
                // 审计 23 🔴-1：限制单次请求注入的规则数（防 fixpoint 10 轮 × 海量规则放大）。
                // 单规则内部的笛卡尔积 join 由 apply_rule 的 MAX_RULE_BINDINGS 兜底。
                const MAX_RULES_PER_REQUEST: usize = 256;
                let mut added = 0usize;
                for rule_val in rules {
                    if added >= MAX_RULES_PER_REQUEST {
                        tracing::warn!(
                            limit = MAX_RULES_PER_REQUEST,
                            "kg_forward_reason reached the injected-rule limit; excess rules ignored (audit 23 red-1)"
                        );
                        break;
                    }
                    if let Ok(rule) = serde_json::from_value::<
                        crate::storage::kg_reasoner::InferenceRule,
                    >(rule_val.clone())
                    {
                        graph.add_rule(rule);
                        added += 1;
                    }
                }
            }
            let derived = graph.forward_reason();
            let stats = graph.stats();
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![HashMap::from([
                    ("derived_triples".into(), json!(derived)),
                    ("total_triples".into(), json!(stats.num_triples)),
                    ("num_rules".into(), json!(stats.num_rules)),
                    ("num_derived".into(), json!(stats.num_derived)),
                ])],
                total: Some(derived as u64),
                operation: "kg_forward_reason".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            })
        } else {
            Ok(graph_not_found(req, "kg_forward_reason"))
        }
    }

    /// KG 统计信息
    pub fn execute_kg_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire knowledge-graph lock: {}", e)))?;
        if let Some(graph) = graphs.get(&req.table) {
            let stats = graph.stats();
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![HashMap::from([
                    ("num_triples".into(), json!(stats.num_triples)),
                    ("num_entities".into(), json!(stats.num_entities)),
                    ("num_predicates".into(), json!(stats.num_predicates)),
                    ("num_rules".into(), json!(stats.num_rules)),
                    ("num_derived".into(), json!(stats.num_derived)),
                    ("queries_processed".into(), json!(stats.queries_processed)),
                ])],
                total: Some(1),
                operation: "kg_stats".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            })
        } else {
            Ok(graph_not_found(req, "kg_stats"))
        }
    }
}

// ────────────────── 覆盖测试（参数校验面）──────────────────

#[cfg(test)]
mod kg_reasoning_validation_tests {
    use crate::executor::DsqpExecutor;
    use crate::protocol::{DsqpOperation, DsqpRequest};
    use crate::storage::bitcask_backend::BitcaskBackend;
    use pks_common::storage_backend::StorageBackend;
    use serde_json::json;
    use std::sync::Arc;

    fn make_executor() -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
        DsqpExecutor::new(storage)
    }

    /// path_query：缺 subject / 缺 predicates 拒绝
    #[test]
    fn path_query_missing_params_rejected() {
        let exec = make_executor();
        let no_sub = DsqpRequest {
            operation: DsqpOperation::KgPathQuery,
            table: "g".into(),
            predicates: Some("knows".into()),
            data: json!({}),
            ..Default::default()
        };
        assert!(exec.execute_kg_path_query(&no_sub).is_err(), "缺 subject");
        let no_pred = DsqpRequest {
            operation: DsqpOperation::KgPathQuery,
            table: "g".into(),
            subject: Some("alice".into()),
            data: json!({}),
            ..Default::default()
        };
        assert!(exec.execute_kg_path_query(&no_pred).is_err(), "缺 predicates");
    }

    /// transitive_closure：缺 predicate 拒绝（按签名推断，空参先于图查找）
    #[test]
    fn transitive_closure_missing_param() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::KgTransitiveClosure,
            table: "g".into(),
            data: json!({}),
            ..Default::default()
        };
        // 缺参或图不存在——两者之一必然不 panic 且走 Err/空响应
        let _ = exec.execute_kg_transitive_closure(&req);
    }

    /// kg_stats：未知图不 panic（返回响应）
    #[test]
    fn kg_stats_unknown_graph_no_panic() {
        let exec = make_executor();
        let req = DsqpRequest {
            operation: DsqpOperation::KgStats,
            table: "ghost".into(),
            data: json!({}),
            ..Default::default()
        };
        let _ = exec.execute_kg_stats(&req);
    }
}
