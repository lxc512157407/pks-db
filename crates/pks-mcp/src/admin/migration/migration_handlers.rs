use super::*;
pub(crate) type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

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

/// POST /api/migration/verify
///
/// 对比源表与目标表数据一致性（行数、字段数、精度风险、抽样比对）。
///
/// # 请求体
///
/// ```json
/// {
///   "source": {
///     "type": "file",
///     "path": "/tmp/upload/data.csv",
///     "format": "csv"
///   },
///   "target_table": "orders",
///   "sample_size": 100
/// }
/// ```
///
/// `source.type` 支持：
/// - `"file"`：需提供 `path` + `format`（csv/parquet/json/xlsx），handler 临时注册为外部表
/// - `"table"`：需提供 `name`（已注册的 DataFusion catalog 表名），直接使用
///
/// # 响应
///
/// ```json
/// { "success": true, "data": { <VerificationReport> } }
/// ```
pub async fn handle_migration_verify<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let target_table = body
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let sample_size = body
        .get("sample_size")
        .and_then(|v| v.as_u64())
        .unwrap_or(100) as usize;

    if target_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("target_table is required"),
        ));
    }

    // 解析 source 配置
    let source = match body.get("source") {
        Some(s) => s,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("source is required"),
            ));
        }
    };

    let source_type = source
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("table");

    // 创建 DataFusion 会话
    let ctx = crate::datafusion::PksSessionContext::new(&server.db);

    // 根据 source 类型准备源表名
    let (source_name, is_temp) = match source_type {
        "file" => {
            let path = source
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let format = source
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("csv");

            if path.is_empty() {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err("source.path is required for file source"),
                ));
            }

            let temp_name = "__verify_source";
            // 🟠-1 修复（03-mcp 审计）：文件模式必须走 validate_import_path（canonicalize + PKS_IMPORT_DIR 白名单），
            // 防止认证后任意文件读（/etc/shadow、应用密钥等）。
            let safe_path = match crate::datafusion::validate_import_path(path) {
                Ok(p) => p.display().to_string(),
                Err(e) => {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        &err(&format!("invalid migration source path: {e}")),
                    ));
                }
            };
            if let Err(e) = ctx
                .register_external_file(temp_name, &safe_path, format)
                .await
            {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!("register_external_file: {e}")),
                ));
            }
            (temp_name.to_string(), true)
        }
        "table" => {
            let name = source
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if name.is_empty() {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err("source.name is required for table source"),
                ));
            }
            (name.to_string(), false)
        }
        other => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!(
                    "Unsupported source type: {other} (use 'file' or 'table')"
                )),
            ));
        }
    };

    // 执行验证
    let report = match crate::datafusion::verify_migration(
        &server.db,
        &ctx,
        &source_name,
        target_table,
        sample_size,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            // 清理临时表
            if is_temp {
                let _ = ctx.session_context().deregister_table(&source_name);
            }
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("verify_migration: {e}")),
            ));
        }
    };

    // 清理临时表
    if is_temp {
        let _ = ctx.session_context().deregister_table(&source_name);
    }

    // 审计：迁移验证（容错模式，失败不影响响应）
    audit_migration(
        server,
        "migration_verify",
        target_table,
        &[
            ("source", json!(source_name)),
            ("status", json!(report.status)),
        ],
        "ok",
        0,
    );

    Ok(json_response(StatusCode::OK, &ok(json!(report))))
}

/// POST /api/migration/execute
///
/// 异步执行文件导入——立即返回 task_id，后台 spawn 执行。
/// 进度可通过 `GET /api/migration/tasks/detail?task_id=xxx` 查询。
///
/// # 请求体
///
/// ```json
/// {
///   "file_path": "/tmp/upload/data.csv",
///   "format": "csv",
///   "target_table": "orders",
///   "write_mode": "overwrite",
///   "name": "orders 全量导入"   // 可选，任务名
/// }
/// ```
///
/// # 响应
///
/// ```json
/// { "success": true, "data": { "task_id": "task_20260802...", "status": "pending" } }
/// ```
pub async fn handle_migration_execute<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let file_path = body
        .get("file_path")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let safe_file_path = if file_path.is_empty() {
        String::new()
    } else {
        match crate::datafusion::validate_import_path(file_path) {
            Ok(p) => p.display().to_string(),
            Err(e) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!("invalid migration path: {e}")),
                ));
            }
        }
    };
    let format = body
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("csv")
        .to_string();
    let target_table = body
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let write_mode = body
        .get("write_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("overwrite");
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("migration task");

    if file_path.is_empty() || target_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("file_path and target_table are required"),
        ));
    }

    let mode = match write_mode {
        "append" => crate::datafusion::WriteMode::Append,
        "upsert" => crate::datafusion::WriteMode::Upsert,
        _ => crate::datafusion::WriteMode::Overwrite,
    };

    // §十 解析性能调优参数（缺失/非法值由 TaskPerfConfig::from_body 钳制到安全默认）
    let perf = crate::datafusion::TaskPerfConfig::from_body(&body);

    // 1. 创建迁移任务（Pending 状态）
    let task = crate::datafusion::MigrationTask {
        task_id: crate::datafusion::generate_task_id(),
        name: name.into(),
        source: safe_file_path.clone().into(),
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

    // 2. 后台 spawn 执行（不阻塞当前请求）
    let db = std::sync::Arc::clone(&server.db);
    let task_id_spawn = task_id.clone();
    let file_path_spawn = safe_file_path.clone();
    let target_spawn = target_table.to_string();
    tokio::spawn(async move {
        let executor = crate::datafusion::MigrationExecutor::new(db);
        if let Err(e) = executor
            .execute_import(
                &task_id_spawn,
                &file_path_spawn,
                &format,
                &target_spawn,
                mode,
            )
            .await
        {
            tracing::warn!(task_id = %task_id_spawn, error = %e, "migration task execution failed");
        }
    });

    // 3. 立即返回 task_id
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "task_id": task_id,
            "status": "pending",
        })),
    ))
}

// ===== 调度规则 API（§7）=====

/// 记录迁移生命周期操作的审计日志（post-commit，容错模式）。
///
/// 🟡-18.112: 审计写入失败保持 fail-open（不破坏已提交业务），但对齐 dispatch_post.rs
/// 的 error 日志模式——从裸 `let _ =` 改为 `if let Err(e) ... { tracing::error! }`。
pub(crate) fn audit_migration(
    server: &McpServer,
    operation: &str,
    table: &str,
    extra: &[(&str, Value)],
    result: &str,
    rows: u64,
) {
    use crate::protocol::audit_log::AuditInput;
    let mut filters = std::collections::HashMap::new();
    for (k, v) in extra {
        filters.insert((*k).to_string(), v.clone());
    }
    if let Err(e) = server.db.executor.audit_manager.audit(
        "migration-system",
        AuditInput {
            operation,
            table,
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
            error = %e, operation, table, rows,
            "audit log write failed; migration executed but not recorded (compliance evidence lost)"
        );
    }
}

