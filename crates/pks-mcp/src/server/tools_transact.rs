/// DSQP 事务与 Legacy 兼容模块
///
/// 本模块包含：
/// - apply_transact_fields：填充 transact(saga/pipeline) 的步骤、补偿、错误策略
/// - build_request_legacy：旧版格式直接使用底层 operation 字段构建请求
///
/// legacy 操作解析复用 tools_translate::parse_legacy_operation。
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

use super::tools_translate::parse_legacy_operation;

impl super::McpServer {
    /// 🔴-2 修复（batch 12 审计）：saga/pipeline steps 数量上限。
    ///
    /// 恶意请求可注入数十万步骤导致 OOM（每个 step 含 filters/data/vector 等）。
    /// 超过上限直接拒绝，保护服务端内存。
    const MAX_TRANSACT_STEPS: usize = 10_000;

    /// 填充 transact(saga/pipeline) 的步骤、补偿、错误策略
    pub fn apply_transact_fields(&self, req: &mut DsqpRequest, args: &Value) -> Result<(), String> {
        match req.operation {
            DsqpOperation::Saga => {
                let steps_arr = args
                    .get("steps")
                    .and_then(|v| v.as_array())
                    .ok_or("transact(saga) requires 'steps' array")?;

                if steps_arr.len() > Self::MAX_TRANSACT_STEPS {
                    return Err(format!(
                        "transact(saga) steps count {} exceeds limit {} (OOM guard)",
                        steps_arr.len(),
                        Self::MAX_TRANSACT_STEPS
                    ));
                }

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
                        let step_name = s.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        // B54: filters/data 反序列化失败必须拒绝请求，避免静默全表操作
                        let filters: HashMap<String, Value> = match s.get("filters") {
                            Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                                format!(
                                    "step '{}' filters deserialization failed: {}",
                                    step_name, e
                                )
                            })?,
                            None => HashMap::new(),
                        };
                        let data: HashMap<String, Value> = match s.get("data") {
                            Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                                format!("step '{}' data deserialization failed: {}", step_name, e)
                            })?,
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
                                    "B54: compensation deserialization failed, skipping this step"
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

                if steps_arr.len() > Self::MAX_TRANSACT_STEPS {
                    return Err(format!(
                        "transact(pipeline) steps count {} exceeds limit {} (OOM guard)",
                        steps_arr.len(),
                        Self::MAX_TRANSACT_STEPS
                    ));
                }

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
                        let step_name = s.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        // B54: filters/data 反序列化失败必须拒绝请求
                        let filters: HashMap<String, Value> = match s.get("filters") {
                            Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                                format!(
                                    "step '{}' filters deserialization failed: {}",
                                    step_name, e
                                )
                            })?,
                            None => HashMap::new(),
                        };
                        let data: HashMap<String, Value> = match s.get("data") {
                            Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                                format!("step '{}' data deserialization failed: {}", step_name, e)
                            })?,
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
    pub fn build_request_legacy(&self, args: &Value) -> Result<DsqpRequest, String> {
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
                .map_err(|e| format!("filters deserialization failed: {}", e))?,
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
        // v1.6 S4：legacy limit/offset 收参物理删除（与 v2 路径 apply_pagination
        // 同一口径——拍板 #2 无过渡窗，ADR-010 分页唯一口径 page/page_size）
        if args.get("limit").is_some() || args.get("offset").is_some() {
            return Err(
                "invalid_request: legacy pagination parameters 'limit'/'offset' were removed \
                 in DSQP v1.6; use 'page' (1-based) and 'page_size' instead"
                    .to_string(),
            );
        }
        // B55: score_threshold 非有限值忽略
        if let Some(v) = args.get("score_threshold").and_then(|v| v.as_f64())
            && v.is_finite()
        {
            req.score_threshold = Some(v as f32);
        }

        // plan35：协议版本声明透传（spec §10.3.3）——legacy 面（非 v2 白名单
        // 操作）同样可协商版本；漏透传 = 版本声明在 legacy 路径静默丢失
        //（plan37 ① response_format 断链同款模式）。
        if let Some(v) = args.get("protocol_version").and_then(|v| v.as_str()) {
            req.protocol_version = Some(v.to_string());
        }

        Ok(req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::PksDb;
    use crate::mcp::McpServer;
    use serde_json::json;

    /// 🔴-2 回归测试：saga steps 超过上限应被拒绝。
    #[test]
    fn saga_steps_over_limit_rejected() {
        let db = PksDb::open_memory().unwrap();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            ..Default::default()
        };
        let mut steps = Vec::new();
        for i in 0..(McpServer::MAX_TRANSACT_STEPS + 1) {
            steps.push(json!({
                "name": format!("step{}", i),
                "operation": "insert",
                "table": "t",
                "filters": {},
                "data": {}
            }));
        }
        let args = json!({ "steps": steps });
        let result = server.apply_transact_fields(&mut req, &args);
        assert!(result.is_err(), "saga steps 超过上限应被拒绝");
        let err = result.unwrap_err();
        assert!(
            err.to_lowercase().contains("exceeds limit"),
            "错误消息应包含 exceeds limit：{}",
            err
        );
    }

    /// 🔴-2 回归测试：pipeline steps 超过上限应被拒绝。
    #[test]
    fn pipeline_steps_over_limit_rejected() {
        let db = PksDb::open_memory().unwrap();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Pipeline,
            ..Default::default()
        };
        let mut steps = Vec::new();
        for i in 0..(McpServer::MAX_TRANSACT_STEPS + 1) {
            steps.push(json!({
                "name": format!("step{}", i),
                "operation": "insert",
                "table": "t",
                "filters": {},
                "data": {}
            }));
        }
        let args = json!({ "steps": steps });
        let result = server.apply_transact_fields(&mut req, &args);
        assert!(result.is_err(), "pipeline steps 超过上限应被拒绝");
        let err = result.unwrap_err();
        assert!(
            err.to_lowercase().contains("exceeds limit"),
            "错误消息应包含 exceeds limit：{}",
            err
        );
    }

    /// 🔴-2 回归测试：正常数量 steps 应正常接受。
    #[test]
    fn normal_steps_count_accepted() {
        let db = PksDb::open_memory().unwrap();
        let server = McpServer::new(db);
        let mut req = DsqpRequest {
            operation: DsqpOperation::Saga,
            ..Default::default()
        };
        let steps = vec![
            json!({ "name": "step1", "operation": "insert", "table": "t", "filters": {}, "data": {} }),
            json!({ "name": "step2", "operation": "insert", "table": "t", "filters": {}, "data": {} }),
        ];
        let args = json!({ "steps": steps });
        let result = server.apply_transact_fields(&mut req, &args);
        assert!(
            result.is_ok(),
            "正常 steps 数量应被接受：{}",
            result.unwrap_err()
        );
    }
}
