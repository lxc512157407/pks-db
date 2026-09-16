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

#[cfg(test)]
mod dedup_route_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        DsqpExecutor::new(storage)
    }

    fn dedup_req(op: DsqpOperation, query_text: Option<&str>) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: "docs".into(),
            via: HashMap::new(),
            data: json!({}),
            query_text: query_text.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn dedup_check_missing_text_rejected() {
        let e = executor();
        let err = e.execute_dedup_check(&dedup_req(DsqpOperation::DedupCheck, None)).unwrap_err();
        assert!(err.to_string().contains("query_text"), "{err}");
    }

    #[test]
    fn dedup_check_duplicate_detection() {
        let e = executor();
        let text = "one permutation hashing near duplicate detection sample";
        let r1 = e.execute_dedup_check(&dedup_req(DsqpOperation::DedupCheck, Some(text))).unwrap();
        assert_eq!(r1.status, "success");
        let s1 = serde_json::to_string(&r1.data).unwrap();
        assert!(s1.contains("false"), "首查非重复: {s1}");

        // 同文本二查 → duplicate
        let r2 = e.execute_dedup_check(&dedup_req(DsqpOperation::DedupCheck, Some(text))).unwrap();
        let s2 = serde_json::to_string(&r2.data).unwrap();
        assert!(s2.contains("true"), "重复文本检出: {s2}");
    }

    #[test]
    fn dedup_find_on_indexed_table() {
        let e = executor();
        let text = "vector database indexing for similarity search";
        let _ = e.execute_dedup_check(&dedup_req(DsqpOperation::DedupCheck, Some(text))).unwrap();
        let r = e.execute_dedup_find(&dedup_req(DsqpOperation::DedupFind, Some(text))).unwrap();
        assert_eq!(r.status, "success");
        let s = serde_json::to_string(&r.data).unwrap();
        assert!(s.contains("count"), "{s}");
    }

    #[test]
    fn dedup_find_on_unknown_table_returns_zero() {
        let e = executor();
        let mut r = dedup_req(DsqpOperation::DedupFind, Some("any"));
        r.table = "never_indexed".into();
        let resp = e.execute_dedup_find(&r).unwrap();
        assert_eq!(resp.total, Some(0), "无索引表 count=0");
    }
}
