use super::*;
/// GET /api/migration/versions?target_table=xxx
///
/// 列出某表的所有迁移版本（按时间倒序）。
pub async fn handle_versions_list<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let query = req.uri().query().unwrap_or_default();
    let target_table = query
        .split('&')
        .find_map(|p| {
            let mut kv = p.splitn(2, '=');
            if kv.next() == Some("target_table") {
                kv.next().map(|s| s.to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    if target_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("target_table is required"),
        ));
    }

    let versions = match crate::datafusion::list_versions(&server.db, &target_table) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("list_versions: {e}")),
            ));
        }
    };

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "versions": versions })),
    ))
}

/// POST /api/migration/versions/rollback
///
/// 回滚指定迁移版本——执行其记录的 `rollback_script`（通常是 DELETE FROM ...）。
///
/// # 请求体
///
/// ```json
/// { "version_id": "ver_20260803_001" }
/// ```
pub async fn handle_version_rollback<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let version_id = body
        .get("version_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if version_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("version_id is required"),
        ));
    }

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    let result = match crate::datafusion::rollback_version(&server.db, &ctx, version_id).await {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("rollback_version: {e}")),
            ));
        }
    };

    // 审计：版本回滚（容错模式）
    audit_migration(
        server,
        "migration_rollback",
        &result.target_table,
        &[
            ("version_id", json!(result.version_id)),
            ("executed", json!(result.executed)),
            ("message", json!(result.message)),
        ],
        if result.executed { "ok" } else { "skipped" },
        0,
    );

    Ok(json_response(StatusCode::OK, &ok(json!(result))))
}

