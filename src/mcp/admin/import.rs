//! 数据导入 API — Dashboard 文件导入端点（Phase 2-3）
//!
//! 端点：
//!  - POST /api/import/upload  — 上传文件到服务器临时目录（浏览器文件上传）
//!  - POST /api/import/preview  — 预览文件 schema + 自动映射
//!  - POST /api/import/execute  — 执行导入（路径A：一次性迁移）
//!
//! 依赖 feature `datafusion-integration`。

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use datafusion::arrow::array::Array;

use super::{err, ok};

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

/// 读取请求 body 并解析 JSON。
async fn parse_body<B>(req: Request<B>) -> Result<Value, Response<Full<Bytes>>>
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
            &err(&format!("写入临时文件失败: {e}")),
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
        let src = source_obj.unwrap();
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
                    &err(&format!("数据库主机校验失败: {e}")),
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
        let src = body.get("source").unwrap();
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
                    &err(&format!("数据库主机校验失败: {e}")),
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

/// 把 RecordBatch 列表转为 JSON 行数组（最多 N 行，用于前端预览）。
fn batches_to_json_rows(batches: &[datafusion::arrow::record_batch::RecordBatch]) -> Vec<Value> {
    use datafusion::arrow::array::Array;

    let mut rows = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let ncols = batch.num_columns();
        let nrows = batch.num_rows();
        for row_idx in 0..nrows {
            if rows.len() >= 100 {
                return rows;
            }
            let mut row_obj = serde_json::Map::new();
            for col_idx in 0..ncols {
                let field = schema.field(col_idx);
                let col_name = field.name();
                let array = batch.column(col_idx);
                if array.is_null(row_idx) {
                    row_obj.insert(col_name.clone(), Value::Null);
                } else {
                    // MVP：所有类型统一转字符串
                    let val = format_array_value(array.as_ref(), row_idx);
                    row_obj.insert(col_name.clone(), Value::String(val));
                }
            }
            rows.push(Value::Object(row_obj));
        }
    }
    rows
}

/// 从 Arrow array 取第 i 个元素的字符串表示（MVP 版本）。
fn format_array_value(array: &dyn Array, i: usize) -> String {
    use datafusion::arrow::array::*;
    use datafusion::arrow::datatypes::DataType;

    match array.data_type() {
        DataType::Boolean => array
            .as_any()
            .downcast_ref::<BooleanArray>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Int64 => array
            .as_any()
            .downcast_ref::<Int64Array>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Int32 => array
            .as_any()
            .downcast_ref::<Int32Array>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Float64 => array
            .as_any()
            .downcast_ref::<Float64Array>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Float32 => array
            .as_any()
            .downcast_ref::<Float32Array>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        DataType::Utf8 => array
            .as_any()
            .downcast_ref::<StringArray>()
            .map(|a| a.value(i).to_string())
            .unwrap_or_default(),
        _ => {
            // fallback：用 debug 格式
            format!("{:?}", array)
        }
    }
}

// ===== Phase 3-2: 联邦查询 / 本地化 API（需 sql-compat feature）=====

#[cfg(feature = "sql-compat")]
/// POST /api/foreign/localize
///
/// 触发本地化（路径B / 路径A 共用入口）。
///
/// 请求体：
/// ```json
/// { "external_table": "pg_orders.public.orders", "pks_table": "orders", "condition": "1=1" }
/// ```
pub async fn handle_foreign_localize<B>(req: Request<B>, server: &McpServer) -> BoxRes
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
    let pks_table = body.get("pks_table").and_then(|v| v.as_str()).unwrap_or("");
    let condition = body
        .get("condition")
        .and_then(|v| v.as_str())
        .unwrap_or("1=1");

    if external_table.is_empty() || pks_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("external_table and pks_table are required"),
        ));
    }

    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let stats = match router
        .localize_external_table(external_table, pks_table, condition)
        .await
    {
        Ok(s) => s,
        Err(e) => {
            // 审计：本地化失败
            audit_localize(server, pks_table, external_table, "error", 0);
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("localize_external_table: {e}")),
            ));
        }
    };

    // 审计：本地化成功
    audit_localize(
        server,
        pks_table,
        external_table,
        "success",
        stats.rows_copied as u64,
    );

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "rows_copied": stats.rows_copied,
            "rows_in_source": stats.rows_in_source,
            "rows_skipped": stats.rows_skipped,
            "elapsed_secs": stats.elapsed_secs,
        })),
    ))
}

