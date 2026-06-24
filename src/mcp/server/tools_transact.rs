/// DSQP 事务与 Legacy 兼容模块
///
/// 本模块包含：
/// - apply_transact_fields：填充 transact(saga/pipeline) 的步骤、补偿、错误策略
/// - build_request_legacy：旧版格式直接使用底层 operation 字段构建请求
///
/// legacy 操作解析复用 tools_translate::parse_legacy_operation。
use crate::protocol::{DsqpOperation, DsqpRequest, Pagination};
use serde_json::{json, Value};
use std::collections::HashMap;

use super::tools_translate::parse_legacy_operation;

impl super::McpServer {
    /// 填充 transact(saga/pipeline) 的步骤、补偿、错误策略
    pub(super) fn apply_transact_fields(
        &self,
        req: &mut DsqpRequest,
        args: &Value,
    ) -> Result<(), String> {
        match req.operation {
            DsqpOperation::Saga => {
                let steps_arr = args
                    .get("steps")
                    .and_then(|v| v.as_array())
                    .ok_or("transact(saga) requires 'steps' array")?;

                let default_table = steps_arr
                    .first()
                    .and_then(|s| s.get("table"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&req.table);
                if req.table.is_empty() {
                    req.table = default_table.to_string();
                }

                let saga_steps: Vec<crate::storage::saga::SagaStep> = steps_arr
                    .iter()
                    .map(|s| {
                        let step_name = s
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        // B54: filters/data 反序列化失败必须拒绝请求，避免静默全表操作
                        let filters: HashMap<String, Value> = match s.get("filters") {
                            Some(v) => serde_json::from_value(v.clone())
                                .map_err(|e| format!("step '{}' filters 反序列化失败: {}", step_name, e))?,
                            None => HashMap::new(),
                        };
                        let data: HashMap<String, Value> = match s.get("data") {
                            Some(v) => serde_json::from_value(v.clone())
                                .map_err(|e| format!("step '{}' data 反序列化失败: {}", step_name, e))?,
                            None => HashMap::new(),
                        };
                        Ok(crate::storage::saga::SagaStep {
                            name: step_name.to_string(),
                            operation: s
                                .get("operation")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            table: s
                                .get("table")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            filters,
                            data,
                            vector: s.get("vector").and_then(|v| v.as_array()).map(|a| {
                                // B55: 过滤非有限值（inf/NaN）
                                a.iter()
                                    .filter_map(|v| v.as_f64())
                                    .filter(|f| f.is_finite())
                                    .map(|f| f as f32)
                                    .collect()
                            }),
                            query_text: s
                                .get("query_text")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string()),
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;

                // 补偿操作
                if let Some(comps) = args.get("compensations").and_then(|v| v.as_object()) {
                    for (k, v) in comps {
                        // B54: compensations 反序列化失败记录告警，不再静默跳过
                        match serde_json::from_value::<crate::storage::saga::SagaStep>(v.clone()) {
                            Ok(step) => {
                                req.compensations.insert(k.clone(), step);
                            }
                            Err(e) => {
                                tracing::warn!(
                                    key = %k,
                                    error = %e,
                                    "B54: compensation 反序列化失败，该补偿步骤被跳过"
                                );
                            }
                        }
                    }
                }

                req.steps = saga_steps;
            }
            DsqpOperation::Pipeline => {
                let steps_arr = args
                    .get("steps")
                    .and_then(|v| v.as_array())
                    .ok_or("transact(pipeline) requires 'steps' array")?;

                let default_table = steps_arr
                    .first()
                    .and_then(|s| s.get("table"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(&req.table);
                if req.table.is_empty() {
                    req.table = default_table.to_string();
                }

                let pipe_steps: Vec<crate::storage::pipeline::PipelineStep> = steps_arr
                    .iter()
                    .map(|s| {
                        let step_name = s
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        // B54: filters/data 反序列化失败必须拒绝请求
                        let filters: HashMap<String, Value> = match s.get("filters") {
                            Some(v) => serde_json::from_value(v.clone())
                                .map_err(|e| format!("step '{}' filters 反序列化失败: {}", step_name, e))?,
                            None => HashMap::new(),
                        };
                        let data: HashMap<String, Value> = match s.get("data") {
                            Some(v) => serde_json::from_value(v.clone())
                                .map_err(|e| format!("step '{}' data 反序列化失败: {}", step_name, e))?,
                            None => HashMap::new(),
                        };
                        Ok(crate::storage::pipeline::PipelineStep {
                            name: step_name.to_string(),
                            operation: s
                                .get("operation")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            table: s
                                .get("table")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            filters,
                            data,
                            when: s
                                .get("when")
                                .and_then(|v| serde_json::from_value(v.clone()).ok()),
                            retry: None,
                            repeat: None,
                            vector: None,
                            query_text: None,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;

                req.pipeline_steps = pipe_steps;
                req.error_policy = args
                    .get("error_policy")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
            }
            _ => {}
        }
        Ok(())
    }

    // ════════════════════════════════════════════════════════════════════
    //  Legacy 向后兼容
    // ════════════════════════════════════════════════════════════════════

    /// 旧版格式：直接使用 operation 字段（如 "select", "vector_search"）
    pub(super) fn build_request_legacy(&self, args: &Value) -> Result<DsqpRequest, String> {
        let op_str = args
            .get("operation")
            .and_then(|v| v.as_str())
            .ok_or("missing operation")?;
        let operation = parse_legacy_operation(op_str)?;

        let table = args
            .get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let data = args.get("data").cloned().unwrap_or(json!({}));
        // B54: legacy filters 反序列化失败必须拒绝请求
        let filters: HashMap<String, Value> = match args.get("filters") {
            Some(v) => serde_json::from_value(v.clone())
                .map_err(|e| format!("filters 反序列化失败: {}", e))?,
            None => HashMap::new(),
        };
        let fields: HashMap<String, Vec<String>> = args
            .get("fields")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        let mut req = DsqpRequest {
            operation,
            table,
            data,
            filters,
            fields,
            ..Default::default()
        };

        // B53: top_k 上界限制
        if let Some(v) = args.get("top_k").and_then(|v| v.as_u64()) {
            req.top_k = Some((v as usize).min(10000));
        }
        if let Some(v) = args.get("query_text").and_then(|v| v.as_str()) {
            req.query_text = Some(v.to_string());
        }
        if let Some(vec) = args.get("vector").and_then(|v| v.as_array()) {
            // B55: 过滤非有限值（inf/NaN）
            req.vector = Some(
                vec.iter()
                    .filter_map(|v| v.as_f64())
                    .filter(|f| f.is_finite())
                    .map(|f| f as f32)
                    .collect(),
            );
        }
        if let Some(limit) = args.get("limit").and_then(|v| v.as_u64()) {
            let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            // B53: limit 上界限制（与 v2 路径 page_size.min(1000) 一致）
            req.pagination = Some(Pagination {
                limit: limit.min(1000),
                offset,
            });
        }
        // B55: score_threshold 非有限值忽略
        if let Some(v) = args.get("score_threshold").and_then(|v| v.as_f64()) {
            if v.is_finite() {
                req.score_threshold = Some(v as f32);
            }
        }

        Ok(req)
    }
}
