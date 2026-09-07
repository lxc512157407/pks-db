#![cfg(feature = "object-store")]

/// Admin API - 冷层块备份（对象存储灾备）
///
/// 端点：
///  - POST /api/backup/table  { "table": "xxx" }  — 备份单表 cold blocks
///  - POST /api/backup/all    — 备份全部表 cold blocks
///
/// 需 feature `object-store` 或已配置 `block_persistence`。
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use crate::storage::pax_backend::backup::BackupManager;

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

/// 从 target URI 字符串构造 BlockPersistence 后端。
///
/// 支持的格式：
/// - `"memory"` 或空 → InMemory（默认，测试用）
/// - `"local:/path/to/dir"` → 本地文件系统
/// - `"s3://bucket/prefix?endpoint=...&region=...&access_key_id=...&secret_access_key=...&allow_http=true"` → S3/MinIO
///
/// S3 query params 对应 ObjectStoreConfig 字段。
fn build_backup_persistence(
    target: &str,
) -> Result<Arc<dyn crate::storage::tiered_store::BlockPersistence>, String> {
    use crate::config::ObjectStoreConfig;
    use crate::storage::tiered_store::backends::ObjectStoreBlockPersistence;

    if target.is_empty() || target == "memory" {
        return Ok(ObjectStoreBlockPersistence::in_memory("backup")
            .map_err(|e| format!("in-memory backup backend: {e}"))?
            .into_arc());
    }

    // 解析 URI
    if let Some(rest) = target.strip_prefix("local:") {
        let cfg = ObjectStoreConfig {
            backend: "local".into(),
            endpoint: rest.to_string(),
            prefix: "backup".into(),
            ..Default::default()
        };
        let backend = ObjectStoreBlockPersistence::from_config(&cfg)?;
        return Ok(backend.into_arc());
    }

    if let Some(rest) = target.strip_prefix("s3://") {
        // s3://bucket/prefix?endpoint=...&region=...&key=...&secret=...
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (bucket, prefix_in_bucket) = path.split_once('/').unwrap_or((path, ""));
        let prefix = if prefix_in_bucket.is_empty() {
            "backup".to_string()
        } else {
            prefix_in_bucket.to_string()
        };

        // 解析 query params
        let mut cfg = ObjectStoreConfig {
            backend: "s3".into(),
            bucket: bucket.to_string(),
            prefix,
            ..Default::default()
        };
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            match k {
                "endpoint" => cfg.endpoint = v.to_string(),
                "region" => cfg.region = v.to_string(),
                "access_key_id" => cfg.access_key_id = v.to_string(),
                "secret_access_key" => cfg.secret_access_key = v.to_string(),
                "allow_http" => cfg.allow_http = v == "true" || v == "1",
                _ => {}
            }
        }
        let backend = ObjectStoreBlockPersistence::from_config(&cfg)?;
        return Ok(backend.into_arc());
    }

    // 默认：内存
    Ok(ObjectStoreBlockPersistence::in_memory("backup")
        .map_err(|e| format!("in-memory backup backend: {e}"))?
        .into_arc())
}

/// 🟠-18.106: 对 S3 target URL 做凭证脱敏——在响应/日志中隐藏 query string 中的密钥
fn redact_target(target: &str) -> String {
    if let Some(idx) = target.find('?') {
        format!("{}?***redacted***", &target[..idx])
    } else {
        target.to_string()
    }
}

/// POST /api/backup/table — 备份单表 cold blocks 到对象存储
///
/// Body: { "table": "table_name", "target": "s3://bucket/prefix?endpoint=...&..." }
/// target 支持: "memory"（默认）| "local:/path" | "s3://bucket/prefix?key=value&..."
pub async fn handle_backup_table<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(b) => b,
        Err(resp) => return Ok(resp),
    };

    let table = body.get("table").and_then(|v| v.as_str()).unwrap_or("*");
    let target = body
        .get("target")
        .and_then(|v| v.as_str())
        .unwrap_or("memory");

    let backup_persistence = match build_backup_persistence(target) {
        Ok(p) => p,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("invalid target '{target}': {e}")),
            ));
        }
    };

    let primary = server.db.storage();
    let manager = BackupManager::new(primary, backup_persistence);

    match manager.backup_table(table) {
        Ok(stats) => {
            let data = json!({
                "table": table,
                "target": redact_target(target),
                "tables_scanned": stats.tables_scanned,
                "blocks_backed_up": stats.blocks_backed_up,
                "bytes_backed_up": stats.bytes_backed_up,
                "errors": stats.errors,
            });
            Ok(json_response(StatusCode::OK, &ok(data)))
        }
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("backup failed: {e}")),
        )),
    }
}

/// POST /api/backup/all — 备份全部表 cold blocks（等同 table="*"）
pub async fn handle_backup_all<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(b) => b,
        Err(resp) => return Ok(resp),
    };

    let target = body
        .get("target")
        .and_then(|v| v.as_str())
        .unwrap_or("memory");

    let backup_persistence = match build_backup_persistence(target) {
        Ok(p) => p,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("invalid target '{target}': {e}")),
            ));
        }
    };

    let primary = server.db.storage();
    let manager = BackupManager::new(primary, backup_persistence);

    match manager.backup_table("*") {
        Ok(stats) => {
            let data = json!({
                "table": "*",
                "target": redact_target(target),
                "tables_scanned": stats.tables_scanned,
                "blocks_backed_up": stats.blocks_backed_up,
                "bytes_backed_up": stats.bytes_backed_up,
                "errors": stats.errors,
            });
            Ok(json_response(StatusCode::OK, &ok(data)))
        }
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("backup failed: {e}")),
        )),
    }
}

/// POST /api/restore/table — 从对象存储恢复单表 cold blocks
///
/// Body: { "table": "table_name", "source": "s3://bucket/prefix?..." }
pub async fn handle_restore_table<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(b) => b,
        Err(resp) => return Ok(resp),
    };

    let table = body.get("table").and_then(|v| v.as_str()).unwrap_or("*");
    let source = body
        .get("source")
        .and_then(|v| v.as_str())
        .or_else(|| body.get("target").and_then(|v| v.as_str()))
        .unwrap_or("memory");

    let backup_persistence = match build_backup_persistence(source) {
        Ok(p) => p,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("invalid source '{source}': {e}")),
            ));
        }
    };

    let primary = server.db.storage();
    let manager = BackupManager::new(primary, backup_persistence);

    match manager.restore_table(table) {
        Ok(stats) => {
            let data = json!({
                "table": table,
                "source": redact_target(source),
                "tables_restored": stats.tables_scanned,
                "blocks_restored": stats.blocks_backed_up,
                "bytes_restored": stats.bytes_backed_up,
                "errors": stats.errors,
            });
            Ok(json_response(StatusCode::OK, &ok(data)))
        }
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("restore failed: {e}")),
        )),
    }
}