#[cfg(feature = "sql-compat")]
/// POST /api/foreign/query
///
/// 透明查询外部表（路径B：联邦查询）。
///
/// 请求体：
/// ```json
/// { "sql": "SELECT * FROM pg_orders.public.orders WHERE id > 100 LIMIT 10" }
/// ```
pub async fn handle_foreign_query<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let sql = body.get("sql").and_then(|v| v.as_str()).unwrap_or("");

    if sql.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("sql is required"),
        ));
    }

    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let rows = match router.query_foreign(sql).await {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("query_foreign: {e}")),
            ));
        }
    };

    Ok(json_response(StatusCode::OK, &ok(json!({ "rows": rows }))))
}

#[cfg(feature = "sql-compat")]
/// GET /api/foreign/stats
///
/// 返回所有外部表的本地化进度。
pub async fn handle_foreign_stats<B>(_req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let stats = router.localization_stats();
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "tables": stats })),
    ))
}

// ===== Phase 3-4: 外部数据源注册/注销 API =====

#[cfg(feature = "datafusion-integration")]
/// POST /api/foreign/register
///
/// 注册外部数据源（文件 / 数据库）为可查询的外部表。
///
/// 请求体：
/// ```json
/// {
///   "source_id": "pg_orders",
///   "source_table": "public.orders",
///   "kind": { "Postgres": { "conn_str": "...", "schema": "public", "table": "orders" } }
///   // 或文件类型：
///   // "kind": { "Csv": { "path": "/data/orders.csv" } }
/// }
/// ```
pub async fn handle_foreign_register<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let source_id = body
        .get("source_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let source_table = body
        .get("source_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let kind_json = body.get("kind");

    if source_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("source_id is required"),
        ));
    }

    // 从 JSON 解析 ExternalSourceKind
    let kind = match kind_json {
        Some(v) => parse_external_source_kind_json(v),
        None => None,
    };

    // SSRF 防护：拦截外部数据源连接串指向内网/回环/云元数据（Plan2 安全表 P0）
    if let Some(ref k) = kind {
        if let Some(conn_str) = k.db_conn_str() {
            if let Err(e) = crate::net_guard::validate_db_conn_str(conn_str) {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!("外部数据源主机校验失败: {e}")),
                ));
            }
        }
    }

    let meta = crate::datafusion::ForeignTableMeta {
        source_id: source_id.into(),
        source_table: source_table.into(),
        pks_table: source_id.into(),
        kind: kind.clone(),
        localized: false,
        ..Default::default()
    };

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    if let Err(e) = ctx.register_from_meta(&meta).await {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("register_from_meta: {e}")),
        ));
    }

    // 持久化到 __foreign_tables（重启后恢复）
    if let Err(e) = crate::datafusion::persist_foreign_table_meta(&server.db, &meta) {
        tracing::warn!(error = %e, "持久化外部表元数据失败");
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "registered": true, "source_id": source_id })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// POST /api/foreign/unregister
///
/// 注销外部数据源。
///
/// 请求体：
/// ```json
/// { "source_id": "pg_orders" }
/// ```
pub async fn handle_foreign_unregister<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let source_id = body
        .get("source_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if source_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("source_id is required"),
        ));
    }

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    if let Err(e) = ctx.unregister_external(source_id) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("unregister_external: {e}")),
        ));
    }

    // 同步删除持久化的 __foreign_tables 元数据行（此前仅清内存 DashMap，
    // 重启后 load_foreign_tables 会把已注销的表重新加载回来）
    if let Err(e) = crate::datafusion::copy_engine::delete_foreign_table_meta(&server.db, source_id)
    {
        tracing::warn!(source_id = %source_id, error = %e, "删除持久化外部表元数据失败");
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "unregistered": true })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// POST /api/foreign/test
///
/// 测试外部数据源连接是否可达（不持久化、不注册到 catalog）。
///
/// 请求体（与 register 的 kind 相同格式）：
/// ```json
/// {
///   "type": "postgres",
///   "conn_str": "postgres://user:pass@host:5432/db",
///   "schema": "public",
///   "table": "orders"
/// }
/// // 或文件类型：
/// { "type": "csv", "path": "/data/orders.csv" }
/// ```
///
/// 返回：
/// ```json
/// { "ok": true, "message": "PostgreSQL 连接成功（目标表: orders）" }
/// // 失败：
/// { "ok": false, "message": "PostgreSQL 连接失败: ..." }
/// ```
pub async fn handle_foreign_test<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let kind_json = match body.get("kind") {
        Some(v) => v,
        None => &body,
    };
    let kind = match parse_external_source_kind_json(kind_json) {
        Some(k) => k,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("无法解析数据源类型（需包含 type + path/conn_str）"),
            ));
        }
    };

    // SSRF 防护：测试也要校验（避免被当端口扫描器）
    if let Some(conn_str) = kind.db_conn_str() {
        if let Err(e) = crate::net_guard::validate_db_conn_str(conn_str) {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("外部数据源主机校验失败: {e}")),
            ));
        }
    }

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    let (ok_flag, message) = ctx.test_external_connection(&kind).await;

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "ok": ok_flag, "message": message })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// PUT /api/foreign/register
///
/// 更新已注册外部数据源的配置（保留 source_id + 本地化状态）。
///
/// 请求体（与 POST register 相同，但 source_id 必须已存在）：
/// ```json
/// {
///   "source_id": "pg_orders",
///   "source_table": "public.orders",
///   "kind": { "type": "postgres", "conn_str": "...", "schema": "public", "table": "orders" }
/// }
/// ```
///
/// 返回：
/// ```json
/// { "updated": true, "source_id": "pg_orders" }
/// ```
pub async fn handle_foreign_update<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let source_id = body
        .get("source_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let source_table = body
        .get("source_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let kind_json = body.get("kind");

    if source_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("source_id is required"),
        ));
    }

    let kind = match kind_json {
        Some(v) => parse_external_source_kind_json(v),
        None => None,
    };
    let kind = match kind {
        Some(k) => k,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("无法解析数据源类型（需包含 type + path/conn_str）"),
            ));
        }
    };

    // SSRF 防护
    if let Some(conn_str) = kind.db_conn_str() {
        if let Err(e) = crate::net_guard::validate_db_conn_str(conn_str) {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("外部数据源主机校验失败: {e}")),
            ));
        }
    }

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);

    // 检查 source_id 是否已注册
    if !ctx.is_foreign_table(source_id) {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("外部源 \"{}\" 不存在，请先注册", source_id)),
        ));
    }

    // 执行更新（保留本地化状态）
    if let Err(e) = ctx.update_external(source_id, kind.clone()).await {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("update_external: {e}")),
        ));
    }

    // 持久化更新后的 meta（含恢复的本地化状态）
    let (st, pks_table) = match &kind {
        crate::datafusion::ExternalSourceKind::Postgres { table, .. }
        | crate::datafusion::ExternalSourceKind::MySql { table, .. }
        | crate::datafusion::ExternalSourceKind::Sqlite { table, .. }
        | crate::datafusion::ExternalSourceKind::Generic { table, .. } => {
            (source_table.to_string(), source_id.to_string())
        }
        _ => (source_id.to_string(), source_id.to_string()),
    };

    // 读取刚更新完的 meta（含恢复的本地化字段）持久化
    let meta_to_persist = if let Some(handle) = ctx.get_foreign_table_meta(source_id) {
        if let Ok(mut m) = handle.write() {
            // 确保 source_table/kind 是最新的（update_external 可能已更新）
            m.source_table = st.clone();
            m.kind = Some(kind.clone());
        }
        handle.read().ok().map(|m| m.clone())
    } else {
        None
    };

    if let Some(meta) = meta_to_persist {
        if let Err(e) = crate::datafusion::persist_foreign_table_meta(&server.db, &meta) {
            tracing::warn!(error = %e, "持久化更新后的外部表元数据失败");
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "updated": true, "source_id": source_id })),
    ))
}

