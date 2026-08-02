/// Admin API — 分布式集群状态
///
/// 端点：
///   GET /api/cluster — 集群拓扑、Leader、Term、节点列表
///
/// 复用已有的 DistributedRuntime 内部 API（coordinator.stats()），
/// 不引入新逻辑，仅做 HTTP 暴露。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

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