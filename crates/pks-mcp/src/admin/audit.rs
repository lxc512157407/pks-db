//! Admin API：审计日志状态与链校验（plan26 3.9）。
//!
//! GET  /api/audit/status —— 审计表计数 + 构建期 retention 配置只读展示
//!                           （C 类：retention_days/archive_dir/gc_interval_secs
//!                           在引擎构造时 move 进 GC 线程，重启才能改）。
//! POST /api/audit/verify —— 人工触发 SM3 哈希链完整性校验（WORM 证据链）。
//!
//! GET  /api/audit        —— 审计日志列表查询（limit/table 过滤；自 import.rs
//!                           收编——handler 零 datafusion 依赖，不应随
//!                           datafusion-integration feature 门控，否则未启用
//!                           该 feature 的部署形态审计不可见）。
//!
//! 分类定案（前置核验 2026-08-22）：retention GC 的引擎接线**已存在**
//! （engine/config.rs retention_from_config → attach_storage_with_retention
//! → start_retention_gc 后台线程），但为构建期接线——运行时改 audit 段
//! 在 apply_config_diff 被明确拒绝（class-C），本模块不提供热调端点。

use super::ok;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

/// GET /api/audit/status
pub fn handle_audit_status(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let mgr = &server.db.executor.audit_manager;
    let cfg_holder = server.db.config();
    let audit_cfg = &cfg_holder.as_ref().audit;
    let data = json!({
        "total": mgr.audit_log_count(),
        "retention": {
            "retention_days": audit_cfg.retention_days,
            "archive_dir": audit_cfg.archive_dir,
            "gc_interval_secs": audit_cfg.gc_interval_secs,
            "gc_check_interval_secs": audit_cfg.gc_check_interval_secs,
            "gc_trigger_ratio": audit_cfg.gc_trigger_ratio,
            "gc_low_watermark_ratio": audit_cfg.gc_low_watermark_ratio,
            "channel_capacity": audit_cfg.channel_capacity,
            "enabled": audit_cfg.retention_days > 0 || audit_cfg.max_entries > 0,
        },
        "audit_enabled": audit_cfg.enabled,
        "notes": "retention/gc params are build-time (class-C, moved into the GC thread at engine start, restart to change); verify endpoint checks the SM3 hash chain (WORM evidence)",
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// POST /api/audit/verify —— SM3 哈希链完整性校验。
///
/// 三态：intact（校验通过）/ broken（数据断裂，报首断裂点）/
/// unavailable（storage 未 attach 的降级模式——非数据问题，单独标识）。
pub fn handle_audit_verify(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let mgr = &server.db.executor.audit_manager;
    let checked = mgr.audit_log_count();
    match mgr.verify_audit_chain() {
        Ok(()) => Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "chain_intact": true,
                "checked": checked,
                "message": "audit SM3 hash chain verified: no tampering detected",
            })),
        )),
        Err(msg) => {
            // 降级模式（storage 未 attach）≠ 链断裂：区分三态防误导。
            // 判据锚定 executor 侧模板（audit_log/manager_query.rs）双 locale
            // 形态：zh_CN 下经目录渲染为"审计 storage 未 attach，无法校验"，
            // En 下为英文模板原文——两个子串都查（凭记忆只写单侧 = 必错）。
            let unavailable =
                msg.contains("audit storage not attached") || msg.contains("未 attach");
            if unavailable {
                Ok(json_response(
                    StatusCode::OK,
                    &ok(json!({
                        "chain_intact": true,
                        "checked": 0,
                        "unavailable": true,
                        "message": "audit storage not attached (degraded mode): nothing to verify",
                    })),
                ))
            } else {
                Ok(json_response(
                    StatusCode::OK,
                    &ok(json!({
                        "chain_intact": false,
                        "checked": checked,
                        "first_break": msg,
                        "message": "audit hash chain broken: first mismatch reported",
                    })),
                ))
            }
        }
    }
}

/// query string 解析（与 import/foreign.rs/export.rs 同款本地副本）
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

/// GET /api/audit
///
/// 查询审计日志（最近 N 条，按时间倒序）。
///
/// 查询参数：
/// - `limit`: 最大返回条数，默认 100
/// - `table`: 按表名过滤（可选）
pub async fn handle_audit_list<B>(
    req: Request<B>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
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
