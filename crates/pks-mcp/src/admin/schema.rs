//! Admin API：ER 图数据源（plan31 2.3）。
//!
//! GET /api/schema/relations —— 实体关系全图（节点 = 表 + 字段摘要，
//! 边 = relation_graph 邻接表出边）。数据源是 PksDb 实例级
//! entity_graph + relation_graph（同一写锁域注册，无 TOCTOU）。
//!
//! 只读端点；hidden 字段（密码/token 类）在字段摘要中按名保留但
//! 不带属性——schema 本身不是数据泄露面（建表语句本就含字段名）。

use super::ok;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

/// FieldType 的简短展示名（无 Display impl，这里给 ER 图节点用）。
fn field_type_name(ft: &crate::entity::FieldType) -> String {
    use crate::entity::FieldType::*;
    match ft {
        I64 => "i64".into(),
        F64 => "f64".into(),
        String => "string".into(),
        Bool => "bool".into(),
        Bytes => "bytes".into(),
        Json => "json".into(),
        Date => "date".into(),
        Time => "time".into(),
        Timestamp => "timestamp".into(),
        TimestampTz => "timestamptz".into(),
        Decimal { .. } => "decimal".into(),
        Enum { .. } => "enum".into(),
        Array { .. } => "array".into(),
        Struct { .. } => "struct".into(),
        Uuid => "uuid".into(),
        Serial => "serial".into(),
        Vector { dim } => format!("vector({dim})"),
        Interval { .. } => "interval".into(),
    }
}

/// GET /api/schema/relations
pub fn handle_schema_relations(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let db = server.db();

    // 节点：entity_graph 全量 EntityDef → 表名 + 字段摘要
    let mut nodes: Vec<_> = db
        .entity_graph_handle()
        .iter()
        .map(|entry| {
            let def = entry.value();
            let fields: Vec<_> = def
                .fields
                .iter()
                .map(|f| {
                    json!({
                        "name": f.name,
                        "type": field_type_name(&f.field_type),
                        "primary_key": f.primary_key,
                        "indexed": f.indexed,
                    })
                })
                .collect();
            json!({
                "table": def.table_name,
                "fields": fields,
            })
        })
        .collect();
    nodes.sort_by(|a, b| {
        a["table"]
            .as_str()
            .unwrap_or("")
            .cmp(b["table"].as_str().unwrap_or(""))
    });

    // 边：relation_graph 邻接表（source → target 有向；同一对表多键多边）
    let mut edges: Vec<_> = db
        .relation_graph()
        .adjacency
        .read()
        .iter()
        .flat_map(|(source, outs)| {
            outs.iter().map(move |e| {
                json!({
                    "source": source,
                    "target": e.target_table,
                    "source_key": e.source_key,
                    "target_key": e.target_key,
                })
            })
        })
        .collect();
    edges.sort_by(|a, b| {
        let ka = (
            a["source"].as_str().unwrap_or(""),
            a["target"].as_str().unwrap_or(""),
        );
        let kb = (
            b["source"].as_str().unwrap_or(""),
            b["target"].as_str().unwrap_or(""),
        );
        ka.cmp(&kb)
    });

    let data = json!({ "nodes": nodes, "edges": edges });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

#[cfg(test)]
mod schema_handler_tests {
    use super::*;
    use http_body_util::BodyExt;

    fn server() -> McpServer {
        McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
    }

    #[tokio::test]
    async fn schema_relations_returns_envelope() {
        let resp = handle_schema_relations(&server()).expect("schema relations");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b.to_bytes()).unwrap();
        assert!(v["data"].is_object(), "{v}");
    }
}
