//! MCP 资源与提示模板构建器
//!
//! 从 handlers.rs 拆分，集中管理 pks://info / pks://schema 资源内容
//! 及 prompts/get 模板生成逻辑。

use serde_json::{json, Value};

impl super::McpServer {
    /// 构建 pks://info 资源内容
    pub(super) fn resource_info(&self) -> Value {
        // MCP2 修复：操作清单与计数全部从 DsqpOperation 派生，避免硬编码不同步
        let all_ops = crate::protocol::DsqpOperation::all_operation_names();
        let all_ops_json: Vec<Value> = all_ops.iter().map(|s| serde_json::json!(s)).collect();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "dsqp_version": "1.5",
            "dsqp_operations": all_ops_json,
            "internal_operations_count": all_ops.len(),
            "storage_engines": ["bitcask", "pax", "columnar"],
            "features": [
                "BM25 全文检索", "HNSW 向量搜索", "混合检索 (RRF)",
                "Agent Memory", "Saga 事务", "Pipeline 工作流",
                "KG 知识图谱", "Graph Stream", "Zone Map + Aeris Filter",
                "WAL Group Commit", "SM4-GCM 信创加密"
            ]
        })
    }

    /// 构建 pks://schema 资源内容（包含完整表结构元信息）
    pub(super) fn resource_schema(&self) -> Value {
        let tables = crate::entity::list_entities();
        let schemas: Vec<Value> = tables
            .iter()
            .map(|t| {
                if let Some(entity) = crate::entity::get_entity(t) {
                    let fields: Vec<Value> = entity
                        .fields
                        .iter()
                        .map(|f| {
                            json!({
                                "name": f.name,
                                "type": f.field_type,
                                "primary_key": f.primary_key,
                                "nullable": f.nullable,
                                "indexed": f.indexed,
                                "zone_map": f.zone_map,
                                "sensitive": f.sensitive,
                                "hidden": f.hidden
                            })
                        })
                        .collect();
                    json!({
                        "table": t,
                        "fields": fields,
                        "primary_key": entity.primary_key().map(|pk| pk.name.clone()),
                    })
                } else {
                    json!({ "table": t, "fields": [], "status": "no_schema" })
                }
            })
            .collect();
        json!({ "tables": schemas })
    }

    /// search_similar 提示模板
    pub(super) fn prompt_search_similar(&self, args: &Value) -> Vec<Value> {
        let table = args
            .get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        vec![json!({
            "role": "user",
            "content": {
                "type": "text",
                "text": format!(
                    "请在表 {} 中搜索与 \"{}\" 最相关的结果，同时使用向量搜索和全文检索，返回 top-10。",
                    table, query
                )
            }
        })]
    }

    /// insert_and_remember 提示模板
    pub(super) fn prompt_insert_and_remember(&self, args: &Value) -> Vec<Value> {
        let table = args
            .get("table")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        vec![json!({
            "role": "user",
            "content": {
                "type": "text",
                "text": format!("请将数据插入表 {}，并同步存入 Agent 记忆以便后续回忆。", table)
            }
        })]
    }
}