/// 从 JSON 解析 ExternalSourceKind。
///
/// 接受两种格式：
/// 1. 对象形式：`{ "type": "csv", "path": "/data/x.csv" }`
/// 2. 枚举形式：`{ "Csv": { "path": "/data/x.csv" } }`
fn parse_external_source_kind_json(v: &Value) -> Option<crate::datafusion::ExternalSourceKind> {
    use crate::datafusion::ExternalSourceKind;

    // 对象形式
    if let Some(t) = v.get("type").and_then(|t| t.as_str()) {
        let path = v.get("path").and_then(|p| p.as_str()).unwrap_or("");
        let conn_str = v.get("conn_str").and_then(|p| p.as_str()).unwrap_or("");
        let schema = v.get("schema").and_then(|p| p.as_str()).unwrap_or("public");
        let table = v.get("table").and_then(|p| p.as_str()).unwrap_or("");
        return Some(match t.to_lowercase().as_str() {
            "csv" => ExternalSourceKind::Csv { path: path.into() },
            "parquet" => ExternalSourceKind::Parquet { path: path.into() },
            "json" | "ndjson" => ExternalSourceKind::Json { path: path.into() },
            "arrow" => ExternalSourceKind::Arrow { path: path.into() },
            "postgres" | "postgresql" => ExternalSourceKind::Postgres {
                conn_str: conn_str.into(),
                schema: schema.into(),
                table: table.into(),
            },
            "mysql" => ExternalSourceKind::MySql {
                conn_str: conn_str.into(),
                schema: schema.into(),
                table: table.into(),
            },
            "sqlite" => ExternalSourceKind::Sqlite {
                path: path.into(),
                table: table.into(),
            },
            _ => ExternalSourceKind::Generic {
                conn_str: conn_str.into(),
                table: table.into(),
            },
        });
    }
    None
}

