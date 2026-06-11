/// MCP Tool 实现：将 MCP arguments 转为 DsqpRequest 并执行

use crate::entity::EntityDef;
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{json, Value};
use std::collections::HashMap;

impl super::McpServer {
    /// dsqp_execute：通用 DSQP 操作
    pub fn call_dsqp(&self, args: &Value) -> Result<String, String> {
        let req = self.args_to_dsqp_request(args)?;
        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&resp).unwrap())
    }

    /// create_table：创建表
    pub fn call_create_table(&self, args: &Value) -> Result<String, String> {
        let table_name = args.get("table_name")
            .and_then(|v| v.as_str())
            .ok_or("missing table_name")?;

        let fields_arr = args.get("fields")
            .and_then(|v| v.as_array())
            .ok_or("missing fields array")?;

        let mut fields = Vec::new();
        for f in fields_arr {
            let name = f.get("name").and_then(|v| v.as_str()).ok_or("field missing name")?;
            let ft_str = f.get("field_type").and_then(|v| v.as_str()).ok_or("field missing field_type")?;
            let field_type = match ft_str.to_lowercase().as_str() {
                "i64" | "int64" | "int" => crate::entity::FieldType::I64,
                "f64" | "float64" | "float" => crate::entity::FieldType::F64,
                "string" | "str" => crate::entity::FieldType::String,
                "bool" | "boolean" => crate::entity::FieldType::Bool,
                "bytes" | "binary" => crate::entity::FieldType::Bytes,
                _ => return Err(format!("unknown field_type: {}", ft_str)),
            };
            fields.push(crate::entity::FieldDef {
                name: name.to_string(),
                field_type,
                primary_key: f.get("primary_key").and_then(|v| v.as_bool()).unwrap_or(false),
                nullable: f.get("nullable").and_then(|v| v.as_bool()).unwrap_or(false),
                indexed: f.get("indexed").and_then(|v| v.as_bool()).unwrap_or(false),
                zone_map: f.get("zone_map").and_then(|v| v.as_bool()).unwrap_or(false),
                ..Default::default()
            });
        }

        let entity = EntityDef {
            table_name: table_name.to_string(),
            fields,
            ..Default::default()
        };

        self.db.create_table(entity).map_err(|e| e.to_string())?;
        Ok(json!({
            "status": "ok",
            "table": table_name,
            "fields": fields_arr.len()
        }).to_string())
    }

    /// list_tables：列出所有表
    pub fn call_list_tables(&self) -> Result<String, String> {
        let tables = self.db.list_tables();
        Ok(json!({ "tables": tables }).to_string())
    }

    /// run_workflow：执行 Saga 或 Pipeline 工作流
    pub fn call_run_workflow(&self, args: &Value) -> Result<String, String> {
        let mode = args.get("mode")
            .and_then(|v| v.as_str())
            .ok_or("missing mode (saga|pipeline)")?;

        let steps = args.get("steps")
            .and_then(|v| v.as_array())
            .ok_or("missing steps array")?;

        let table = steps.first()
            .and_then(|s| s.get("table"))
            .and_then(|v| v.as_str())
            .unwrap_or("default");

        let mut req = DsqpRequest {
            table: table.to_string(),
            ..Default::default()
        };

        match mode {
            "saga" => self.build_saga_request(&mut req, args, steps)?,
            "pipeline" => self.build_pipeline_request(&mut req, args, steps)?,
            _ => return Err(format!("unknown workflow mode: {}", mode)),
        }

        let resp = self.db.execute(&req).map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&resp).unwrap())
    }

    /// 构造 Saga 请求
    fn build_saga_request(
        &self,
        req: &mut DsqpRequest,
        args: &Value,
        steps: &[Value],
    ) -> Result<(), String> {
        req.operation = DsqpOperation::Saga;
        let saga_steps: Vec<crate::storage::saga::SagaStep> = steps.iter().map(|s| {
            crate::storage::saga::SagaStep {
                name: s.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                operation: s.get("operation").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                table: s.get("table").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                filters: s.get("filters").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                data: s.get("data").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                vector: s.get("vector").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect()),
                query_text: s.get("query_text").and_then(|v| v.as_str()).map(|s| s.to_string()),
            }
        }).collect();

        // 解析补偿操作
        if let Some(comps) = args.get("compensations").and_then(|v| v.as_object()) {
            let mut compensations = HashMap::new();
            for (k, v) in comps {
                if let Ok(step) = serde_json::from_value::<crate::storage::saga::SagaStep>(v.clone()) {
                    compensations.insert(k.clone(), step);
                }
            }
            req.compensations = compensations;
        }

        req.steps = saga_steps;
        Ok(())
    }

    /// 构造 Pipeline 请求
    fn build_pipeline_request(
        &self,
        req: &mut DsqpRequest,
        args: &Value,
        steps: &[Value],
    ) -> Result<(), String> {
        req.operation = DsqpOperation::Pipeline;
        let pipe_steps: Vec<crate::storage::pipeline::PipelineStep> = steps.iter().map(|s| {
            crate::storage::pipeline::PipelineStep {
                name: s.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                operation: s.get("operation").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                table: s.get("table").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                filters: s.get("filters").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                data: s.get("data").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default(),
                when: s.get("when").and_then(|v| v.as_str()).map(|s| s.to_string()),
                retry: None,
                repeat: None,
                vector: None,
                query_text: None,
            }
        }).collect();

        req.pipeline_steps = pipe_steps;
        req.error_policy = args.get("error_policy").and_then(|v| v.as_str()).map(|s| s.to_string());
        Ok(())
    }

    /// get_stats：获取数据库统计信息
    pub fn call_get_stats(&self) -> Result<String, String> {
        let cache = self.db.cache_stats();
        let tables = self.db.list_tables();
        Ok(json!({
            "tables": tables,
            "table_count": tables.len(),
            "cache": {
                "entries": cache.entries,
                "total_hits": cache.total_hits
            }
        }).to_string())
    }

    /// 将 MCP arguments 转为 DsqpRequest
    pub fn args_to_dsqp_request(&self, args: &Value) -> Result<DsqpRequest, String> {
        let op_str = args.get("operation")
            .and_then(|v| v.as_str())
            .ok_or("missing operation")?;

        let operation = parse_operation(op_str)?;

        let table = args.get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let data = args.get("data").cloned().unwrap_or(json!({}));
        let filters: HashMap<String, Value> = args.get("filters")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let fields: HashMap<String, Vec<String>> = args.get("fields")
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

        // 可选字段
        if let Some(top_k) = args.get("top_k").and_then(|v| v.as_u64()) {
            req.top_k = Some(top_k as usize);
        }
        if let Some(qt) = args.get("query_text").and_then(|v| v.as_str()) {
            req.query_text = Some(qt.to_string());
        }
        if let Some(vec) = args.get("vector").and_then(|v| v.as_array()) {
            req.vector = Some(vec.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect());
        }
        if let Some(limit) = args.get("limit").and_then(|v| v.as_u64()) {
            req.pagination = Some(crate::protocol::Pagination { limit, offset: 0 });
        }
        if let Some(offset) = args.get("offset").and_then(|v| v.as_u64()) {
            if let Some(ref mut pag) = req.pagination {
                pag.offset = offset;
            }
        }
        if let Some(threshold) = args.get("score_threshold").and_then(|v| v.as_f64()) {
            req.score_threshold = Some(threshold as f32);
        }

        Ok(req)
    }
}

