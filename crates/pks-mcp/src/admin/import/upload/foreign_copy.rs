use super::*;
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