// ===== 映射模板 API（Phase 2-5）=====

/// 简易查询参数解析（避免引入 url crate）。
fn parse_query_params(query: &str) -> std::collections::HashMap<String, String> {
    let mut params = std::collections::HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut kv = pair.splitn(2, '=');
        let key = kv.next().unwrap_or_default().trim().to_string();
        let val = kv.next().unwrap_or_default().trim().to_string();
        if !key.is_empty() {
            params.insert(key, val);
        }
    }
    params
}

#[cfg(feature = "datafusion-integration")]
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
                // 兼容前端传来的 transform 字符串形式
                parse_field_mappings_from_json(mappings_val.unwrap())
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

#[cfg(feature = "datafusion-integration")]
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

#[cfg(feature = "datafusion-integration")]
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
            &err(&format!("模板 '{name}' 不存在")),
        )),
    }
}

#[cfg(feature = "datafusion-integration")]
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
            &err(&format!("模板 '{name}' 不存在")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("delete_template: {e}")),
        )),
    }
}

#[cfg(feature = "datafusion-integration")]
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

// ===== 迁移任务 API（Plan3 五）=====

#[cfg(feature = "datafusion-integration")]
/// POST /api/migration/tasks/create
///
/// 创建迁移任务（Pending 状态，不自动启动）。
pub async fn handle_task_create<B>(req: Request<B>, server: &McpServer) -> BoxRes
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
    let source = body
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let target = body
        .get("target")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let write_mode = body
        .get("write_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("append");
    let condition = body
        .get("condition")
        .and_then(|v| v.as_str())
        .unwrap_or("1=1");
    let total_rows = body.get("total_rows").and_then(|v| v.as_i64()).unwrap_or(0);

    if name.is_empty() || source.is_empty() || target.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("name, source, target are required"),
        ));
    }

    // §十 解析性能调优参数（batch_size 含在内，缺失/非法值钳制到安全默认）
    let perf = crate::datafusion::TaskPerfConfig::from_body(&body);

    let task = crate::datafusion::MigrationTask {
        task_id: crate::datafusion::generate_task_id(),
        name: name.into(),
        source: source.into(),
        target: target.into(),
        write_mode: write_mode.into(),
        condition: condition.into(),
        status: crate::datafusion::TaskStatus::Pending,
        rows_processed: 0,
        total_rows,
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

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "task_id": task_id, "created": true })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// GET /api/migration/tasks
///
/// 列出全部迁移任务（按创建时间降序）。
pub async fn handle_task_list<B>(_req: Request<B>, server: &McpServer) -> BoxRes {
    let tasks = match crate::datafusion::list_tasks(&server.db) {
        Ok(t) => t,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("list_tasks: {e}")),
            ));
        }
    };
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "tasks": tasks })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// GET /api/migration/tasks/detail?task_id=xxx
///
/// 获取指定任务详情。
pub async fn handle_task_detail<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let task_id = params
        .get("task_id")
        .map(|v| v.as_str())
        .unwrap_or_default();

    if task_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("task_id is required"),
        ));
    }

    match crate::datafusion::get_task(&server.db, task_id) {
        Ok(Some(task)) => Ok(json_response(StatusCode::OK, &ok(json!({ "task": task })))),
        Ok(None) => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("任务 '{task_id}' 不存在")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("get_task: {e}")),
        )),
    }
}