/// 解析操作类型字符串为 DsqpOperation 枚举
fn parse_operation(op_str: &str) -> Result<DsqpOperation, String> {
    match op_str.to_lowercase().as_str() {
        "select" => Ok(DsqpOperation::Select),
        "insert" => Ok(DsqpOperation::Insert),
        "upsert" => Ok(DsqpOperation::Upsert),
        "update" => Ok(DsqpOperation::Update),
        "delete" => Ok(DsqpOperation::Delete),
        "aggregate" => Ok(DsqpOperation::Aggregate),
        "vector_search" | "vectorsearch" => Ok(DsqpOperation::VectorSearch),
        "text_search" | "textsearch" => Ok(DsqpOperation::TextSearch),
        "hybrid_search" | "hybridsearch" => Ok(DsqpOperation::HybridSearch),
        "observe" => Ok(DsqpOperation::Observe),
        "subscribe" => Ok(DsqpOperation::Subscribe),
        "remember" => Ok(DsqpOperation::Remember),
        "recall" => Ok(DsqpOperation::Recall),
        "saga" => Ok(DsqpOperation::Saga),
        "pipeline" => Ok(DsqpOperation::Pipeline),
        "dedup_check" => Ok(DsqpOperation::DedupCheck),
        "dedup_find" => Ok(DsqpOperation::DedupFind),
        "graph_add_edge" => Ok(DsqpOperation::GraphAddEdge),
        "graph_query_edge" => Ok(DsqpOperation::GraphQueryEdge),
        "graph_query_degree" => Ok(DsqpOperation::GraphQueryDegree),
        "graph_top_nodes" => Ok(DsqpOperation::GraphTopNodes),
        "kg_add_triple" => Ok(DsqpOperation::KgAddTriple),
        "kg_query" => Ok(DsqpOperation::KgQuery),
        "kg_path_query" => Ok(DsqpOperation::KgPathQuery),
        "kg_stats" => Ok(DsqpOperation::KgStats),
        "columnar_create" => Ok(DsqpOperation::ColumnarCreate),
        "columnar_insert" => Ok(DsqpOperation::ColumnarInsert),
        "columnar_scan" => Ok(DsqpOperation::ColumnarScan),
        "columnar_aggregate" => Ok(DsqpOperation::ColumnarAggregate),
        "columnar_filter" => Ok(DsqpOperation::ColumnarFilter),
        _ => Err(format!("unknown operation: {}", op_str)),
    }
}
