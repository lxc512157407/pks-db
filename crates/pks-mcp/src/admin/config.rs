/// Admin API - 配置管理
///
/// 端点：
///  - GET  /api/config         — 读取当前运行时配置（含存储后端实际值）
///  - PUT  /api/config         — 校验 + 热切换 + 可选落盘
///  - POST /api/config/reload  — 从磁盘 pks.toml 重载配置
///
/// 复用 `PksDb::export_config()` / `update_config()` / `PksConfig::load()` / `save()`，
/// 不重复实现配置解析与校验逻辑。
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use crate::config::PksConfig;
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use super::{err, ok};

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

/// 配置文件路径：优先环境变量 `PKS_CONFIG_PATH`，否则当前目录 `pks.toml`
pub(crate) fn config_path() -> std::path::PathBuf {
    std::env::var("PKS_CONFIG_PATH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::path::PathBuf::from("pks.toml"))
}

/// GET /api/config — 读取当前运行时配置
///
/// 使用 `export_config()` 而非 `config()`，因为前者会用存储后端的
/// 实际 getter 覆盖 bitcask 段，并从 registry 推导 plugins 开关，
/// 反映真实运行状态而非最初设置值。
pub fn handle_get_config(server: &McpServer) -> BoxRes {
    let cfg = match server.db.export_config() {
        Ok(c) => c,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export_config: {}", e)),
            ));
        }
    };

    let path = config_path();
    let value = match serde_json::to_value(&cfg) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("Serialize config: {}", e)),
            ));
        }
    };

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "config": value,
            "file": {
                "path": path.display().to_string(),
                "exists": path.exists(),
            }
        })),
    ))
}

/// PUT /api/config — 应用新配置
///
/// 请求体：
/// ```json
/// { "config": { ...PksConfig... }, "persist": true }
/// ```
/// 兼容旧格式：直接传 PksConfig（此时 persist 默认 false）。
///
/// `persist: true` 时会把配置写入 `pks.toml`，使其在重启后仍生效。
pub async fn handle_put_config<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    // 1.3 审计身份与 1.4 B 类门决策须在 body 消费前提取（into_body 后 req 不复存在）
    let agent_id = crate::mcp::http::extract_agent_id(&req);
    let admin_decision = crate::mcp::http_security::admin_gate(&req);

    // P0 收口（codeview 2026-09-29）：原实现无任何上限 collect——dev 模式或
    // 任一持 Key 调用方用 chunked 慢速流灌大 body 即可 OOM 进程。
    // 流中封顶（32MB，与协议端点同限）。
    let collected = match crate::mcp::http::collect_capped(
        req.into_body(),
        crate::mcp::http::MAX_BODY_BYTES,
    )
    .await
    {
        Ok(b) => b,
        Err(_) => {
            return Ok(json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                &err(&format!(
                    "Body read error or exceeds {} bytes",
                    crate::mcp::http::MAX_BODY_BYTES
                )),
            ));
        }
    };

    let body: serde_json::Value = match serde_json::from_slice(&collected) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {}", e)),
            ));
        }
    };

    // 支持 { config, persist } 包装格式与裸 PksConfig 两种输入
    let (cfg_value, persist) = match body.get("config") {
        Some(c) => (
            c.clone(),
            body.get("persist")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        ),
        None => (body, false),
    };

    let new_cfg: PksConfig = match serde_json::from_value(cfg_value) {
        Ok(c) => c,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid config: {}", e)),
            ));
        }
    };

    // plan26 1.3：字段级 diff（审计输入，旧值取运行时快照而非磁盘默认）
    // plan26 1.4：B 类（安全类）字段变更需管理员凭证（admin_gate 三态决策）
    let old_cfg = server
        .db
        .export_config()
        .unwrap_or_else(|_| server.db.config().as_ref().clone());
    let changes = crate::config::diff_config_fields(&old_cfg, &new_cfg);
    let b_class: Vec<&str> = changes
        .iter()
        .filter(|c| is_b_class_field(&c.field))
        .map(|c| c.field.as_str())
        .collect();
    if !b_class.is_empty() {
        match admin_decision {
            crate::mcp::http_security::AdminGateDecision::Allow => {}
            crate::mcp::http_security::AdminGateDecision::DevAllowed => {
                tracing::warn!(
                    fields = ?b_class,
                    "dev mode (no API key configured): class-B config changes allowed"
                );
            }
            crate::mcp::http_security::AdminGateDecision::Deny(msg) => {
                return Ok(json_response(
                    StatusCode::FORBIDDEN,
                    &err(&format!("{} (blocked fields: {})", msg, b_class.join(", "))),
                ));
            }
        }
    }

    // 热切换（内部已调用 validate + apply_config_diff：增量应用 + 失败收集）
    let report = match server.db.update_config(new_cfg) {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Apply failed: {}", e)),
            ));
        }
    };

    // plan26 1.3：配置变更入审计线（fail-open；部分失败也记录，result 区分）
    let _ = server.db.executor.audit_manager.record_config_change(
        &agent_id,
        serde_json::to_value(&changes).unwrap_or(serde_json::Value::Null),
        if report.failed.is_empty() {
            "success"
        } else {
            "partial_failure"
        },
        None, // ip 已在访问记录线（route_admin_api 对每个 /api 请求记 client_addr）
    );

    // 可选落盘
    let mut persisted = false;
    let mut persist_error: Option<String> = None;
    if persist {
        let path = config_path();
        match server.db.export_config() {
            Ok(cfg) => match cfg.save(&path) {
                Ok(()) => persisted = true,
                Err(e) => persist_error = Some(format!("{}", e)),
            },
            Err(e) => persist_error = Some(format!("export: {}", e)),
        }
    }

    // 部分失败也返回 200（整体请求已生效），报告里带已应用/失败/未接线清单
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "applied": !report.applied.is_empty(),
            "applied_fields": report.applied,
            "failed_fields": report.failed,
            "unwired_sections": report.unwired_sections,
            "persisted": persisted,
            "persist_error": persist_error,
        })),
    ))
}

