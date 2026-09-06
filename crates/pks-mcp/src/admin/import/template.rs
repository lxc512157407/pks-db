use super::BoxRes;
use super::foreign::parse_query_params;
use super::upload::parse_body;
use crate::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use http_body_util::BodyExt;
use hyper::body::Bytes;
use hyper::{Request, StatusCode};
use serde_json::{Value, json};

/// POST /api/mapping/templates/save
///
/// 保存/覆盖一个映射模板。
///
/// 请求体：
/// ```json
/// {
///   "name": "PostgreSQL -> 用户表",
///   "source_type": "PostgreSQL",
///   "target_table": "users",
///   "mappings": [ ... ]   // FieldMapping 数组（结构与 /import/preview 返回一致）
/// }
/// ```
#[cfg(feature = "datafusion-integration")]
pub async fn handle_template_save<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let source_type = body
        .get("source_type")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let target_table = body
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let mappings_val = body.get("mappings");

    if name.is_empty() || target_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("name and target_table are required"),
        ));
    }

    // 从 JSON 反序列化 FieldMapping 列表
    let mappings: Vec<crate::datafusion::FieldMapping> = match mappings_val {
        Some(v) => match serde_json::from_value(v.clone()) {
            Ok(m) => m,
            Err(_) => {
                // 兼容前端传来的 transform 字符串形式（v 与 mappings_val.unwrap() 同值）
                parse_field_mappings_from_json(v)
            }
        },
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("mappings is required"),
            ));
        }
    };

    let template = crate::datafusion::MappingTemplate {
        name: name.into(),
        source_type: source_type.into(),
        target_table: target_table.into(),
        mappings,
        use_count: 0,
        last_used: None,
    };

    if let Err(e) = crate::datafusion::save_template(&server.db, &template) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("save_template: {e}")),
        ));
    }

    Ok(json_response(StatusCode::OK, &ok(json!({ "saved": true }))))
}

/// GET /api/mapping/templates
///
/// 列出全部模板（按 use_count 降序）。
pub async fn handle_template_list<B>(_req: Request<B>, server: &McpServer) -> BoxRes {
    let templates = match crate::datafusion::list_templates(&server.db) {
        Ok(t) => t,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("list_templates: {e}")),
            ));
        }
    };

    let json_templates: Vec<Value> = templates
        .into_iter()
        .map(|t| {
            json!({
                "name": t.name,
                "source_type": t.source_type,
                "target_table": t.target_table,
                "mappings": t.mappings,
                "use_count": t.use_count,
                "last_used": t.last_used,
            })
        })
        .collect();

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "templates": json_templates })),
    ))
}

/// GET /api/mapping/templates/load?name=xxx
///
/// 加载指定名称的模板（查询参数形式，兼容前缀匹配路由）。
pub async fn handle_template_load<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let name = params.get("name").map(|v| v.as_str()).unwrap_or_default();

    if name.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("name query parameter is required"),
        ));
    }

    let template = match crate::datafusion::load_template(&server.db, name) {
        Ok(t) => t,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("load_template: {e}")),
            ));
        }
    };

    match template {
        Some(t) => Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "name": t.name,
                "source_type": t.source_type,
                "target_table": t.target_table,
                "mappings": t.mappings,
                "use_count": t.use_count,
                "last_used": t.last_used,
            })),
        )),
        None => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("template '{name}' not found")),
        )),
    }
}

/// DELETE /api/mapping/templates/delete?name=xxx
///
/// 删除指定名称的模板（查询参数形式）。
pub async fn handle_template_delete<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let name = params.get("name").map(|v| v.as_str()).unwrap_or_default();

    if name.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("name query parameter is required"),
        ));
    }

    match crate::datafusion::delete_template(&server.db, name) {
        Ok(true) => Ok(json_response(
            StatusCode::OK,
            &ok(json!({ "deleted": true })),
        )),
        Ok(false) => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("template '{name}' not found")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("delete_template: {e}")),
        )),
    }
}

