use super::*;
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
            tracing::warn!(error = %e, "failed to persist foreign table metadata");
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
