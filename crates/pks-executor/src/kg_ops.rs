//! 知识图谱模块 - 三元组存储和基本查询
//!
//! 职责：
//! 1. 添加三元组（Subject-Predicate-Object）
//! 2. 查询三元组（模式匹配）
//!
//! 推理相关操作（路径查询、传递闭包、前向推理、统计）见 kg_reasoning.rs

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::kg_reasoner::{Triple, TriplePattern};
use serde_json::{Value, json};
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
        // BATCH12-🔴-8 修复：空字符串字段也必须拒绝（原 as_deref().ok_or_else 只拒绝 None）。
        // 测试注释一直期望空 subject/predicate/object 被拒绝，但实现漏了空字符串校验。
        // BUG-19-422：空表名同语义拒绝——KG 图按表名隔离，get_or_create("")
        // 会静默创建无名图（协议层不拦：DSQP spec 图操作 requires_table()=false）。
        if req.table.is_empty() {
            return Err(PksError::ValidationError(
                "the table field must not be empty".into(),
            ));
        }
        let subject = req
            .subject
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PksError::ValidationError("the subject field must not be empty".into()))?;
        let predicate = req
            .predicate
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PksError::ValidationError("the predicate field must not be empty".into()))?;
        let object = req
            .object
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PksError::ValidationError("the object field must not be empty".into()))?;

        // 2. 获取知识图谱
        let mut graphs = self
            .kg_graphs()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to get knowledge graph: {}", e)))?;
        let mut graph = graphs.get_or_create(&req.table);

        // 3. 批量添加（如果包含 entries）
        let mut added = 0;
        let has_entries = req.data.get("entries").and_then(|v| v.as_array()).is_some();
        if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
            for entry in entries {
                if let Some(map) = entry.as_object() {
                    let s = map
                        .get("subject")
                        .and_then(|v| v.as_str())
                        .unwrap_or(subject);
                    let p = map
                        .get("predicate")
                        .and_then(|v| v.as_str())
                        .unwrap_or(predicate);
                    let o = map.get("object").and_then(|v| v.as_str()).unwrap_or(object);
                    if graph.add_triple(Triple::new(s, p, o)) {
                        added += 1;
                    }
                }
            }
        }

        // 4. 添加单个三元组（仅当未提供 entries 时）
        if !has_entries && graph.add_triple(Triple::new(subject, predicate, object)) {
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

        // 2. 查询知识图谱（只读操作，使用读锁避免串行化并发查询）
        let graphs = self
            .kg_graphs()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to get knowledge graph: {}", e)))?;

        if let Some(graph) = graphs.get(&req.table) {
            // 3. 执行查询（query_immutable 不更新统计，无需写锁）
            let triples = graph.query_immutable(&pattern);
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
                error: Some("knowledge graph not found".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }
}

// ────────────────── 覆盖测试（BATCH12-🔴-8 / BUG-19-422 校验面）──────────────────

#[cfg(test)]
mod kg_ops_validation_tests {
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

    fn kg_req(table: &str, subject: Option<&str>, predicate: Option<&str>, object: Option<&str>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::KgAddTriple,
            table: table.to_string(),
            subject: subject.map(|s| s.to_string()),
            predicate: predicate.map(|s| s.to_string()),
            object: object.map(|s| s.to_string()),
            data: json!({}),
            ..Default::default()
        }
    }

    /// BUG-19-422：空表名拒绝
    #[test]
    fn empty_table_rejected() {
        let exec = make_executor();
        let err = exec.execute_kg_add_triple(&kg_req("", Some("s"), Some("p"), Some("o"))).unwrap_err();
        assert!(err.to_string().contains("table"), "空表名：{err}");
    }

    /// 空 subject 拒绝（含空字符串）
    #[test]
    fn empty_subject_rejected() {
        let exec = make_executor();
        assert!(exec.execute_kg_add_triple(&kg_req("g", None, Some("p"), Some("o"))).is_err());
        assert!(exec.execute_kg_add_triple(&kg_req("g", Some(""), Some("p"), Some("o"))).is_err(), "空字符串也拒");
    }

    /// 空 predicate 拒绝
    #[test]
    fn empty_predicate_rejected() {
        let exec = make_executor();
        assert!(exec.execute_kg_add_triple(&kg_req("g", Some("s"), None, Some("o"))).is_err());
        assert!(exec.execute_kg_add_triple(&kg_req("g", Some("s"), Some(""), Some("o"))).is_err());
    }

    /// 空 object 拒绝
    #[test]
    fn empty_object_rejected() {
        let exec = make_executor();
        assert!(exec.execute_kg_add_triple(&kg_req("g", Some("s"), Some("p"), None)).is_err());
        assert!(exec.execute_kg_add_triple(&kg_req("g", Some("s"), Some("p"), Some(""))).is_err());
    }
}