#[cfg(feature = "datafusion-integration")]
/// GET /api/migration/tasks/progress?task_id=xxx — SSE 进度推送端点（#9 修复）。
///
/// **设计**：表轮询驱动的 Server-Sent Events 流。端点内 loop 按 `POLL_INTERVAL`
/// 轮询 `get_task(task_id)` 读 `__migration_tasks` 表，每次推一个 `progress` 事件；
/// 任务进入终态（Completed/Failed/Cancelled）时推 `done` 事件并关流。
///
/// **为什么是表轮询而非内存通道**：进度数据只存在于 `__migration_tasks` 表
/// （`update_task_progress` 每批写一次），executor 与 HTTP 之间无通道。方案 A
/// （表轮询）零侵入——不改 executor/copy_engine 签名，复用 `get_task` +
/// `format_sse_event`。方案 B（watch 通道实时推送）留作未来增强。
///
/// **客户端**：用标准 `EventSource` 连接，监听 `progress`/`done` 事件。
/// 连接断开时客户端可重连（端点幂等：每次连接从当前进度开始推送）。
///
/// **返回类型**：流式 `Response<BoxBody<Bytes, Infallible>>`（与普通 handler 的
/// `Response<Full<Bytes>>` 不同，由 http.rs 闭包旁路处理）。
pub async fn handle_task_progress_sse(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
) -> Result<
    Response<http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>>,
    hyper::Error,
