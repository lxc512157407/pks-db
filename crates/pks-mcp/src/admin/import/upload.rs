use super::BoxRes;
use super::helpers::{audit_import, batches_to_json_rows};
use crate::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

/// 读取请求 body 并解析 JSON。
pub(super) async fn parse_body<B>(req: Request<B>) -> Result<Value, Response<Full<Bytes>>>
where
    B: BodyExt + Send + Unpin,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Err(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };
    match serde_json::from_slice::<Value>(&collected) {
        Ok(v) => Ok(v),
        Err(e) => Err(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Invalid JSON: {e}")),
        )),
    }
}

/// POST /api/import/upload
///
/// 浏览器文件上传：接收原始文件字节，保存到服务器 /tmp 目录，返回可访问路径。
/// 前端用 fetch + ArrayBuffer 直接上传，无需 multipart 库。
///
/// Query: filename=xxx.csv&format=csv
/// Body: 原始文件字节
pub async fn handle_import_upload<B>(req: Request<B>, _server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let query = req.uri().query().unwrap_or_default();
    let filename = query
        .split('&')
        .find_map(|p| {
            let mut kv = p.splitn(2, '=');
            if kv.next() == Some("filename") {
                kv.next().map(|s| s.to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| format!("upload_{}.csv", chrono::Utc::now().format("%Y%m%d%H%M%S")));
    let format = query
        .split('&')
        .find_map(|p| {
            let mut kv = p.splitn(2, '=');
            if kv.next() == Some("format") {
                kv.next().map(|s| s.to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            std::path::Path::new(&filename)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("csv")
                .to_string()
        });

    // 🟡-18.109: body 大小限制——防止 OOM/磁盘耗尽 DoS（对齐 DSQP MAX_DATA_SIZE=16MB）
    const MAX_UPLOAD_SIZE: usize = 100 * 1024 * 1024; // 100MB

    // 读取原始字节
    let bytes = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };
    if bytes.len() > MAX_UPLOAD_SIZE {
        return Ok(json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            &err(&format!(
                "Upload size {} exceeds max {} bytes",
                bytes.len(),
                MAX_UPLOAD_SIZE
            )),
        ));
    }

    // 构建临时路径：/tmp/upload_{timestamp}_{rand}.{ext}
    let ext = std::path::Path::new(&filename)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty())
        .map(|e| format!(".{}", e))
        .unwrap_or_default();
    let base = filename
        .trim_end_matches(&format!(".{}", ext.trim_start_matches('.')))
        .trim_end_matches('.');
    let tmp_name = format!(
        "upload_{}_{}{}",
        chrono::Utc::now().format("%Y%m%d%H%M%S"),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0),
        ext
    );
    // 跨平台临时目录：win32 下落到 %TEMP%，Unix 下落到 /tmp。
    // 原先硬编码 "/tmp" 在 win32 主机上不可写，导致上传始终失败。
    let tmp_path = std::env::temp_dir().join(&tmp_name);

    if let Err(e) = std::fs::write(&tmp_path, &bytes) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("temp file write failed: {e}")),
        ));
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "path": tmp_path.to_string_lossy(),
            "format": format,
            "size": bytes.len(),
        })),
    ))
}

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

