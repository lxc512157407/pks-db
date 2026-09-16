/// Admin API — 分布式集群状态
///
/// 端点：
///   GET /api/cluster — 集群拓扑、Leader、Term、节点列表
///   GET /api/cluster/nodes — 计算节点列表（serving + all）
///   POST /api/cluster/scale — 调整目标计算节点数
///   POST /api/cluster/drain — 优雅停止单个计算节点
///   POST /api/cluster/backup — 集群级快照备份（各 shard snapshot → 目录）
///   POST /api/cluster/restore — 从备份目录恢复集群状态
///
/// 复用已有的 DistributedRuntime 内部 API（coordinator.stats()），
/// 不引入新逻辑，仅做 HTTP 暴露。
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use super::err;
use super::ok;

/// GET /api/cluster — 集群状态
pub fn handle_cluster_info(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    #[cfg(feature = "distributed")]
    {
        if let Some(ref rt) = server.db.distributed {
            let coord = &rt.coordinator;
            let stats = coord.stats();

            // 节点列表
            let nodes: Vec<serde_json::Value> = stats
                .match_index
                .keys()
                .map(|id| json!({ "id": id.0 }))
                .collect();

            let data = json!({
                "enabled": true,
                "role": format!("{:?}", stats.role),
                "is_leader": stats.role.is_leader(),
                "is_single_node": stats.is_single_node,
                "current_term": stats.current_term,
                "commit_index": stats.commit_index,
                "next_log_index": stats.next_log_index,
                "known_leader": stats.is_single_node.then(|| json!("self")),
                "read_mode": format!("{:?}", rt.read_mode()),
                "peer_count": nodes.len(),
                "peers": nodes,
            });

            return Ok(json_response(StatusCode::OK, &ok(data)));
        }
    }

    // distributed feature 未启用或未配置集群
    let data = json!({
        "enabled": false,
        "message": "分布式模式未启用（需编译时 --features distributed 并配置集群）",
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// GET /api/cluster/nodes — 计算节点列表
///
/// 返回 serving_nodes() + all_nodes()，用于 dashboard 展示集群拓扑。
pub fn handle_cluster_nodes(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    #[cfg(feature = "distributed")]
    {
        if let Some(ref scaler) = server.db.cluster_scaler {
            let serving = scaler.serving_nodes();
            let all = scaler.all_nodes();

            let serving_json: Vec<serde_json::Value> = serving
                .iter()
                .map(|d| {
                    json!({
                        "node_id": d.node_id.0,
                        "rpc_addr": format!("{}", d.rpc_addr),
                        "role": format!("{:?}", d.role),
                        "state": format!("{:?}", d.state),
                        "start_ts": d.start_ts,
                        "request_count": d.request_count(),
                        "last_heartbeat": d.last_heartbeat(),
                    })
                })
                .collect();

            let all_json: Vec<serde_json::Value> = all
                .iter()
                .map(|d| {
                    json!({
                        "node_id": d.node_id.0,
                        "rpc_addr": format!("{}", d.rpc_addr),
                        "role": format!("{:?}", d.role),
                        "state": format!("{:?}", d.state),
                        "start_ts": d.start_ts,
                        "request_count": d.request_count(),
                        "last_heartbeat": d.last_heartbeat(),
                    })
                })
                .collect();

            let data = json!({
                "serving": serving_json,
                "all": all_json,
                "target_count": scaler.target_count(),
                "serving_count": serving.len(),
            });

            return Ok(json_response(StatusCode::OK, &ok(data)));
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "serving": [],
            "all": [],
            "target_count": 0,
            "serving_count": 0,
            "message": "ClusterScaler 未启用",
        })),
    ))
}

/// POST /api/cluster/scale — 调整目标计算节点数
///
/// Body: { "target": N }
pub async fn handle_cluster_scale<B>(
    req: Request<B>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error>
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

    let target = match body.get("target").and_then(|v| v.as_u64()) {
        Some(t) => t as usize,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Missing or invalid 'target' field"),
            ));
        }
    };

    #[cfg(feature = "distributed")]
    {
        if let Some(ref scaler) = server.db.cluster_scaler {
            scaler.set_target_count(target);
            return Ok(json_response(
                StatusCode::OK,
                &ok(json!({
                    "target": target,
                    "message": format!("target node count adjusted to {}", target),
                })),
            ));
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "target": target,
            "message": "ClusterScaler 未启用，配置已记录但不生效",
        })),
    ))
}

