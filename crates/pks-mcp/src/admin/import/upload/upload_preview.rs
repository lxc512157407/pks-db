use super::*;
/// POST /api/import/preview
///
/// 请求体：
/// ```json
/// { "file_path": "/path/to/data.csv", "format": "csv", "target_table": "users" }
/// ```
///
/// 返回源 schema、自动推断映射、前 N 行预览数据。
pub async fn handle_import_preview<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let file_path = body.get("file_path").and_then(|v| v.as_str()).unwrap_or("");
    let format = body.get("format").and_then(|v| v.as_str()).unwrap_or("csv");
    let target_table = body
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or("imported_table");

    // 数据库直连模式：source.type = "database"
    let source_obj = body.get("source");
    let is_database_mode = source_obj.is_some()
        && source_obj
            .and_then(|v| v.get("type"))
            .and_then(|v| v.as_str())
            == Some("database");

    let safe_file_path = if is_database_mode || file_path.is_empty() {
        String::new()
    } else {
        match crate::datafusion::validate_import_path(file_path) {
            Ok(p) => p.display().to_string(),
            Err(e) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!("invalid import path: {e}")),
                ));
            }
        }
    };

    if !is_database_mode && file_path.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("file_path is required (or provide source object for database mode)"),
        ));
    }

    // 1. 创建 DataFusion 会话
    let ctx = crate::datafusion::PksSessionContext::new(&server.db);

    // 2. 根据模式获取 schema + 预览数据
    let (preview_schema, preview_batches, total_rows): (
        Arc<datafusion::arrow::datatypes::Schema>,
        Vec<datafusion::arrow::record_batch::RecordBatch>,
        usize,
    );

    if is_database_mode {
        // --- 数据库直连预览 ---
        // is_database_mode 的定义（L166）蕴含 source_obj.is_some()
        let src = source_obj.expect("database 模式蕴含 source 已校验");
        let db_type = src
            .get("db_type")
            .and_then(|v| v.as_str())
            .unwrap_or("postgresql");
        let host = src.get("host").and_then(|v| v.as_str()).unwrap_or("");
        let port = src.get("port").and_then(|v| v.as_u64()).unwrap_or(5432);
        let user = src.get("user").and_then(|v| v.as_str()).unwrap_or("");
        let password = src.get("password").and_then(|v| v.as_str()).unwrap_or("");
        let database = src.get("database").and_then(|v| v.as_str()).unwrap_or("");
        let table = src.get("table").and_then(|v| v.as_str()).unwrap_or("");

        if host.is_empty() || database.is_empty() || table.is_empty() {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("database mode requires: host, database, table"),
            ));
        }

        // SSRF 防护：拦截数据库连接指向内网/回环/云元数据（Plan2 安全表 P0）
        // SQLite 以文件为数据库，host 是文件路径，跳过；其余协议校验 host。
        if db_type.to_lowercase() != "sqlite" {
            if let Err(e) = crate::net_guard::validate_db_host(host) {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!("database host validation failed: {e}")),
                ));
            }
        }

        let conn_str = format!("{db_type}://{user}:{password}@{host}:{port}/{database}");
        let temp_name = "__preview_source";

        let kind = match db_type.to_lowercase().as_str() {
            "postgres" | "postgresql" => crate::datafusion::ExternalSourceKind::Postgres {
                conn_str: conn_str.clone(),
                schema: "public".to_string(),
                table: table.to_string(),
            },
            "mysql" => crate::datafusion::ExternalSourceKind::MySql {
                conn_str: conn_str.clone(),
                schema: "public".to_string(),
                table: table.to_string(),
            },
            "sqlite" => crate::datafusion::ExternalSourceKind::Sqlite {
                path: database.to_string(),
                table: table.to_string(),
            },
            _ => crate::datafusion::ExternalSourceKind::Generic {
                conn_str: conn_str.clone(),
                table: table.to_string(),
            },
        };

        let meta = crate::datafusion::ForeignTableMeta {
            source_id: temp_name.into(),
            source_table: format!("{database}.{table}"),
            pks_table: target_table.into(),
            kind: Some(kind),
            localized: false,
            ..Default::default()
        };

        if let Err(e) = ctx.register_from_meta(&meta).await {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("register external source: {e}")),
            ));
        }

        let sql = format!("SELECT * FROM {temp_name} LIMIT 10");
        let batches = match ctx.sql(&sql).await {
            Ok(b) => b,
            Err(e) => {
                let _ = ctx.unregister_external(temp_name);
                return Ok(json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &err(&format!("query external source failed: {e}")),
                ));
            }
        };

        let _ = ctx.unregister_external(temp_name);

        preview_schema = batches
            .first()
            .map(|b| b.schema())
            .unwrap_or_else(|| Arc::new(datafusion::arrow::datatypes::Schema::empty()));
        preview_batches = batches;
        total_rows = 0;
    } else {
        // --- 文件预览（原有逻辑）---
        let preview =
            match crate::datafusion::file_reader::preview_file(&ctx, &safe_file_path, format, 10)
                .await
            {
                Ok(p) => p,
                Err(e) => {
                    return Ok(json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &err(&format!("preview_file: {e}")),
                    ));
                }
            };
        preview_schema = preview.schema;
        preview_batches = preview.preview_rows;
        total_rows = preview.total_rows;
    }

    // 3. 自动推断映射
    let source_entity =
        crate::datafusion::arrow_conv::arrow_schema_to_entity(&preview_schema, target_table);

    // 如果目标表已存在，用它作为映射目标；否则用源 schema 自身（列名直通）
    let target_entity = server
        .db
        .entity_graph()
        .get(target_table)
        .map(|e| e.clone())
        .unwrap_or_else(|| source_entity.clone());

    let engine = crate::datafusion::MappingEngine::new();
    let mapping_result =
        engine.infer_with_samples(&preview_schema, &target_entity, &preview_batches);

    // 4. 序列化
    let source_fields: Vec<Value> = source_entity
        .fields
        .iter()
        .map(|f| {
            json!({
                "name": f.name,
                "type": format!("{:?}", f.field_type),
                "nullable": f.nullable,
            })
        })
        .collect();

    let mappings_json: Vec<Value> = mapping_result
        .mappings
        .iter()
        .map(|m| {
            json!({
                "source_field": m.source_field,
                "target_field": m.target_field,
                "source_type": m.source_type,
                "target_type": format!("{:?}", m.target_type),
                "transform": format!("{:?}", m.transform),
                "risk": m.risk.as_ref().map(|r| json!({
                    "type": format!("{:?}", r),
                    "message": r.message(),
                    "severity": r.severity(),
                })),
            })
        })
        .collect();

    let risks_json: Vec<Value> = mapping_result
        .risks
        .iter()
        .map(|r| {
            json!({
                "type": format!("{:?}", r),
                "message": r.message(),
                "severity": r.severity(),
            })
        })
        .collect();

    // 5. 预览行 -> JSON 数组
    let preview_rows = batches_to_json_rows(&preview_batches);

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "source_fields": source_fields,
            "mappings": mappings_json,
            "risks": risks_json,
            "preview_rows": preview_rows,
            "total_rows": total_rows,
        })),
    ))
}
