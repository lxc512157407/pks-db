/// Admin API — 冷层/存储分层管理
///
/// 端点：
///  - GET  /api/storage/stats  — 冷层统计（per-table tiered stats + 聚合总量）
///  - POST /api/storage/test   — 测试对象存储连接可达性（需 object-store feature）
///
/// stats 端点 downcast 到 `PaxBackend` 后调 `tiered_stats()` 聚合；
/// test 端点用 `ObjectStoreBlockPersistence::from_config()` 构造后端后调 `list_blocks`。
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};

use crate::config::ObjectStoreConfig;
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use crate::storage::pax_backend::PaxBackend;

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

/// 从 JSON body 提取 ObjectStoreConfig（test 端点用）。
fn parse_object_store_config(body: &Value) -> ObjectStoreConfig {
    ObjectStoreConfig {
        backend: body
            .get("backend")
            .and_then(|v| v.as_str())
            .unwrap_or("memory")
            .to_string(),
        endpoint: body
            .get("endpoint")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        bucket: body
            .get("bucket")
            .and_then(|v| v.as_str())
            .unwrap_or("pks-db")
            .to_string(),
        prefix: body
            .get("prefix")
            .and_then(|v| v.as_str())
            .unwrap_or("cold")
            .to_string(),
        region: body
            .get("region")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        access_key_id: body
            .get("access_key_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        secret_access_key: body
            .get("secret_access_key")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        allow_http: body
            .get("allow_http")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    }
}

/// GET /api/storage/stats — 冷层统计
///
/// 遍历 PaxBackend 所有表，聚合 tiered stats（Hot/Warm/Cold 块数、内存占用、
/// demotion/promotion/eviction 累计次数、memory_saved）。
///
/// **注意**：仅 PaxBackend 暴露 tiered_stats；若底层存储不是 PaxBackend（如测试 mock），
/// 返回 501 Not Implemented。
pub fn handle_storage_stats(server: &McpServer) -> BoxRes {
    let storage = server.db.storage();

    let pax = match storage.as_any().downcast_ref::<PaxBackend>() {
        Some(p) => p,
        None => {
            return Ok(json_response(
                StatusCode::NOT_IMPLEMENTED,
                &err("当前存储后端不支持分层统计（需 PaxBackend）"),
            ));
        }
    };

    // 读取冷层后端配置（从运行时配置而非 TOML）
    let cfg = match server.db.export_config() {
        Ok(c) => c,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export_config: {e}")),
            ));
        }
    };

    // cold_tier 枚举 → 字符串
    let cold_tier_str = serde_json::to_value(&cfg.storage.cold_tier)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| format!("{:?}", cfg.storage.cold_tier));

    // GC 是否启用：cold_tier 非 memory 类即认为 GC 有意义
    let gc_enabled = cold_tier_str != "memory";

    // 遍历所有表，聚合 tiered stats
    let mut per_table = Vec::new();
    let mut totals = AggregatedStats::default();

    let table_names = match storage.list_tables() {
        Ok(names) => names,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("list_tables: {e}")),
            ));
        }
    };

    for table_name in &table_names {
        if let Some(ts) = pax.tiered_stats(table_name) {
            let table_stats = json!({
                "table": table_name,
                "hot_blocks": ts.hot_blocks,
                "warm_blocks": ts.warm_blocks,
                "cold_blocks": ts.cold_blocks,
                "hot_memory": ts.hot_memory,
                "warm_memory": ts.warm_memory,
                "demotions": ts.demotions,
                "promotions": ts.promotions,
                "evictions": ts.evictions,
                "memory_saved": ts.memory_saved,
            });
            per_table.push(table_stats);

            totals.hot_blocks += ts.hot_blocks;
            totals.warm_blocks += ts.warm_blocks;
            totals.cold_blocks += ts.cold_blocks;
            totals.hot_memory += ts.hot_memory;
            totals.warm_memory += ts.warm_memory;
            totals.demotions += ts.demotions;
            totals.promotions += ts.promotions;
            totals.evictions += ts.evictions;
            totals.memory_saved += ts.memory_saved;
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "cold_tier": cold_tier_str,
            "cold_gc_enabled": gc_enabled,
            "table_count": per_table.len(),
            "totals": {
                "hot_blocks": totals.hot_blocks,
                "warm_blocks": totals.warm_blocks,
                "cold_blocks": totals.cold_blocks,
                "hot_memory": totals.hot_memory,
                "warm_memory": totals.warm_memory,
                "demotions": totals.demotions,
                "promotions": totals.promotions,
                "evictions": totals.evictions,
                "memory_saved": totals.memory_saved,
            },
            "per_table": per_table,
        })),
    ))
}

/// POST /api/storage/test — 测试对象存储连接可达性
///
/// 请求体：
/// ```json
/// { "backend": "s3", "endpoint": "...", "bucket": "...",
///   "prefix": "cold", "region": "us-east-1",
///   "access_key_id": "...", "secret_access_key": "...",
///   "allow_http": false }
/// ```
///
/// 构造 `ObjectStoreBlockPersistence` 并调 `list_blocks("__test__")`：
/// 连接正常 → 返回空 Vec（表不存在不报错）；连接失败 → 返回错误信息。
///
/// **凭据安全**：此端点接收的凭据仅用于一次性连接测试，不存储、不落盘。
#[cfg(feature = "object-store")]
pub async fn handle_storage_test<B>(req: Request<B>, _server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let cfg = parse_object_store_config(&body);

    use crate::storage::tiered_store::BlockPersistence;
    use crate::storage::tiered_store::backends::ObjectStoreBlockPersistence;

    let backend = match ObjectStoreBlockPersistence::from_config(&cfg) {
        Ok(b) => b.into_arc(),
        Err(e) => {
            return Ok(json_response(
                StatusCode::OK,
                &ok(json!({
                    "ok": false,
                    "error": format!("storage backend construction failed: {e}"),
                    "detail": "from_config 构造失败，通常是配置参数错误（如 backend 名称不支持）",
                })),
            ));
        }
    };

    // 测试连接：list_blocks 对一个不存在的表名，验证可达性
    // list_blocks 返回空 Vec 表示连接成功（表/路径不存在不报错）
    match backend.list_blocks("__connection_test__") {
        Ok(blocks) => Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "ok": true,
                "message": format!("connection ok (list returned {} test objects)", blocks.len()),
                "backend": cfg.backend,
                "bucket": cfg.bucket,
                "prefix": cfg.prefix,
            })),
        )),
        Err(e) => Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "ok": false,
                "error": format!("connection test failed: {e}"),
                "detail": "对象存储可达但 list 操作失败，检查 bucket/prefix 权限或 endpoint 正确性",
            })),
        )),
    }
}

// ─── 内部辅助 ───

#[derive(Default)]
struct AggregatedStats {
    hot_blocks: usize,
    warm_blocks: usize,
    cold_blocks: usize,
    hot_memory: usize,
    warm_memory: usize,
    demotions: u64,
    promotions: u64,
    evictions: u64,
    memory_saved: usize,
}
