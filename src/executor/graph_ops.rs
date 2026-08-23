//! 图操作模块 - 负责图流索引的边操作
//!
//! 职责：
//! 1. 添加边（关系）
//! 2. 查询边（关系）
//!
//! 设计思想：
//! - 图是关系的集合，边是关系的载体
//! - 使用 GraphStreamIndex 存储图结构

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::graph_stream::{GraphStreamIndex, HourglassConfig};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 添加边（关系）
    pub fn execute_graph_add_edge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析参数
        let from = req
            .data
            .get("from")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .or_else(|| {
                req.data
                    .get("from")
                    .and_then(|v| v.as_i64())
                    .map(|n| n.to_string())
            })
            .ok_or_else(|| PksError::ValidationError("from must not be empty".into()))?;

        let to = req
            .data
            .get("to")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .or_else(|| {
                req.data
                    .get("to")
                    .and_then(|v| v.as_i64())
                    .map(|n| n.to_string())
            })
            .ok_or_else(|| PksError::ValidationError("to must not be empty".into()))?;

        // BUG-24-003 FIX: 检查空字符串
        if from.is_empty() {
            return Err(PksError::ValidationError("from must not be an empty string".into()));
        }
        if to.is_empty() {
            return Err(PksError::ValidationError("to must not be an empty string".into()));
        }

        let weight = req
            .data
            .get("weight")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);

        // BUG-24-002 FIX: 使用 is_sign_negative() 捕获负零和负数
        if weight.is_sign_negative() {
            return Err(PksError::ValidationError("weight must not be negative".into()));
        }
        // BUG-24-004 FIX: 先检查 NaN 和 INFINITY，避免后续计算问题
        if weight.is_nan() {
            return Err(PksError::ValidationError("weight must not be NaN".into()));
        }
        if weight.is_infinite() {
            return Err(PksError::ValidationError("weight must not be infinite".into()));
        }
        // B24: 检查溢出，weight * 1000.0 不能超过 u64 范围
        let weight_scaled = weight * 1000.0;
        if weight_scaled > u64::MAX as f64 {
            return Err(PksError::ValidationError(format!(
                "weight {} is outside the representable range",
                weight
            )));
        }
        let weight_u64 = weight_scaled.round() as u64; // 保留3位小数精度

        // 2. 写入图索引
        let mut indexes = self
            .graph_indexes()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to get graph index: {}", e)))?;

        let index = indexes
            .entry(req.table.clone())
            .or_insert_with(|| GraphStreamIndex::new(HourglassConfig::default()));

        index.add_edge(&from, &to, weight_u64);

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("from".into(), json!(from)),
                ("to".into(), json!(to)),
                ("weight".into(), json!(weight)),
            ])],
            total: Some(1),
            operation: "GraphAddEdge".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 查询边（关系）
    pub fn execute_graph_query_edge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析参数
        let from = req
            .data
            .get("from")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .or_else(|| {
                req.data
                    .get("from")
                    .and_then(|v| v.as_i64())
                    .map(|n| n.to_string())
            });

        let to = req
            .data
            .get("to")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .or_else(|| {
                req.data
                    .get("to")
                    .and_then(|v| v.as_i64())
                    .map(|n| n.to_string())
            });

        // 2. 查询图索引
        let indexes = self
            .graph_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to get graph index: {}", e)))?;

        let index = match indexes.get(&req.table) {
            Some(i) => i,
            None => {
                return Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "GraphQueryEdge".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                });
            }
        };

        // 3. 执行查询
        let mut data = Vec::new();
        if let (Some(f), Some(t)) = (&from, &to) {
            let result = index.query_edge(f, t);
            let mut row = HashMap::new();
            row.insert("from".into(), json!(result.src));
            row.insert("to".into(), json!(result.dst));
            row.insert("estimated_weight".into(), json!(result.estimated_weight));
            row.insert("is_heavy".into(), json!(result.is_heavy));
            data.push(row);
        }

        // 4. 构建响应
        let total = data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "GraphQueryEdge".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}
