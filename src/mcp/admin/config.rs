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
fn config_path() -> std::path::PathBuf {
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
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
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

    // 热切换（内部已调用 validate + apply_config）
    if let Err(e) = server.db.update_config(new_cfg) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Apply failed: {}", e)),
        ));
    }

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

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "applied": true,
            "persisted": persisted,
            "persist_error": persist_error,
        })),
    ))
}

/// POST /api/config/reload — 从磁盘 pks.toml 重载配置
///
/// 若配置文件不存在，返回 404 并提示先用 PUT + persist 生成。
pub fn handle_reload_config(server: &McpServer) -> BoxRes {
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

    if let Err(e) = server.db.update_config(cfg) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Apply reloaded config: {}", e)),
        ));
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "reloaded": true,
            "path": path.display().to_string(),
        })),
    ))
}
