use super::BoxRes;
use super::helpers::audit_localize;
use super::upload::parse_body;
use crate::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use http_body_util::BodyExt;
use hyper::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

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
                    &err(&format!("external datasource host validation failed: {e}")),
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
                &err(&format!("external datasource host validation failed: {e}")),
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
                &err(&format!("external datasource host validation failed: {e}")),
            ));
        }
    }

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);

    // 检查 source_id 是否已注册
    if !ctx.is_foreign_table(source_id) {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!(
                "external source \"{}\" not found; register it first",
                source_id
            )),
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
pub(super) fn parse_query_params(query: &str) -> std::collections::HashMap<String, String> {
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
