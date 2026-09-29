//! Admin API：配置快照与漂移对比（plan26 阶段 5）。
//!
//! - `GET  /api/config/snapshot` — 导出当前运行时配置为带元数据的 JSON 快照
//!   （不是 pks.toml 的原样副本：快照锚定的是运行时状态，含热切换后的值）
//! - `POST /api/config/snapshot` — 导入快照：`{snapshot, apply?}`。
//!   `apply=false`（默认）只做校验 + 逐字段 diff 预览；`apply=true` 走
//!   `PUT /api/config` 同一条 update_config 链（分类管控/审计/B 类门全继承）
//! - `GET  /api/config/drift`    — 三层漂移对比：toml（磁盘重读） vs
//!   toml+env（env 覆盖后的磁盘态） vs runtime（当前快照）。回答"改了
//!   pks.toml 没重启差在哪 / env 覆盖了什么 / 热切换改了什么没落盘"

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use super::{config::config_path, err, ok};

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

/// 快照格式版本（未来字段演进时导入端拒绝旧版而非猜错）
const SNAPSHOT_FORMAT_VERSION: u32 = 1;

/// GET /api/config/snapshot — 导出运行时配置快照
///
/// 快照 = 运行时生效配置（export_config）+ 元数据（版本/时间/格式）。
/// 元数据里的 default_* 仅供导入端人工比对，导入不依赖。
pub fn handle_get_snapshot(server: &McpServer) -> BoxRes {
    let cfg = match server.db.export_config() {
        Ok(c) => c,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export_config: {}", e)),
            ));
        }
    };
    let config = match serde_json::to_value(&cfg) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("serialize: {}", e)),
            ));
        }
    };
    let toml_exists = config_path().exists();
    let data = json!({
        "snapshot_format_version": SNAPSHOT_FORMAT_VERSION,
        "pks_version": env!("CARGO_PKG_VERSION"),
        // Unix 秒（与审计线时间戳同口径）
        "created_at_unix": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        "toml_file_exists": toml_exists,
        "config": config,
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// JSON 值相等判定（flatten_diff 用）。
///
/// f64 特例：serde_json 默认（非 arbitrary_precision）模式下浮点序列化走
/// ryu 最短表示、反序列化走快速解析，往返可能差 1 ULP——配置语义里这是
/// 假差异（如 hnsw.level_mult = 1/ln(16) 的位级尾差）。对两个浮点数做
/// ±1 ULP 容差比较，其余类型严格相等。
fn json_eq(a: &Value, b: &Value) -> bool {
    if let (Some(af), Some(bf)) = (a.as_f64(), b.as_f64()) {
        // 仅当两侧都是浮点可表示（整数也会命中 as_f64——先排除一侧整型一侧
        // 浮点的混合：整数值走严格相等，避免 2 == 2.0000000001 被容差放行）
        if a.is_f64() && b.is_f64() {
            if af == bf {
                return true;
            }
            let ulp = af.abs().max(bf.abs()).next_up() - af.abs().max(bf.abs());
            return (af - bf).abs() <= ulp;
        }
    }
    a == b
}

/// 递归 diff 两棵 JSON 配置树，输出扁平 `字段路径 → {ours, theirs}` 差异表。
fn flatten_diff(prefix: &str, ours: &Value, theirs: &Value, out: &mut Vec<Value>) {
    match (ours, theirs) {
        (Value::Object(o), Value::Object(t)) => {
            let mut keys: Vec<&String> = o.keys().chain(t.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                match (o.get(k), t.get(k)) {
                    (Some(ov), Some(tv)) => {
                        if ov.is_object() && tv.is_object() {
                            flatten_diff(&path, ov, tv, out);
                        } else if !json_eq(ov, tv) {
                            out.push(json!({ "field": path, "current": ov, "snapshot": tv }));
                        }
                    }
                    // 快照缺字段（旧版本快照导入新版服务端）：报差异而非静默保留
                    (Some(ov), None) => {
                        out.push(json!({
                            "field": path,
                            "current": ov,
                            "snapshot": null,
                            "note": "field missing in snapshot",
                        }));
                    }
                    // 当前缺字段（快照多出的字段）：导入会补上
                    (None, Some(tv)) => {
                        out.push(json!({
                            "field": path,
                            "current": null,
                            "snapshot": tv,
                            "note": "new field from snapshot",
                        }));
                    }
                    (None, None) => unreachable!("key from one of the maps"),
                }
            }
        }
        // 顶层恒为对象（PksConfig 序列化）；非对象分支不发生
        _ => out.push(json!({ "field": prefix, "current": ours, "snapshot": theirs })),
    }
}

/// POST /api/config/snapshot — 导入快照（预览或应用）
///
/// Body: `{ "snapshot": <GET 返回的快照对象或内嵌 config>, "apply": bool? }`
/// 接受完整快照（带 snapshot_format_version）或裸 PksConfig 两种输入。
pub async fn handle_post_snapshot<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    // P0 收口（codeview 2026-09-29）：原实现无任何上限 collect——单请求灌
    // 大 body 即可 OOM 进程。Limited 流中封顶（32MB，与协议端点同限）。
    let collected = match http_body_util::Limited::new(
        req.into_body(),
        crate::mcp::http::MAX_BODY_BYTES,
    )
    .collect()
    .await
    {
        Ok(c) => c.to_bytes(),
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
    let body: Value = match serde_json::from_slice(&collected) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {}", e)),
            ));
        }
    };
    let apply = body.get("apply").and_then(|v| v.as_bool()).unwrap_or(false);

    // 输入归一：完整快照取 config 字段，裸输入整体当 config
    let cfg_value = match body.get("snapshot") {
        Some(s) => match s.get("config") {
            Some(c) => c.clone(),
            None => s.clone(), // 裸 PksConfig
        },
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("missing 'snapshot' field"),
            ));
        }
    };
    // 格式版本检查：只拒绝不认识的更高版本（旧版快照可导入——字段缺失走 diff 报告）
    if let Some(v) = body
        .get("snapshot")
        .and_then(|s| s.get("snapshot_format_version"))
    {
        match v.as_u64() {
            Some(n) if n as u32 > SNAPSHOT_FORMAT_VERSION => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!(
                        "snapshot format version {} is newer than supported {}",
                        n, SNAPSHOT_FORMAT_VERSION
                    )),
                ));
            }
            Some(_) => {}
            None => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err("snapshot_format_version must be an integer"),
                ));
            }
        }
    }

    let incoming: crate::config::PksConfig = match serde_json::from_value(cfg_value) {
        Ok(c) => c,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid config in snapshot: {}", e)),
            ));
        }
    };
    // 校验先行（与 PUT /api/config 同一道 validate 门）
    if let Err(e) = incoming.validate() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Snapshot config invalid: {}", e)),
        ));
    }

    // 预览 diff：当前运行时 vs 快照
    let current = match server.db.export_config() {
        Ok(c) => c,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export_config: {}", e)),
            ));
        }
    };
    let mut diff = Vec::new();
    if let (Ok(c), Ok(n)) = (
        serde_json::to_value(&current),
        serde_json::to_value(&incoming),
    ) {
        flatten_diff("", &c, &n, &mut diff);
    }

    if !apply {
        return Ok(json_response(
            StatusCode::OK,
            &ok(json!({
                "applied": false,
                "changed_fields": diff.len(),
                "diff": diff,
                "message": "preview only; POST again with apply=true to import",
            })),
        ));
    }

    // 应用：复用 update_config（增量 diff + 分类管控 + 失败收集 + 快照回写）。
    // 审计线沿用 record_config_change（handler 层，与 PUT /api/config 同归属）。
    let agent_id = "config-snapshot-import";
    let changes: Vec<Value> = diff
        .iter()
        .map(|d| {
            json!({
                "field": d.get("field"),
                "old_value": d.get("current"),
                "new_value": d.get("snapshot"),
            })
        })
        .collect();
    let report = match server.db.update_config(incoming) {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Apply failed: {}", e)),
            ));
        }
    };
    let _ = server.db.executor.audit_manager.record_config_change(
        agent_id,
        serde_json::to_value(&changes).unwrap_or(Value::Null),
        if report.failed.is_empty() {
            "success"
        } else {
            "partial_failure"
        },
        None,
    );

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "applied": true,
            "changed_fields": diff.len(),
            "applied_fields": report.applied,
            "failed_fields": report.failed,
            "unwired_sections": report.unwired_sections,
            "message": "snapshot imported via update_config; persist via PUT /api/config \
                        if you want it to survive restart",
        })),
    ))
}