/// POST /api/cluster/drain — 优雅停止单个计算节点
///
/// Body: { "node_id": N }
pub async fn handle_cluster_drain<B>(
    req: Request<B>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error>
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

    let node_id = match body.get("node_id").and_then(|v| v.as_u64()) {
        Some(id) => crate::distributed::types::NodeId::new(id),
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Missing or invalid 'node_id' field"),
            ));
        }
    };

    #[cfg(feature = "distributed")]
    {
        if let Some(ref scaler) = server.db.cluster_scaler {
            match scaler.drain_node(node_id) {
                Ok(_) => {
                    return Ok(json_response(
                        StatusCode::OK,
                        &ok(json!({
                            "node_id": node_id.0,
                            "message": format!("node {} draining started", node_id.0),
                        })),
                    ));
                }
                Err(e) => {
                    return Ok(json_response(
                        StatusCode::NOT_FOUND,
                        &err(&format!("drain_node failed: {}", e)),
                    ));
                }
            }
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "node_id": node_id.0,
            "message": "ClusterScaler 未启用",
        })),
    ))
}

/// POST /api/cluster/backup — 集群级快照备份
///
/// Body: { "path": "/data/backup/cluster_20260809" }
///
/// 对每个 shard 的 Leader 调 create_snapshot，序列化写到目录。
/// 备份是本地 Leader 视图：仅备份本节点已知的 shard coordinator。
pub async fn handle_cluster_backup<B>(
    req: Request<B>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error>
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

    let path = match body.get("path").and_then(|v| v.as_str()) {
        Some(p) => p,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Missing or invalid 'path' field"),
            ));
        }
    };
    // 🟠-18.104: 路径遍历防护——拒绝 .. / null / 绝对路径
    if let Err(e) = crate::protocol::validate::validate_dir_path(path) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Invalid path: {}", e)),
        ));
    }

    #[cfg(feature = "distributed")]
    {
        if let Some(ref rt) = server.db.distributed {
            match rt.cluster_backup(std::path::Path::new(path)) {
                Ok(_) => {
                    return Ok(json_response(
                        StatusCode::OK,
                        &ok(json!({
                            "path": path,
                            "message": format!("cluster backup written to {}", path),
                        })),
                    ));
                }
                Err(e) => {
                    return Ok(json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &err(&format!("cluster_backup failed: {}", e)),
                    ));
                }
            }
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "path": path,
            "message": "分布式模式未启用（需编译时 --features distributed 并初始化集群）",
        })),
    ))
}

/// POST /api/cluster/restore — 从备份目录恢复集群状态
///
/// Body: { "path": "/data/backup/cluster_20260809" }
///
/// 从目录读各 shard 的 snapshot 并调 restore_snapshot 重建状态机。
/// 仅恢复本地已注册的 shard；manifest 声明的文件缺失会报错。
pub async fn handle_cluster_restore<B>(
    req: Request<B>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error>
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

    let path = match body.get("path").and_then(|v| v.as_str()) {
        Some(p) => p,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Missing or invalid 'path' field"),
            ));
        }
    };
    // 🟠-18.104: 路径遍历防护——拒绝 .. / null / 绝对路径
    if let Err(e) = crate::protocol::validate::validate_dir_path(path) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Invalid path: {}", e)),
        ));
    }

    #[cfg(feature = "distributed")]
    {
        if let Some(ref rt) = server.db.distributed {
            match rt.cluster_restore(std::path::Path::new(path)) {
                Ok(_) => {
                    return Ok(json_response(
                        StatusCode::OK,
                        &ok(json!({
                            "path": path,
                            "message": format!("cluster state restored from {}", path),
                        })),
                    ));
                }
                Err(e) => {
                    return Ok(json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &err(&format!("cluster_restore failed: {}", e)),
                    ));
                }
            }
        }
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "path": path,
            "message": "分布式模式未启用（需编译时 --features distributed 并初始化集群）",
        })),
    ))
}

#[cfg(test)]
mod cluster_handler_tests {
    use super::*;
    use http_body_util::{BodyExt, Full};
    use hyper::body::Bytes;

    fn server() -> McpServer {
        McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
    }

    #[tokio::test]
    async fn cluster_info_returns_payload() {
        let resp = handle_cluster_info(&server()).expect("info");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b.to_bytes()).unwrap();
        assert!(v["data"].is_object(), "{v}");
    }

    #[tokio::test]
    async fn cluster_nodes_returns_list() {
        let resp = handle_cluster_nodes(&server()).expect("nodes");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
    }

    #[tokio::test]
    async fn scale_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("POST")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_cluster_scale(req, &server()).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "空体拒: {}",
            resp.status()
        );
    }

    #[tokio::test]
    async fn drain_empty_body_rejected() {
        let req = hyper::Request::builder()
            .method("POST")
            .body(Full::<Bytes>::new(Bytes::new()))
            .unwrap();
        let resp = handle_cluster_drain(req, &server()).await.expect("handler");
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "空体拒: {}",
            resp.status()
        );
    }
}