> {
    use http_body_util::StreamBody;
    use hyper::body::Frame;
    use std::convert::Infallible;
    use std::time::Duration;

    /// 轮询间隔（与 copy_engine 批次频率匹配，约每 500ms 推一帧）
    const POLL_INTERVAL: Duration = Duration::from_millis(500);

    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let task_id = params
        .get("task_id")
        .map(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    if task_id.is_empty() {
        // 错误也走 SSE 帧（客户端 EventSource 只处理 200；这里返回非流式错误 body）
        let body = http_body_util::Full::new(Bytes::from("task_id is required"))
            .map_err(|e| match e {})
            .boxed();
        return Ok(Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(body)
            .unwrap());
    }

    let db = Arc::clone(&server.db);

    // 用 futures mpsc 通道驱动轮询：后台任务每 POLL_INTERVAL 读 get_task 推一帧，
    // 任务终态/不存在/出错时推最后一帧并 drop sender → 流自然终止。
    // 选 futures::channel::mpsc（非 tokio）是因为其 Receiver 直接实现 futures::Stream，
    // 无需额外的 tokio-stream wrapper 依赖。
    let (mut tx, rx) = futures::channel::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(8);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let (event_type, payload, stop) = match crate::datafusion::get_task(&db, &task_id) {
                Ok(Some(task)) => {
                    let payload = serde_json::json!({
                        "task_id": task.task_id,
                        "status": task.status,
                        "rows_processed": task.rows_processed,
                        "total_rows": task.total_rows,
                        "rows_skipped": task.rows_skipped,
                        "last_offset": task.last_offset,
                        "error_message": task.error_message,
                    });
                    if task.status.is_terminal() {
                        ("done", payload, true)
                    } else {
                        ("progress", payload, false)
                    }
                }
                Ok(None) => {
                    let payload = serde_json::json!({
                        "error": format!("任务 '{}' 不存在", task_id),
                    });
                    ("error", payload, true)
                }
                Err(e) => {
                    let payload = serde_json::json!({ "error": format!("get_task: {e}") });
                    ("error", payload, true)
                }
            };
            let frame = crate::mcp::http_helpers::format_sse_event(event_type, &payload.to_string());
            use futures::sink::SinkExt;
            if tx.send(Ok(Frame::data(Bytes::from(frame)))).await.is_err() {
                // 客户端断开连接（receiver dropped）→ 退出轮询
                break;
            }
            if stop {
                break;
            }
        }
        // drop tx 隐式发生 → ReceiverStream 返回 None → StreamBody 结束
    });

    // futures Receiver → StreamBody → BoxBody
    let body = StreamBody::new(rx).boxed();

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("connection", "keep-alive")
        .body(body)
        .unwrap())
}