/// GET /api/config/drift — 三层漂移对比
///
/// 三层快照：
/// - `toml`：磁盘 pks.toml 重读（fill_defaults 后、env 覆盖前）
/// - `toml_env`：磁盘重读 + env 覆盖（= "若现在重启会得到的配置"）
/// - `runtime`：当前运行快照（含热切换）
///
/// 输出两组扁平 diff：`env_overrides`（toml vs toml_env = env 层覆盖了什么）、
/// `runtime_drift`（toml_env vs runtime = 重启会丢什么/得到什么——热切换未
/// 落盘的字段在这里现形）。
pub fn handle_drift(server: &McpServer) -> BoxRes {
    let path = config_path();
    let toml_layer = crate::config::PksConfig::load_without_env(&path);
    let toml_env_layer = crate::config::PksConfig::load(&path);
    let runtime_layer = server.db.export_config();

    let (toml_v, toml_env_v) = match (toml_layer, toml_env_layer) {
        (Ok(t), Ok(te)) => match (serde_json::to_value(&t), serde_json::to_value(&te)) {
            (Ok(tv), Ok(tev)) => (Some(tv), Some(tev)),
            _ => (None, None),
        },
        _ => (None, None),
    };
    let runtime_v = runtime_layer
        .ok()
        .and_then(|r| serde_json::to_value(&r).ok());

    // pks.toml 不存在或不可解析：诚实返回不可对比，不虚构层
    let (Some(toml_v), Some(toml_env_v), Some(runtime_v)) = (toml_v, toml_env_v, runtime_v) else {
        let data = json!({
            "comparable": false,
            "toml_file_exists": path.exists(),
            "message": "pks.toml missing or unparsable; toml/toml_env layers \
                        unavailable, drift comparison skipped",
        });
        return Ok(json_response(StatusCode::OK, &ok(data)));
    };

    let mut env_overrides = Vec::new();
    flatten_diff("", &toml_v, &toml_env_v, &mut env_overrides);
    let mut runtime_drift = Vec::new();
    flatten_diff("", &toml_env_v, &runtime_v, &mut runtime_drift);

    let data = json!({
        "comparable": true,
        "toml_file_exists": true,
        "env_overrides": env_overrides,
        "runtime_drift": runtime_drift,
        "notes": "env_overrides = fields the environment layer overrides on top of \
                  pks.toml; runtime_drift = live runtime vs toml+env (fields changed \
                  by hot-swap and not persisted — these revert on restart)",
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

#[cfg(test)]
mod snapshot_handler_tests {
    use super::*;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;

    fn server() -> McpServer {
        McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
    }

    #[tokio::test]
    async fn get_snapshot_returns_envelope() {
        let resp = handle_get_snapshot(&server()).expect("get snapshot");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b.to_bytes()).unwrap();
        assert!(v["data"].is_object(), "{v}");
    }

    #[tokio::test]
    async fn drift_returns_envelope() {
        let resp = handle_drift(&server()).expect("drift");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b.to_bytes()).unwrap();
        assert!(v["data"].is_object(), "{v}");
    }

    #[tokio::test]
    async fn post_snapshot_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("POST")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_post_snapshot(req, &server()).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "空体拒: {}",
            resp.status()
        );
    }
}
