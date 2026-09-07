//! 图操作、ALT-Index 模块
//!
//! 职责：
//! 1. GraphQueryDegree/GraphTopNodes：图流扩展操作
//! 2. AltIndexBuild/Lookup/Stats：替代索引

use super::super::DsqpExecutor;
#[cfg(any(feature = "graph", feature = "learned-index"))]
use crate::error::{PksError, PksResult};
#[cfg(any(feature = "graph", feature = "learned-index"))]
use crate::protocol::{DsqpRequest, DsqpResponse};
#[cfg(feature = "learned-index")]
use crate::protocol::DsqpErrorCode;
#[cfg(feature = "learned-index")]
use crate::storage::alt_index::AltIndexConfig;
#[cfg(feature = "graph")]
use crate::storage::graph_stream as gs;
#[cfg(any(feature = "graph", feature = "learned-index"))]
use serde_json::json;
#[cfg(any(feature = "graph", feature = "learned-index"))]
use std::collections::HashMap;

impl DsqpExecutor {
    /// 图节点度数查询
    #[cfg(feature = "graph")]
    pub fn execute_graph_query_degree(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let node = req
            .node
            .as_deref()
            .or_else(|| req.data.get("node").and_then(|v| v.as_str()))
            .ok_or_else(|| PksError::ValidationError("graph_query_degree requires node".into()))?;

        let indexes = self
            .graph_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire graph-index lock: {}", e)))?;
        if let Some(index) = indexes.get(&req.table) {
            let result = index.query_degree(node);
            let resp = gs::build_degree_query_response(&req.table, &result);
            let map: HashMap<String, serde_json::Value> =
                serde_json::from_value(resp).unwrap_or_else(|_| HashMap::new());
            // B70: 使用 DsqpResponse::ok 消除手写字面量
            Ok(DsqpResponse::ok(
                "graph_query_degree",
                &req.table,
                vec![map],
                Some(1),
            ))
        } else {
            // spec §3.3 零报错策略：图索引按需创建（add_edge 首写时建），查询
            // 未建图的表/节点 = 空关系，返回 degree 0 而非 ENGINE_ERROR。
            Ok(DsqpResponse::ok(
                "graph_query_degree",
                &req.table,
                vec![HashMap::from([
                    ("node".to_string(), json!(req.node.clone().unwrap_or_default())),
                    ("degree".to_string(), json!(0)),
                    ("exists".to_string(), json!(false)),
                ])],
                Some(1),
            ))
        }
    }

    /// Top-K 节点查询
    #[cfg(feature = "graph")]
    pub fn execute_graph_top_nodes(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let top_k = req.top_k.unwrap_or(10);
        let indexes = self
            .graph_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire graph-index lock: {}", e)))?;
        if let Some(index) = indexes.get(&req.table) {
            let results = index.top_nodes(top_k);
            let maps: Vec<HashMap<String, serde_json::Value>> = results
                .iter()
                .map(|r| {
                    let resp = gs::build_degree_query_response(&req.table, r);
                    serde_json::from_value(resp).unwrap_or_default()
                })
                .collect();
            let total = maps.len() as u64;
            Ok(DsqpResponse {
                status: "success".into(),
                data: maps,
                total: Some(total),
                operation: "graph_top_nodes".into(),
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
                operation: "graph_top_nodes".into(),
                table: req.table.clone(),
                error: Some("graph stream index not found".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }

    /// ALT-Index 构建
    #[cfg(feature = "learned-index")]
    pub fn execute_alt_index_build(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let max_error = req
            .data
            .get("max_error")
            .and_then(|v| v.as_u64())
            .unwrap_or(8) as usize;

        let config = AltIndexConfig {
            max_error,
            use_art_fallback: true,
        };

        let mut indexes = self
            .alt_indexes()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire ALT-index lock: {}", e)))?;
        let idx = indexes.get_or_create(&req.table, config);

        // 🟡-18.15: 非法条目不再静默丢弃——统计 dropped 数写进响应，调用方可感知数据丢失
        let mut dropped: u64 = 0;
        if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
            const MAX_ENTRIES: usize = 100_000;
            if entries.len() > MAX_ENTRIES {
                return Ok(DsqpResponse {
                    status: "error".into(),
                    error: Some(format!(
                        "entries count {} exceeds limit {}",
                        entries.len(),
                        MAX_ENTRIES
                    )),
                    error_code: Some(DsqpErrorCode::BatchLimitExceeded),
                    ..Default::default()
                });
            }
            for entry in entries {
                if let Some(map) = entry.as_object() {
                    let k = map.get("key").and_then(|v| v.as_i64());
                    let v = map.get("value").and_then(|v| v.as_u64());
                    if let (Some(k), Some(v)) = (k, v) {
                        idx.insert(k, v as usize);
                    } else {
                        dropped += 1;
                    }
                } else {
                    dropped += 1;
                }
            }

            if dropped > 0 {
                tracing::warn!(
                    table = %req.table,
                    dropped,
                    "alt_index_build: some entries dropped due to key/value type mismatch"
                );
            }
        }

        if let (Some(k), Some(v)) = (req.key, req.value) {
            idx.insert(k, v);
        }

        idx.build();

        let stats = idx.stats();
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("segments".into(), json!(stats.num_segments)),
                ("keys".into(), json!(stats.num_keys)),
                ("dropped".into(), json!(dropped)),
            ])],
            total: Some(1),
            operation: "alt_index_build".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// ALT-Index 查询
    #[cfg(feature = "learned-index")]
    pub fn execute_alt_index_lookup(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let key = req
            .key
            .ok_or_else(|| PksError::ValidationError("the key field must not be empty".into()))?;

        // NOTE: lookup() 需要 &mut self（内部可能触发 build() + 更新统计），
        // 因此必须使用 write() 锁。若未来拆分纯只读查询路径，可改用 read()。
        let mut indexes = self
            .alt_indexes()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire ALT-index lock: {}", e)))?;
        if let Some(idx) = indexes.get_mut(&req.table) {
            match idx.lookup(key) {
                Some(value) => Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![HashMap::from([
                        ("key".into(), json!(key)),
                        ("value".into(), json!(value)),
                    ])],
                    total: Some(1),
                    operation: "alt_index_lookup".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                }),
                None => Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "alt_index_lookup".into(),
                    table: req.table.clone(),
                    error: Some(format!("key {} not found", key)),
                    error_code: None,
                    ..Default::default()
                }),
            }
        } else {
            Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: Some(0),
                operation: "alt_index_lookup".into(),
                table: req.table.clone(),
                error: Some("ALT-Index not found".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }

    /// ALT-Index 统计
    #[cfg(feature = "learned-index")]
    pub fn execute_alt_index_stats(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let indexes = self
            .alt_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire ALT-index lock: {}", e)))?;
        if let Some(idx) = indexes.get(&req.table) {
            let stats = idx.stats();
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![HashMap::from([
                    ("num_segments".into(), json!(stats.num_segments)),
                    ("num_keys".into(), json!(stats.num_keys)),
                    ("learned_hits".into(), json!(stats.learned_hits)),
                    ("art_hits".into(), json!(stats.art_hits)),
                    (
                        "learned_ratio".into(),
                        json!(format!("{:.2}%", stats.learned_ratio * 100.0)),
                    ),
                ])],
                total: Some(1),
                operation: "alt_index_stats".into(),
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
                operation: "alt_index_stats".into(),
                table: req.table.clone(),
                error: Some("ALT-Index not found".into()),
                error_code: None,
                ..Default::default()
            })
        }
    }
}