/// POST /api/config/reload — 从磁盘 pks.toml 重载配置
///
/// 若配置文件不存在，返回 404 并提示先用 PUT + persist 生成。
/// B 类字段（安全类）同样过管理员门：从磁盘重载也可能改安全配置（plan26 1.4）。
pub fn handle_reload_config<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let agent_id = crate::mcp::http::extract_agent_id(&req);
    let admin_decision = crate::mcp::http_security::admin_gate(&req);
    let path = config_path();

    if !path.exists() {
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!(
                "Config file not found: {} (use PUT /api/config with persist=true to create it)",
                path.display()
            )),
        ));
    }

    // PksConfig::load 内部会做 fill_defaults + apply_env_overrides
    let cfg = match PksConfig::load(&path) {
        Ok(c) => c,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Load {}: {}", path.display(), e)),
            ));
        }
    };

    // 1.4：reload 同样过 B 类门 + 1.3 审计（与 PUT 同一管控语义）
    let old_cfg = server
        .db
        .export_config()
        .unwrap_or_else(|_| server.db.config().as_ref().clone());
    let changes = crate::config::diff_config_fields(&old_cfg, &cfg);
    let b_class: Vec<&str> = changes
        .iter()
        .filter(|c| is_b_class_field(&c.field))
        .map(|c| c.field.as_str())
        .collect();
    if !b_class.is_empty() {
        match admin_decision {
            crate::mcp::http_security::AdminGateDecision::Allow => {}
            crate::mcp::http_security::AdminGateDecision::DevAllowed => {
                tracing::warn!(
                    fields = ?b_class,
                    "dev mode (no API key configured): class-B config changes allowed"
                );
            }
            crate::mcp::http_security::AdminGateDecision::Deny(msg) => {
                return Ok(json_response(
                    StatusCode::FORBIDDEN,
                    &err(&format!("{} (blocked fields: {})", msg, b_class.join(", "))),
                ));
            }
        }
    }

    if let Err(e) = server.db.update_config(cfg) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Apply reloaded config: {}", e)),
        ));
    }

    let _ = server.db.executor.audit_manager.record_config_change(
        &agent_id,
        serde_json::to_value(&changes).unwrap_or(serde_json::Value::Null),
        "success",
        None,
    );

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "reloaded": true,
            "path": path.display().to_string(),
        })),
    ))
}

/// B 类（安全类）字段判定（plan26 分类学附录 A：安全段整体 + 加密开关 + RLS）。
///
/// 前缀匹配而非全枚举：security 段新增字段默认纳入管控（安全面宁可过严）。
/// `bitcask.enable_encryption`/`crypto_provider` 影响静态数据保护，同属 B 类。
fn is_b_class_field(field: &str) -> bool {
    field.starts_with("security.")
        || field == "bitcask.enable_encryption"
        || field == "bitcask.crypto_provider"
}

#[cfg(test)]
mod config_handler_tests {
    use super::*;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;

    fn server() -> McpServer {
        McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
    }

    #[tokio::test]
    async fn get_config_returns_envelope() {
        let resp = handle_get_config(&server()).expect("get config");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b.to_bytes()).unwrap();
        assert!(v["data"].is_object(), "配置对象: {v}");
    }

    #[tokio::test]
    async fn put_config_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("PUT")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_put_config(req, &server()).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "空体拒: {}",
            resp.status()
        );
    }
}