#[cfg(feature = "datafusion-integration")]
/// 恢复一个暂停的迁移任务：翻 Running → 重新 spawn 执行器（A3 修复）。
///
/// 此前 `handle_task_status` 的 `resume` 分支只翻了一个 `Running` 标志，无人执行，
/// 任务永远卡在 Running。本函数补上真正重启执行路径：
/// - **文件模式**：从 `task.source`（形如 `import: <path>` 之外，`source` 存原始路径）
///   重新注册临时外部表，再 `execute_import`（内部按 `start_offset = last_offset` 续传）。
/// - **数据库模式**：连接凭据不落盘（安全），无法静默重建外部表注册——
///   返回 409，提示用户重新发起导入（`execute_import` 会用现有 `last_offset` 续传）。
async fn resume_migration_task(task_id: &str, server: &McpServer) -> BoxRes {
    use crate::datafusion::{TaskStatus, get_task, update_task_status};

    let task = match get_task(&server.db, task_id) {
        Ok(Some(t)) => t,
        Ok(None) => {
            return Ok(json_response(
                StatusCode::NOT_FOUND,
                &err(&format!("任务 '{task_id}' 不存在")),
            ));
        }
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("get_task: {e}")),
            ));
        }
    };

    // 仅 Paused 可恢复；Failed/Cancelled 需重新发起
    if !matches!(task.status, TaskStatus::Paused) {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err(&format!(
                "仅 Paused 任务可恢复，当前状态为 {:?}",
                task.status
            )),
        ));
    }

    // 数据库模式 source 形如 "database: <conn>"——凭据不落盘，无法静默重建。
    if task.source.starts_with("database:") {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err(
                "数据库直连任务因连接凭据不落盘，无法自动恢复；请重新发起导入（已写入的行不会重复，续传起点已保留）",
            ),
        ));
    }

    // 文件模式：从 source（绝对路径）解析格式
    let file_path = task.source.as_str();
    let format = match std::path::Path::new(file_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .as_deref()
    {
        Some("csv") => "csv",
        Some("parquet") => "parquet",
        Some("json") | Some("ndjson") => "json",
        _ => "csv", // 默认 csv（与首次导入默认一致）
    }
    .to_string();

    // 翻 Running（执行器内部也会翻，但提前翻让前端立即看到"恢复中"）
    if let Err(e) = update_task_status(&server.db, task_id, TaskStatus::Running) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("update_task_status(Running): {e}")),
        ));
    }

    // 重新 spawn 执行器——execute_import 内部会读 task.last_offset 作为续传起点
    let db = std::sync::Arc::clone(&server.db);
    let task_id_owned = task_id.to_string();
    let target = task.target.clone();
    let write_mode: crate::datafusion::WriteMode = match task.write_mode.as_str() {
        "append" => crate::datafusion::WriteMode::Append,
        "upsert" => crate::datafusion::WriteMode::Upsert,
        _ => crate::datafusion::WriteMode::Overwrite,
    };
    let file_path_owned = file_path.to_string();
    tokio::spawn(async move {
        let executor = crate::datafusion::MigrationExecutor::new(db);
        let result = executor
            .execute_import(
                &task_id_owned,
                &file_path_owned,
                &format,
                &target,
                write_mode,
            )
            .await;
        if let Err(e) = result {
            tracing::error!(error = %e, "恢复任务执行失败");
        }
    });

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "updated": true,
            "resumed": true,
            "task_id": task_id,
            "message": "任务已恢复执行，从上次断点续传",
        })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// POST /api/migration/tasks/status
///
/// 更新任务状态（暂停/恢复/取消/完成）。
///
/// 请求体：`{ "task_id": "xxx", "action": "start|pause|resume|cancel|complete|fail" }`
pub async fn handle_task_status<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let task_id = body
        .get("task_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let action = body
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let error_msg = body.get("error").and_then(|v| v.as_str());

    if task_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("task_id is required"),
        ));
    }

    use crate::datafusion::TaskStatus;

    // resume 需要重新 spawn 执行器——仅翻一个 Running 标志却无人执行就是僵尸态
    //（这正是 A3 要修的 bug）。单独处理：校验源可重建 → 翻 Running → spawn。
    // 数据库模式因连接凭据未持久化（安全考虑），无法重建外部表注册，返回明确错误。
    if action == "resume" {
        return resume_migration_task(task_id, server).await;
    }

    let new_status = match action {
        "start" => TaskStatus::Running,
        "pause" => TaskStatus::Paused,
        "cancel" => TaskStatus::Cancelled,
        "complete" => TaskStatus::Completed,
        "fail" => {
            if let Err(e) = crate::datafusion::fail_task(
                &server.db,
                task_id,
                error_msg.unwrap_or("unknown error"),
            ) {
                return Ok(json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &err(&format!("fail_task: {e}")),
                ));
            }
            return Ok(json_response(
                StatusCode::OK,
                &ok(json!({ "updated": true })),
            ));
        }
        _ => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("action must be start|pause|resume|cancel|complete|fail"),
            ));
        }
    };

    if let Err(e) = crate::datafusion::update_task_status(&server.db, task_id, new_status) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("update_task_status: {e}")),
        ));
    }

    // 审计：迁移任务暂停/取消（Plan3 §9，容错模式）
    if matches!(action, "pause" | "cancel" | "resume") {
        use crate::protocol::audit_log::AuditInput;
        let mut filters = std::collections::HashMap::new();
        filters.insert("task_id".into(), json!(task_id));
        filters.insert("action".into(), json!(action));
        let _ = server.db.executor.audit_manager.audit(
            "migration-system",
            AuditInput {
                operation: if action == "pause" {
                    "migration_pause"
                } else if action == "cancel" {
                    "migration_cancel"
                } else {
                    "migration_resume"
                },
                table: "",
                filters: &filters,
                result: "ok",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                new_value: None,
                old_value: None,
            },
        );
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "updated": true })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// DELETE /api/migration/tasks/delete?task_id=xxx
///
/// 删除任务（仅终态可删）。
pub async fn handle_task_delete<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let task_id = params
        .get("task_id")
        .map(|v| v.as_str())
        .unwrap_or_default();

    if task_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("task_id is required"),
        ));
    }

    match crate::datafusion::delete_task(&server.db, task_id) {
        Ok(true) => Ok(json_response(
            StatusCode::OK,
            &ok(json!({ "deleted": true })),
        )),
        Ok(false) => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("任务 '{task_id}' 不存在")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("delete_task: {e}")),
        )),
    }
}

