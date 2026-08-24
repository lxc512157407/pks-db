//! 文本去重操作模块
//!
//! 职责：
//! 1. DedupCheck：文本去重检查（插入并检测是否重复）
//! 2. DedupFind：近重复文本查找

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::text_dedup::OphConfig;
use crate::storage::text_dedup::{self as dedup, TextDedupIndex};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 去重检查
    pub fn execute_dedup_check(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req
            .query_text
            .as_deref()
            .or_else(|| req.data.get("content").and_then(|v| v.as_str()))
            .or_else(|| req.data.get("text").and_then(|v| v.as_str()))
            .ok_or_else(|| {
                PksError::ValidationError("dedup_check requires query_text or data.content".into())
            })?;

        let threshold = req.dedup_threshold.unwrap_or(0.8);
        let config = OphConfig {
            threshold,
            ..OphConfig::default()
        };

        let mut indexes = self
            .dedup_indexes()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire dedup-index lock: {}", e)))?;
        let index = indexes
            .entry(req.table.clone())
            .or_insert_with(|| TextDedupIndex::new(config));
        let (doc_id, is_duplicate, duplicate_of) = index.insert(text);

        let result =
            dedup::build_dedup_check_response(&req.table, doc_id, is_duplicate, duplicate_of);
        let map: HashMap<String, serde_json::Value> =
            serde_json::from_value(result).unwrap_or_else(|_| HashMap::new());

        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![map],
            total: Some(1),
            operation: "dedup_check".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 去重查找
    pub fn execute_dedup_find(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let text = req
            .query_text
            .as_deref()
            .or_else(|| req.data.get("content").and_then(|v| v.as_str()))
            .ok_or_else(|| {
                PksError::ValidationError("dedup_find requires query_text or data.content".into())
            })?;

        let threshold = req.dedup_threshold.unwrap_or(0.7);
        let top_k = req.top_k.unwrap_or(10);

        let indexes = self
            .dedup_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to acquire dedup-index lock: {}", e)))?;
        if let Some(index) = indexes.get(&req.table) {
            let results = index.find_near_duplicates(text, threshold, top_k);
            let result = dedup::build_dedup_find_response(&req.table, &results);
            let map: HashMap<String, serde_json::Value> =
                serde_json::from_value(result).unwrap_or_else(|_| HashMap::new());
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![map],
                total: Some(1),
                operation: "dedup_find".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            })
        } else {
            Ok(DsqpResponse {
                status: "success".into(),
                data: vec![HashMap::from([("count".into(), json!(0))])],
                total: Some(0),
                operation: "dedup_find".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            })
        }
    }
}