/// POST /api/mapping/templates/use?name=<template_name>
///
/// 记录一次模板套用（use_count += 1，last_used = now）。
///
/// 注意：路由注册为固定路径 `/api/mapping/templates/use`（见 http.rs），
/// 模板名通过 `?name=` 查询参数传递（与 load/delete handler 一致）。
/// 原实现从 path 末段取名会恒得到 `"use"`，已修复。
pub async fn handle_template_use<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let name = params.get("name").map(|v| v.as_str()).unwrap_or_default();

    if name.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("name query parameter is required"),
        ));
    }

    if let Err(e) = crate::datafusion::record_template_use(&server.db, &name) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("record_template_use: {e}")),
        ));
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "recorded": true })),
    ))
}

/// 把前端传来的 mappings JSON 解析为 FieldMapping 列表。
///
/// 前端可能把 transform 字段以字符串形式传递（如 `"direct"` / `"parse_int"`），
/// 此函数兼容解析。
fn parse_field_mappings_from_json(val: &Value) -> Vec<crate::datafusion::FieldMapping> {
    use crate::datafusion::TransformRule;
    let arr = match val.as_array() {
        Some(a) => a,
        None => return Vec::new(),
    };

    arr.iter()
        .filter_map(|m| {
            let source_field = m.get("source_field")?.as_str()?.to_string();
            let target_field = m.get("target_field")?.as_str()?.to_string();
            let source_type = m
                .get("source_type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let target_type_str = m
                .get("target_type")
                .and_then(|v| v.as_str())
                .unwrap_or("String");
            let target_type = parse_field_type_str(target_type_str);

            let transform = match m
                .get("transform")
                .and_then(|v| v.as_str())
                .unwrap_or("direct")
            {
                "direct" => TransformRule::Direct,
                "to_string" => TransformRule::ToString,
                "parse_int" => TransformRule::ParseInt,
                "parse_float" => TransformRule::ParseFloat,
                "to_millis" => TransformRule::ToMillis,
                "enum_to_string" => TransformRule::EnumToString,
                "round" => {
                    let d = m
                        .get("round_decimals")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(2) as u8;
                    TransformRule::Round(d)
                }
                "truncate" => {
                    let l = m
                        .get("truncate_len")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(100) as usize;
                    TransformRule::Truncate(l)
                }
                "default" => {
                    let default_val = m.get("default_value").cloned().unwrap_or(Value::Null);
                    TransformRule::Default(default_val)
                }
                _ => TransformRule::Direct,
            };

            let risk = m.get("risk").map(|r| {
                let typ = r.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let detail = r
                    .get("detail")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                match typ {
                    "TypeNarrowing" => crate::datafusion::RiskLevel::TypeNarrowing { detail },
                    "PrecisionLoss" => crate::datafusion::RiskLevel::PrecisionLoss { detail },
                    "LengthTruncation" => {
                        let source_len =
                            r.get("source_len").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                        let target_len =
                            r.get("target_len").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                        crate::datafusion::RiskLevel::LengthTruncation {
                            source_len,
                            target_len,
                        }
                    }
                    "MissingRequired" => {
                        let target_field = r
                            .get("target_field")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        crate::datafusion::RiskLevel::MissingRequired { target_field }
                    }
                    _ => crate::datafusion::RiskLevel::TypeNarrowing { detail },
                }
            });

            Some(crate::datafusion::FieldMapping {
                source_field,
                target_field,
                source_type,
                target_type,
                transform,
                risk,
            })
        })
        .collect()
}

/// 把字符串解析为 PKS FieldType（兼容前端格式）。
fn parse_field_type_str(s: &str) -> crate::entity::FieldType {
    use crate::entity::FieldType;
    match s {
        "I64" => FieldType::I64,
        "F64" => FieldType::F64,
        "Bool" => FieldType::Bool,
        "String" => FieldType::String,
        "Bytes" => FieldType::Bytes,
        "Date" => FieldType::Date,
        "Timestamp" => FieldType::Timestamp,
        "Json" => FieldType::Json,
        "Decimal" => FieldType::Decimal {
            precision: 18,
            scale: 0,
        },
        "Uuid" => FieldType::Uuid,
        "Serial" => FieldType::Serial,
        s if s.starts_with("Decimal") => FieldType::Decimal {
            precision: 18,
            scale: 0,
        },
        _ => FieldType::String,
    }
}
