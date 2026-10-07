//! gRPC 请求分发（自 mod.rs 1:1 下沉）：handle_grpc_request 主分发。

//! gRPC 传输层 — 节点间 Raft 复制的网络实现
//!
//! 遵循 [plans/分布式.md §4.2](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计决策
//!
//! **不使用 tonic-build**（避免 protoc 二进制依赖），而是：
//! - **prost** 纯 Rust 定义消息（`proto.rs`）
//! - **hyper** HTTP/2 传输（已是现有依赖，`http-server` feature）
//! - gRPC 帧格式：`[压缩标志(1B)] [消息长度(4B BE)] [消息体]`
//!
//! 这是最简单的可行方案：gRPC 本质就是 HTTP/2 + protobuf + 5字节帧头。

#![cfg(feature = "distributed")]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use prost::Message as ProstMessage;

use super::{HEADER_NODE_SIGNATURE, NodeAuthOpt, PATH_APPEND_ENTRIES, PATH_INSTALL_SNAPSHOT, PATH_REQUEST_VOTE};
use super::transport::{decode_grpc_frame, encode_grpc_frame, grpc_http_response, RpcHandler};
use crate::distributed::w3c_trace::{self, HEADER_TRACEPARENT};
#[cfg(feature = "crypto-gm")]
use crate::distributed::node_auth::NodeAuthenticator;
use crate::distributed::proto::*;
use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    RequestVoteRequest, RequestVoteResponse, TransportError,
};
use crate::distributed::types::{ClusterConfig, NodeId};
use super::server::{CoordinatorRpcHandler, MultiShardRpcHandler};

/// 处理 gRPC 请求
pub(crate) async fn handle_grpc_request(
    handler: Arc<dyn RpcHandler>,
    node_auth: NodeAuthOpt,
    req: hyper::Request<hyper::body::Incoming>,
) -> Result<hyper::Response<http_body_util::Full<hyper::body::Bytes>>, hyper::Error> {
    use http_body_util::{BodyExt, Full};
    use hyper::{Response, StatusCode};

    let path = req.uri().path().to_string();

    // P3：SM9 节点签名 header 必须在 req.collect()（消费 body 所有权）之前取出，
    // 否则 req 被 move 后无法再读 headers。
    #[cfg(feature = "crypto-gm")]
    let node_sig_header: Option<hyper::header::HeaderValue> = node_auth
        .as_ref()
        .and_then(|_| req.headers().get(HEADER_NODE_SIGNATURE).cloned());
    #[cfg(not(feature = "crypto-gm"))]
    let _ = &node_auth;

    // P5：W3C traceparent 提取（同样必须在 req.collect() 之前），建立入站追踪上下文。
    // guard 在本函数作用域内存活，drop 时自动恢复线程上下文。
    let traceparent_header: Option<String> = req
        .headers()
        .get(HEADER_TRACEPARENT)
        .and_then(|hv| hv.to_str().ok())
        .map(|s| s.to_string());
    let _trace_guard =
        w3c_trace::enter_trace_context(traceparent_header.as_deref(), &format!("rpc.in.{}", path));

    // 收集请求体
    let body_bytes = match req.collect().await {
        Ok(collected) => collected.to_bytes().to_vec(),
        Err(e) => {
            return Ok(grpc_http_response(hyper::StatusCode::BAD_REQUEST, None, format!(
                    "body read error: {}",
                    e
                )));
        }
    };

    // 解码 gRPC 帧
    let msg_body = match decode_grpc_frame(&body_bytes) {
        Ok(b) => b,
        Err(e) => {
            return Ok(grpc_http_response(hyper::StatusCode::BAD_REQUEST, None, format!("{}", e)));
        }
    };

    // P3：SM9 节点签名验证（在路由到 handler 之前验签）
    #[cfg(feature = "crypto-gm")]
    if let Some(auth) = node_auth.as_ref() {
        match node_sig_header.as_ref() {
            Some(header_val) => {
                let sig_bytes = match base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    header_val.to_str().unwrap_or_default(),
                ) {
                    Ok(b) => b,
                    Err(e) => {
                        return Ok(grpc_http_response(hyper::StatusCode::UNAUTHORIZED, None, pks_common::i18n::msg(
                                "base64 decode failed: {0}",
                                &[&e.to_string()],
                            )));
                    }
                };
                let signed: crate::auth::sm9_node::SignedNodeMessage =
                    match postcard::from_bytes(&sig_bytes) {
                        Ok(m) => m,
                        Err(e) => {
                            return Ok(grpc_http_response(hyper::StatusCode::UNAUTHORIZED, None, pks_common::i18n::msg(
                                    "SignedNodeMessage deserialization failed: {0}",
                                    &[&e.to_string()],
                                )));
                        }
                    };
                if let Err(e) = auth.verify_message(&signed) {
                    tracing::warn!(error = %e, "node signature verification failed");
                    return Ok(grpc_http_response(hyper::StatusCode::FORBIDDEN, None, format!(
                            "节点签名验证失败: {}",
                            e
                        )));
                }
            }
            None => {
                // 🟠-3 修复（batch 07 审计）：若配置 allow_legacy_unsigned=true，
                // 允许未签名对端直连（滚动升级兼容）。升级完成后应恢复 false。
                if auth.allow_legacy_unsigned() {
                    tracing::debug!(
                        "node signature header missing; allow_legacy_unsigned enabled, passing through"
                    );
                } else {
                    tracing::warn!("node signature header missing");
                    return Ok(grpc_http_response(hyper::StatusCode::UNAUTHORIZED, None, pks_common::i18n::msg("node signature missing", &[])));
                }
            }
        }
    }

    // 路由到对应 handler
    let response_frame = match path.as_str() {
        PATH_APPEND_ENTRIES => {
            let proto = match AppendEntriesRequestProto::decode(msg_body) {
                Ok(p) => p,
                Err(e) => {
                    return Ok(grpc_http_response(hyper::StatusCode::BAD_REQUEST, None, format!(
                            "decode error: {}",
                            e
                        )));
                }
            };
            let resp = handler.handle_append_entries(proto);
            encode_grpc_frame(&resp.encode_to_vec())
        }
        PATH_REQUEST_VOTE => {
            let proto = match RequestVoteRequestProto::decode(msg_body) {
                Ok(p) => p,
                Err(e) => {
                    return Ok(grpc_http_response(hyper::StatusCode::BAD_REQUEST, None, format!(
                            "decode error: {}",
                            e
                        )));
                }
            };
            let resp = handler.handle_request_vote(proto);
            encode_grpc_frame(&resp.encode_to_vec())
        }
        PATH_INSTALL_SNAPSHOT => {
            let proto = match InstallSnapshotRequestProto::decode(msg_body) {
                Ok(p) => p,
                Err(e) => {
                    return Ok(grpc_http_response(hyper::StatusCode::BAD_REQUEST, None, format!(
                            "decode error: {}",
                            e
                        )));
                }
            };
            let resp = handler.handle_install_snapshot(proto);
            encode_grpc_frame(&resp.encode_to_vec())
        }
        _ => {
            return Ok(grpc_http_response(hyper::StatusCode::NOT_FOUND, None, format!(
                    "unknown gRPC path: {}",
                    path
                )));
        }
    };

    Ok(grpc_http_response(hyper::StatusCode::OK, Some("application/grpc"), response_frame))

}