// ===== 审计辅助函数（Plan3 九）=====

/// 记录导入操作的审计日志（post-commit，容错模式）。
fn audit_import(
    server: &McpServer,
    target_table: &str,
    source: &str,
    format: &str,
    write_mode: &str,
    result: &str,
    rows: u64,
) {
    use crate::protocol::audit_log::AuditInput;
    let mut filters = std::collections::HashMap::new();
    filters.insert("source".into(), json!(source));
    filters.insert("format".into(), json!(format));
    filters.insert("write_mode".into(), json!(write_mode));

    // 🟡-18.112: 审计写入失败不再静默吞——对齐 dispatch_post.rs 的 error 日志模式（保持 fail-open）
    if let Err(e) = server.db.executor.audit_manager.audit(
        "migration-system",
        AuditInput {
            operation: "import",
            table: target_table,
            filters: &filters,
            result,
            rows_affected: rows,
            trace_id: None,
            ip: None,
            extend: None,
            new_value: None,
            old_value: None,
        },
    ) {
        tracing::error!(
            error = %e, table = target_table, source, rows,
            "审计日志写入失败！import 操作已执行但未被记录（合规证据丢失）"
        );
    }
}

/// 记录本地化操作的审计日志（post-commit，容错模式）。
#[cfg(feature = "sql-compat")]
fn audit_localize(
    server: &McpServer,
    pks_table: &str,
    external_table: &str,
    result: &str,
    rows: u64,
) {
    use crate::protocol::audit_log::AuditInput;
    let mut filters = std::collections::HashMap::new();
    filters.insert("external_table".into(), json!(external_table));

    // 🟡-18.112: 审计写入失败不再静默吞——对齐 dispatch_post.rs 的 error 日志模式（保持 fail-open）
    if let Err(e) = server.db.executor.audit_manager.audit(
        "migration-system",
        AuditInput {
            operation: "localize",
            table: pks_table,
            filters: &filters,
            result,
            rows_affected: rows,
            trace_id: None,
            ip: None,
            extend: None,
            new_value: None,
            old_value: None,
        },
    ) {
        tracing::error!(
            error = %e, table = pks_table, rows,
            "审计日志写入失败！localize 操作已执行但未被记录（合规证据丢失）"
        );
    }
}

#[cfg(feature = "datafusion-integration")]
/// GET /api/audit
///
/// 查询审计日志（最近 N 条，按时间倒序）。
///
/// 查询参数：
/// - `limit`: 最大返回条数，默认 100
/// - `table`: 按表名过滤（可选）
pub async fn handle_audit_list<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let limit: usize = params
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let table_filter = params.get("table").map(|v| v.as_str());

    let entries = server
        .db
        .executor
        .audit_manager
        .query_audit_log(limit, table_filter);
    let total = server.db.executor.audit_manager.audit_log_count();

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "total": total,
            "entries": entries,
        })),
    ))
}
