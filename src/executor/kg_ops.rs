/// 知识图谱模块 - 负责三元组存储和查询
///
/// 职责：
/// 1. 添加三元组（Subject-Predicate-Object）
/// 2. 查询三元组（模式匹配）
/// 3. 路径推理（传递闭包）
///
/// 设计思想：
/// - 知识图谱是语义网络的载体
/// - 三元组是知识的最小单元

use super::DsqpExecutor;
use super::KG_GRAPHS;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::kg_reasoner::{Triple, TriplePattern};
use serde_json::{json, Value};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 添加三元组到知识图谱
    ///
    /// # 参数
    /// - `req`: 包含 subject、predicate、object
    ///
    /// # 返回
    /// - 添加成功的三元组数量
    pub fn execute_kg_add_triple(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析参数
        let subject = req
            .subject
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("subject 字段不能为空".into()))?;
        let predicate = req
            .predicate
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("predicate 字段不能为空".into()))?;
        let object = req
            .object
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("object 字段不能为空".into()))?;

        // 2. 获取知识图谱
        let mut graphs = KG_GRAPHS
            .write()
            .map_err(|e| PksError::Internal(format!("获取知识图谱失败: {}", e)))?;
        let graph = graphs.get_or_create(&req.table);

        // 3. 批量添加（如果包含 entries）
        let mut added = 0;
        if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
            for entry in entries {
                if let Some(map) = entry.as_object() {
                    let s = map.get("subject").and_then(|v| v.as_str()).unwrap_or(subject);
                    let p = map.get("predicate").and_then(|v| v.as_str()).unwrap_or(predicate);
                    let o = map.get("object").and_then(|v| v.as_str()).unwrap_or(object);
                    if graph.add_triple(Triple::new(s, p, o)) {
                        added += 1;
                    }
                }
            }
        }

        // 4. 添加单个三元组
        if graph.add_triple(Triple::new(subject, predicate, object)) {
            added += 1;
        }

        // 5. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([("added".into(), json!(added))])],
            total: Some(added as u64),
            operation: "kg_add_triple".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 查询知识图谱三元组
    ///
    /// # 参数
    /// - `req`: 包含 subject、predicate、object（均可选，用于模式匹配）
    ///
    /// # 返回
    /// - 匹配的三元组列表
    pub fn execute_kg_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 构建查询模式
        let pattern = TriplePattern {
            subject: req.subject.clone(),
            predicate: req.predicate.clone(),
            object: req.object.clone(),
        };

        // 2. 查询知识图谱（query 需要更新统计，使用写锁）
        let mut graphs = KG_GRAPHS
            .write()
            .map_err(|e| PksError::Internal(format!("获取知识图谱失败: {}", e)))?;

        if let Some(graph) = graphs.get_mut(&req.table) {
            // 3. 执行查询
            let triples = graph.query(&pattern);
            let count = triples.len();

            let data: Vec<HashMap<String, Value>> = triples
                .iter()
                .map(|t| {
                    HashMap::from([
                        ("subject".into(), json!(t.subject)),
                        ("predicate".into(), json!(t.predicate)),
                        ("object".into(), json!(t.object)),
                    ])
                })
                .collect();

            // 4. 构建响应
            Ok(DsqpResponse {
                status: "success".into(),
                data,
                total: Some(count as u64),
                operation: "kg_query".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            })
        } else {
            // 知识图谱不存在
            Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "kg_query".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }

    /// KG 路径查询
    pub fn execute_kg_path_query(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req.subject.as_deref().ok_or_else(|| {
            PksError::ValidationError("subject 字段不能为空".into())
        })?;
        let predicates_str = req.predicates.as_deref().ok_or_else(|| {
            PksError::ValidationError("predicates 字段不能为空（逗号分隔谓词链）".into())
        })?;
        let predicates: Vec<String> = predicates_str
            .split(',')
            .map(|s| s.trim().to_string())
            .collect();

        let mut graphs = super::KG_GRAPHS.write().map_err(|e| {
            PksError::Internal(format!("获取知识图谱锁失败: {}", e))
        })?;
        if let Some(graph) = graphs.get_mut(&req.table) {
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
            Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "kg_path_query".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }

    /// KG 传递闭包
    pub fn execute_kg_transitive_closure(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let subject = req.subject.as_deref().ok_or_else(|| {
            PksError::ValidationError("subject 字段不能为空".into())
        })?;
        let predicate = req.predicate.as_deref().ok_or_else(|| {
            PksError::ValidationError("predicate 字段不能为空".into())
        })?;
        let max_depth = req.max_depth.unwrap_or(10);

        let mut graphs = super::KG_GRAPHS.write().map_err(|e| {
            PksError::Internal(format!("获取知识图谱锁失败: {}", e))
        })?;
        if let Some(graph) = graphs.get_mut(&req.table) {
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
            Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "kg_transitive_closure".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }

    /// KG 前向推理
    pub fn execute_kg_forward_reason(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let mut graphs = super::KG_GRAPHS.write().map_err(|e| {
            PksError::Internal(format!("获取知识图谱锁失败: {}", e))
        })?;
        if let Some(graph) = graphs.get_mut(&req.table) {
            if let Some(rules) = req.data.get("rules").and_then(|v| v.as_array()) {
                for rule_val in rules {
                    if let Ok(rule) =
                        serde_json::from_value::<crate::storage::kg_reasoner::InferenceRule>(
                            rule_val.clone(),
                        )
                    {
                        graph.add_rule(rule);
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
            Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "kg_forward_reason".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }

    /// KG 统计信息
    pub fn execute_kg_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let graphs = super::KG_GRAPHS.read().map_err(|e| {
            PksError::Internal(format!("获取知识图谱锁失败: {}", e))
        })?;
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
            Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "kg_stats".into(),
                table: req.table.clone(),
                error: Some("知识图谱不存在".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }
}
