//! gRPC 跨节点 DML 转发客户端
//!
//! 实现 `NodeRpcClient` trait，通过 gRPC-over-HTTP 将 DML 请求转发到远程节点。
//! 与 `GrpcTransport`（Raft 复制）使用相同的 HTTP/2 + protobuf 框架。

#![cfg(feature = "distributed-grpc")]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use prost::Message as ProstMessage;

use crate::distributed::types::{ClusterConfig, NodeId};
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::{CompactValue, Row};

use super::remote_backend::NodeRpcClient;

/// gRPC 跨节点 DML 转发客户端
///
/// 使用 reqwest HTTP/2 客户端发送 protobuf 编码的 DML 请求。
pub struct GrpcNodeClient {
    peer_addrs: HashMap<NodeId, String>,
    client: reqwest::blocking::Client,
    timeout: Duration,
}

impl GrpcNodeClient {
    pub fn new(config: &ClusterConfig) -> Self {
        let peer_addrs: HashMap<NodeId, String> = config
            .nodes
            .iter()
            .filter(|n| n.id != config.local_id)
            .map(|n| (n.id, format!("http://{}/dsqp", n.rpc_addr)))
            .collect();

        let client = reqwest::blocking::Client::builder()
            .http2_prior_knowledge()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("gRPC HTTP/2 client 构建失败");

        Self {
            peer_addrs,
            client,
            timeout: Duration::from_secs(5),
        }
    }

    /// 发送 DSQP JSON 请求到远程节点
    ///
    /// Phase 1 简化：使用 DSQP JSON 协议转发 DML（复用现有 HTTP API）。
    /// 后续 Phase 2 可替换为 protobuf 二进制协议。
    fn send_dsqp(&self, target: NodeId, body_json: &str) -> Result<String, PksError> {
        let addr = self
            .peer_addrs
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("未知节点: {}", target)))?;

        let response = self
            .client
            .post(addr)
            .header("content-type", "application/json")
            .body(body_json.to_string())
            .send()
            .map_err(|e| PksError::Internal(format!("DSQP 转发失败: {}", e)))?;

        let status = response.status();
        let body = response
            .text()
            .map_err(|e| PksError::Internal(format!("响应读取失败: {}", e)))?;

        if !status.is_success() {
            return Err(PksError::Internal(format!(
                "远程节点返回错误: {} body={}",
                status, body
            )));
        }

        Ok(body)
    }
}

impl NodeRpcClient for GrpcNodeClient {
    fn remote_insert(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        // Phase 1: 使用 DSQP JSON 协议转发 insert
        let body = serde_json::json!({
            "operation": "insert",
            "table": table,
            "data": {
                "key": key,
                "values": values.iter().map(|v| compact_value_to_json(v)).collect::<Vec<_>>(),
            }
        });
        let _ = self.send_dsqp(target, &body.to_string())?;
        Ok(())
    }

    fn remote_update(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        let body = serde_json::json!({
            "operation": "update",
            "table": table,
            "data": {
                "key": key,
                "values": values.iter().map(|v| compact_value_to_json(v)).collect::<Vec<_>>(),
            }
        });
        let _ = self.send_dsqp(target, &body.to_string())?;
        Ok(())
    }

    fn remote_get(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
    ) -> PksResult<Option<Arc<Row>>> {
        let body = serde_json::json!({
            "operation": "get",
            "table": table,
            "filters": { "key": key },
        });
        let resp = self.send_dsqp(target, &body.to_string())?;

        // 解析响应
        let resp_json: serde_json::Value =
            serde_json::from_str(&resp).map_err(|e| PksError::Internal(format!("JSON 解析失败: {}", e)))?;

        let data = resp_json["data"].as_array();
        match data {
            Some(arr) if !arr.is_empty() => {
                let row = arr[0].clone();
                let row_obj = Row {
                    key: row["key"].as_i64().unwrap_or(0),
                    field_names: Arc::new(Vec::new()),
                    values: smallvec::smallvec![],
                };
                Ok(Some(Arc::new(row_obj)))
            }
            _ => Ok(None),
        }
    }

    fn remote_scan(
        &self,
        target: NodeId,
        table: &str,
    ) -> PksResult<Vec<Row>> {
        let body = serde_json::json!({
            "operation": "scan",
            "table": table,
        });
        let resp = self.send_dsqp(target, &body.to_string())?;

        let resp_json: serde_json::Value =
            serde_json::from_str(&resp).map_err(|e| PksError::Internal(format!("JSON 解析失败: {}", e)))?;

        let data = resp_json["data"].as_array();
        match data {
            Some(arr) => {
                let rows: Vec<Row> = arr
                    .iter()
                    .map(|r| Row {
                        key: r["key"].as_i64().unwrap_or(0),
                        field_names: Arc::new(Vec::new()),
                        values: smallvec::smallvec![],
                    })
                    .collect();
                Ok(rows)
            }
            None => Ok(Vec::new()),
        }
    }

    fn remote_delete(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
    ) -> PksResult<()> {
        let body = serde_json::json!({
            "operation": "delete",
            "table": table,
            "filters": { "key": key },
        });
        let _ = self.send_dsqp(target, &body.to_string())?;
        Ok(())
    }
}

/// CompactValue → JSON 转换（Phase 1 简化）
fn compact_value_to_json(v: &CompactValue) -> serde_json::Value {
    match v {
        CompactValue::Null => serde_json::Value::Null,
        CompactValue::Bool(b) => serde_json::Value::Bool(*b),
        CompactValue::I64(n) => serde_json::Value::Number((*n).into()),
        CompactValue::U64(n) => serde_json::Value::Number((*n).into()),
        CompactValue::F64(f) => {
            serde_json::Number::from_f64(*f)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null)
        }
        CompactValue::SmallStr(s) => serde_json::Value::String(s.to_string()),
        CompactValue::String(s) => serde_json::Value::String(s.clone()),
        CompactValue::Json(v) => v.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_value_to_json_basic() {
        assert_eq!(compact_value_to_json(&CompactValue::Null), serde_json::Value::Null);
        assert_eq!(
            compact_value_to_json(&CompactValue::I64(42)),
            serde_json::Value::Number(42.into())
        );
        assert_eq!(
            compact_value_to_json(&CompactValue::String("hello".into())),
            serde_json::Value::String("hello".into())
        );
    }

    #[test]
    fn grpc_node_client_creation() {
        let config = ClusterConfig::three_node(
            1,
            vec![
                crate::distributed::types::NodeAddr {
                    id: NodeId::new(1),
                    rpc_addr: "127.0.0.1:18001".parse().unwrap(),
                    internal_addr: None,
                },
                crate::distributed::types::NodeAddr {
                    id: NodeId::new(2),
                    rpc_addr: "127.0.0.1:18002".parse().unwrap(),
                    internal_addr: None,
                },
            ],
        );
        let client = GrpcNodeClient::new(&config);
        assert_eq!(client.peer_addrs.len(), 1);
    }
}