/// POST /api/import/execute
///
/// 请求体：
/// ```json
/// {
///   "file_path": "/path/to/data.csv",
///   "format": "csv",
///   "target_table": "users",
///   "write_mode": "overwrite",   // "overwrite" | "append" | "upsert"
///   "mappings": [ ... ]           // 可选；不传则用自动推断
/// }
/// ```
pub async fn handle_import_execute<B>(req: Request<B>, server: &McpServer) -> BoxRes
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
    let write_mode = body
        .get("write_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("overwrite");

    let is_database_mode = body.get("source").is_some()
        && body
            .get("source")
            .and_then(|v| v.get("type"))
            .and_then(|v| v.as_str())
            == Some("database");

    if !is_database_mode && file_path.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("file_path is required (or provide source object for database mode)"),
        ));
    }

    // 03-mcp 🟠-1 修复：文件模式必须走 validate_import_path（canonicalize + PKS_IMPORT_DIR 白名单），
    // 防止认证后任意文件读（/etc/shadow、应用密钥等）。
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

    let mode = match write_mode {
        "append" => crate::datafusion::WriteMode::Append,
        "upsert" => crate::datafusion::WriteMode::Upsert,
        _ => crate::datafusion::WriteMode::Overwrite,
    };

    // 1. 创建会话（executor 内部按 task 性能调优参数构建 CopyEngine，此处无需提前创建）
    let ctx = std::sync::Arc::new(crate::datafusion::PksSessionContext::new(&server.db));

    // §十 解析性能调优参数（缺失/非法值由 TaskPerfConfig::from_body 钳制到安全默认）
    let perf = crate::datafusion::TaskPerfConfig::from_body(&body);

    let task_source: String;
    let external_table_name: String;

    if is_database_mode {
        // --- 数据库直连模式 ---
        let src = body.get("source").expect("database 模式蕴含 source 已校验");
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
        let source_id = format!("db_import_{}", chrono::Utc::now().format("%Y%m%d%H%M%S"));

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
            source_id: source_id.clone(),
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

        // 持久化到 __foreign_tables
        if let Err(e) = crate::datafusion::persist_foreign_table_meta(&server.db, &meta) {
            tracing::warn!(error = %e, "持久化外部表元数据失败");
        }

        task_source = format!("database: {db_type}://{host}:{port}/{database}/{table}");
        external_table_name = source_id;
    } else {
        // --- 文件模式（原有逻辑）---
        let temp_name = "__import_source";
        if let Err(e) = ctx
            .register_external_file(temp_name, &safe_file_path, format)
            .await
        {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("register_external_file: {e}")),
            ));
        }
        task_source = safe_file_path.into();
        external_table_name = temp_name.into();
    }

    // 2. 创建迁移任务 + 后台执行（返回 task_id，前端轮询进度）
    let task = crate::datafusion::MigrationTask {
        task_id: crate::datafusion::generate_task_id(),
        name: format!("import: {target_table}"),
        source: task_source,
        target: target_table.into(),
        write_mode: write_mode.into(),
        condition: "1=1".into(),
        status: crate::datafusion::TaskStatus::Pending,
        rows_processed: 0,
        total_rows: 0,
        rows_skipped: 0,
        last_offset: 0,
        batch_size: perf.batch_size,
        parallelism: perf.parallelism,
        buffer_mb: perf.buffer_mb,
        memory_limit_mb: perf.memory_limit_mb,
        index_strategy: perf.index_strategy,
        enable_compression: perf.enable_compression,
        enable_vectorized_write: perf.enable_vectorized_write,
        enable_encryption: perf.enable_encryption,
        enable_checksum: perf.enable_checksum,
        field_mappings: Vec::new(),
        created_at: chrono::Utc::now().to_rfc3339(),
        started_at: None,
        completed_at: None,
        error_message: None,
    };
    let task_id = task.task_id.clone();
    if let Err(e) = crate::datafusion::create_task(&server.db, &task) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("create_task: {e}")),
        ));
    }

    // 后台 spawn 执行（不阻塞 HTTP 响应）
    let db = std::sync::Arc::clone(&server.db);
    let ctx_spawn = std::sync::Arc::clone(&ctx);
    let task_id_spawn = task_id.clone();
    let external_table_spawn = external_table_name.clone();
    let target_spawn = target_table.to_string();
    let mode_spawn = mode.clone();
    let is_db = is_database_mode;
    tokio::spawn(async move {
        let executor = crate::datafusion::MigrationExecutor::new(db);
        let result = if is_db {
            // 数据库直连：复用 handler 已注册外部表的 context（跨 context 会找不到表）
            executor
                .execute_copy_with_ctx(
                    &ctx_spawn,
                    &task_id_spawn,
                    &external_table_spawn,
                    &target_spawn,
                    mode_spawn,
                )
                .await
        } else {
            // 文件模式：execute_import 内部自行注册文件
            executor
                .execute_import(
                    &task_id_spawn,
                    &external_table_spawn,
                    "csv",
                    &target_spawn,
                    mode_spawn,
                )
                .await
        };
        let _ = result;
    });

    // 审计：导入任务已创建（不等待完成）
    audit_import(
        server,
        target_table,
        &external_table_name,
        if is_database_mode { "database" } else { format },
        write_mode,
        "started",
        0,
    );

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "task_id": task_id,
            "status": "pending",
            "message": "导入任务已创建，请通过 /api/migration/tasks/detail 查询进度",
        })),
    ))
}

/// POST /api/foreign/copy
///
/// 统一复制引擎入口——将已注册的外部表数据复制到 PKS 本地表。
///
/// 请求体：
/// ```json
/// {
///   "external_table": "pg_db.public.orders",
///   "target_table": "orders",
///   "condition": "1=1",        // 可选，默认 "1=1"
///   "write_mode": "append"     // 可选，默认 "append"
/// }
/// ```
pub async fn handle_foreign_copy<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let external_table = body
        .get("external_table")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let target_table = body
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let condition = body
        .get("condition")
        .and_then(|v| v.as_str())
        .unwrap_or("1=1");
    let write_mode = body
        .get("write_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("append");

    if external_table.is_empty() || target_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("external_table and target_table are required"),
        ));
    }

    let mode = match write_mode {
        "overwrite" => crate::datafusion::WriteMode::Overwrite,
        "upsert" => crate::datafusion::WriteMode::Upsert,
        _ => crate::datafusion::WriteMode::Append,
    };

    let ctx = std::sync::Arc::new(crate::datafusion::PksSessionContext::new(&server.db));
    // §十 应用任务级性能调优参数（同步复制路径）
    let perf = crate::datafusion::TaskPerfConfig::from_body(&body);
    let engine = crate::datafusion::CopyEngine::new(&server.db, &ctx)
        .with_batch_size(perf.batch_size as usize)
        .with_parallelism(perf.parallelism as usize)
        .with_buffer_mb(perf.buffer_mb as usize)
        .with_memory_limit_mb(perf.memory_limit_mb as usize)
        .with_compression(perf.enable_compression)
        .with_vectorized_write(perf.enable_vectorized_write)
        .with_encryption(perf.enable_encryption)
        .with_checksum(perf.enable_checksum);

    match engine
        .copy(external_table, target_table, condition, mode)
        .await
    {
        Ok(stats) => Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "rows_copied": stats.rows_copied,
                "rows_in_source": stats.rows_in_source,
                "rows_skipped": stats.rows_skipped,
                "elapsed_secs": stats.elapsed_secs,
            })),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("copy_engine: {e}")),
        )),
    }
}
