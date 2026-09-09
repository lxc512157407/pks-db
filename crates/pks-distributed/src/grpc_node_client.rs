//! gRPC 跨节点 DML 转发客户端
//!
//! 实现 `NodeRpcClient` trait，通过 gRPC-over-HTTP 将 DML 请求转发到远程节点。
//! 与 `GrpcTransport`（Raft 复制）使用相同的 HTTP/2 + protobuf 框架。

#![cfg(feature = "distributed")]

use std::error::Error as _;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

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
    /// RPC 超时（client 构建时已固化；字段保留作配置镜像）
    #[allow(dead_code)]
    timeout: Duration,
    api_key: Option<String>,
}

impl GrpcNodeClient {
    pub fn new(config: &ClusterConfig) -> Self {
        let peer_addrs: HashMap<NodeId, String> = config
            .nodes
            .iter()
            .filter(|n| n.id != config.local_id)
            .map(|n| (n.id, format!("http://{}/dsqp", n.rpc_addr)))
            .collect();

        // 节点间 DSQP JSON 转发走 MCP /dsqp 端点（HTTP/1）。
        // 修复前错误启用 http2_prior_knowledge() → h2 客户端连 h1 MCP server 握手必失败。
        // 当前载荷是 JSON 非 protobuf，无需 HTTP/2。
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("节点间 RPC client 构建失败");

        // 集群内部通信共享同一 API key（通过 PKS_SERVER_API_KEY 环境变量配置）
        let api_key = std::env::var("PKS_SERVER_API_KEY").ok();

        Self {
            peer_addrs,
            client,
            timeout: Duration::from_secs(5),
            api_key,
        }
    }

    /// 发送 DSQP JSON 请求到远程节点
    ///
    /// Phase 1 简化：使用 DSQP JSON 协议转发 DML（复用现有 HTTP API）。
    /// 后续 Phase 2 可替换为 protobuf 二进制协议。
    ///
    /// 【转发身份保留（P0 修复 扫描 #2）】：转发端把 task-local 里的原始用户
    /// principal id 注入 body 的 `via_principal` 字段。对端（Leader）在集群
    /// API Key 验证通过后读取该字段还原 task-local——闸门按**原始用户**鉴权，
    /// 而不是按集群身份放行（否则受限用户经 Follower 转发 = 权限提升）。
    /// 伪造防护：`via_principal` 仅在请求以集群共享 API Key 到达时被信任
    /// （外部用户用自己的 Key，值不同），见 http_dsqp::handle_dsqp_post。
    fn send_dsqp(&self, target: NodeId, body_json: &str) -> Result<String, PksError> {
        // CR-2026-09-08-P12：本方法用 reqwest::blocking，但会被 async 上下文调用
        //（MCP /dsqp handler 收到跨节点转发时）——blocking client 在 async worker
        // 里创建/丢弃内部 runtime 会 panic（tokio shutdown.rs "Cannot drop a
        // runtime..."，每个被转发请求都炸，连接被杀）。block_in_place 把当前
        // worker 线程转成阻塞模式，使 blocking 调用合法；仅在 tokio multi-thread
        // runtime 内生效，非 runtime 上下文（测试直调/raft 线程）直接执行。
        let send_inner = |target: NodeId, body_json: &str| -> Result<String, PksError> {
        let addr = self
            .peer_addrs
            .get(&target)
            .ok_or_else(|| {
                PksError::Internal(format!("unknown node: {}", target))
            })?;

        let mut req = self
            .client
            .post(addr)
            .header("content-type", "application/json");

        // 集群内部通信携带共享 API key，使远程节点能通过鉴权
        if let Some(ref key) = self.api_key {
            req = req.header("authorization", format!("Bearer {}", key));
        }

        // 注入原始用户身份（有 task-local 才注；无身份的内部路径不注，对端按集群身份处理）
        let final_body = match crate::auth::principal_context::current() {
            Some(p) => {
                // best-effort 注入：body 不是 JSON 对象时原样发送
                match serde_json::from_str::<serde_json::Value>(body_json) {
                    Ok(mut v) if v.is_object() => {
                        if let Some(obj) = v.as_object_mut() {
                            // 完整 Principal（id+kind+roles+tenant）：对端 RBAC 需要真实角色。
                            // 用显式 to_forward_json（不 impl serde trait，见其文档：链接器问题）
                            obj.insert("via_principal".to_string(), p.to_forward_json());
                        }
                        v.to_string()
                    }
                    _ => body_json.to_string(),
                }
            }
            None => body_json.to_string(),
        };

        // P2x：诊断残留转 tracing——原 eprintln（PKS_E2E_DEBUG 门）打印请求体前
        // 120 字符，转发载荷可能含用户数据，属泄密面。debug 级只留目标与体积。
        tracing::debug!(target = ?target, body_len = final_body.len(), "forwarding request body");
        let response = req
            .body(final_body)
            .send()
            .map_err(|e| {
                let src = e
                    .source()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "no-source".into());
                PksError::Internal(format!("DSQP forwarding failed: {e} (source: {src})"))
            })?;

        let status = response.status();
        let body = response
            .text()
            .map_err(|e| PksError::Internal(format!("response read failed: {}", e)))?;

        if !status.is_success() {
            return Err(PksError::Internal(format!(
                "远程节点返回错误: {} body={}",
                status, body
            )));
        }

        Ok(body)
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            // 已在 tokio runtime 内（如 MCP /dsqp handler 的 async 上下文）——
            // block_in_place 让 blocking 调用合法（要求 multi-thread runtime；
            // current_thread runtime 下会 panic，但 MCP server 恒为 multi-thread）
            tokio::task::block_in_place(|| send_inner(target, body_json))
        } else {
            send_inner(target, body_json)
        }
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
                "values": values.iter().map(compact_value_to_json).collect::<Vec<_>>(),
            }
        });
        // 收割修复：旧代码 `let _ =` 吞响应——对端业务失败（如 -32000）也被当
        // 成成功，分布式写静默丢失。send_dsqp 只保证 HTTP 2xx，业务结果须看 body。
        check_dsqp_success(&self.send_dsqp(target, &body.to_string())?)?;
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
                "values": values.iter().map(compact_value_to_json).collect::<Vec<_>>(),
            }
        });
        check_dsqp_success(&self.send_dsqp(target, &body.to_string())?)?;
        Ok(())
    }

    fn remote_get(&self, target: NodeId, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        // CR-2026-09-08-P11b 修复：原硬编码 "get" 不在 DsqpOperation 枚举——
        // 对端 unknown operation 拒绝，remote_get 转发从未能工作（与 P11 的
        // "scan" 同类，真转发 E2E 暴露）。点查语义用 select + key 过滤表达。
        let body = serde_json::json!({
            "operation": "select",
            "table": table,
            "filters": { "id": key },
        });
        let resp = self.send_dsqp(target, &body.to_string())?;

        // 解析响应（收割修复：业务失败（error 字段）旧代码静默当空结果）
        let resp_json: serde_json::Value = serde_json::from_str(&resp)
            .map_err(|e| PksError::Internal(format!("JSON parsing failed: {}", e)))?;
        if let Some(err) = resp_json.get("error") {
            return Err(PksError::Internal(format!(
                "远程 DSQP 拒绝: {} (full: {err})",
                err["message"].as_str().unwrap_or("unknown")
            )));
        }

        let data = resp_json["data"].as_array();
        match data {
            Some(arr) if !arr.is_empty() => {
                let row_obj = arr[0]
                    .as_object()
                    .ok_or_else(|| PksError::Internal("remote_get: data[0] is not an object".into()))?;

                // 提取字段名和值（跳过 "key" 字段，它已在 Row.key 中）
                let mut field_names: Vec<String> = Vec::new();
                let mut values: smallvec::SmallVec<[CompactValue; 8]> = smallvec::smallvec![];
                for (k, v) in row_obj {
                    if k == "key" {
                        continue;
                    }
                    field_names.push(k.clone());
                    values.push(CompactValue::from(v.clone()));
                }

                let row = Row {
                    key,
                    field_names: Arc::new(field_names),
                    values,
                };
                Ok(Some(Arc::new(row)))
            }
            _ => Ok(None),
        }
    }

    fn remote_scan(
        &self,
        target: NodeId,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        // CR-2026-09-08-P11 修复：原硬编码 "operation": "scan" 不在 DsqpOperation
        // 合法枚举内——对端反序列化直接 unknown operation 拒绝，remote_scan 转发
        // 100% 失败（此前无真转发 E2E，从未暴露）。remote_scan 语义 = 全行多列
        // 读取（Row 含全部 field），对应协议操作是 select（columnar_scan 是单列
        // 聚合语义，fields 校验会拒）。filters 已在 body 传递（下推过滤）。
        let mut body = serde_json::json!({
            "operation": "select",
            "table": table,
        });
        if !filters.is_empty() {
            // CR-2026-09-06-UnwrapSweep：FilterValue 全为可序列化类型，序列化
            // 失败仅理论上可能（非静态保证）——降级跳过 filters 并告警，不 panic
            // 拒绝整个请求。
            match serde_json::to_value(filters) {
                Ok(v) => body["filters"] = v,
                Err(e) => tracing::warn!(error = %e, "filters 序列化失败，按无过滤下发"),
            }
        }
        let resp = self.send_dsqp(target, &body.to_string())?;

        let resp_json: serde_json::Value = serde_json::from_str(&resp)
            .map_err(|e| PksError::Internal(format!("JSON parsing failed: {}", e)))?;
        if let Some(err) = resp_json.get("error") {
            return Err(PksError::Internal(format!(
                "远程 DSQP 拒绝: {} (full: {err})",
                err["message"].as_str().unwrap_or("unknown")
            )));
        }

        let data = resp_json["data"].as_array();
        match data {
            Some(arr) => {
                let rows: Vec<Row> = arr
                    .iter()
                    .filter_map(|r| {
                        r.as_object().map(|obj| {
                            // CR-2026-09-08-P11：Select 响应无 "key" 字段——按
                            // 主键约定回退链取行身份（id → _pks_uid → 0）。
                            // key 在 scan 消费侧仅作行身份（投影/合并原样保留），
                            // 兜底 0 不破坏行数据本身。
                            let key = ["key", "id", "_pks_uid"]
                                .iter()
                                .find_map(|c| obj.get(*c).and_then(|v| v.as_i64()))
                                .unwrap_or(0);
                            let mut field_names: Vec<String> = Vec::new();
                            let mut values: smallvec::SmallVec<[CompactValue; 8]> =
                                smallvec::smallvec![];
                            for (k, v) in obj {
                                if k == "key" {
                                    continue;
                                }
                                field_names.push(k.clone());
                                values.push(CompactValue::from(v.clone()));
                            }
                            Row {
                                key,
                                field_names: Arc::new(field_names),
                                values,
                            }
                        })
                    })
                    .collect();
                Ok(rows)
            }
            None => Ok(Vec::new()),
        }
    }

    fn remote_delete(&self, target: NodeId, table: &str, key: i64) -> PksResult<()> {
        let body = serde_json::json!({
            "operation": "delete",
            "table": table,
            "filters": { "key": key },
        });
        check_dsqp_success(&self.send_dsqp(target, &body.to_string())?)?;
        Ok(())
    }

    /// 转发 2PC Prepare（Phase 1）
    ///
    /// 通过 DSQP 内部操作 `_2pc_prepare` 转发到目标节点的 `/dsqp` 端点。
    /// 远程节点解析 `txn_id` + `ops`，对每个 op 加写锁 + 写 undo log，返回投票结果。
    fn remote_prepare(
        &self,
        target: NodeId,
        txn_id: &str,
        ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool> {
        // Phase 1 简化：用 DSQP JSON 转发，ops 序列化为 [table, key, hex(values)] 数组
        // values 是 CompactValue 的二进制编码，用 hex 传输保证 JSON 安全
        let ops_json: Vec<serde_json::Value> = ops
            .iter()
            .map(|(table, key, values)| {
                serde_json::json!({
                    "table": table,
                    "key": key,
                    "values_hex": hex::encode(values),
                })
            })
            .collect();

        let body = serde_json::json!({
            "operation": "_2pc_prepare",
            "txn_id": txn_id,
            "ops": ops_json,
        });
        let resp = self.send_dsqp(target, &body.to_string())?;
        // 响应 JSON: {"vote": "ack" | "nack"}
        let resp_json: serde_json::Value = serde_json::from_str(&resp)
            .map_err(|e| PksError::Internal(format!("JSON parsing failed: {}", e)))?;
        Ok(resp_json["vote"].as_str() == Some("ack"))
    }

    /// 转发 2PC Commit（Phase 2）
    fn remote_commit(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
        let body = serde_json::json!({
            "operation": "_2pc_commit",
            "txn_id": txn_id,
        });
        check_dsqp_success(&self.send_dsqp(target, &body.to_string())?)?;
        Ok(())
    }

    /// 转发 2PC Rollback（Phase 2）
    fn remote_rollback(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
        let body = serde_json::json!({
            "operation": "_2pc_rollback",
            "txn_id": txn_id,
        });
        check_dsqp_success(&self.send_dsqp(target, &body.to_string())?)?;
        Ok(())
    }
}

/// 校验 /dsqp 响应为业务成功（status == "success"）。
///
/// /dsqp 收割后单条响应 = DsqpResponse JSON（status/data/...）或
/// `{"error":{...}}`；HTTP 2xx 不代表业务成功。写路径旧代码 `let _ =` 吞响应，
/// 对端拒绝（RBAC/校验失败）也被当成功 → 分布式写静默丢失（收割时实锤修复）。
fn check_dsqp_success(body: &str) -> PksResult<()> {
    let v: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| PksError::Internal(format!("DSQP response parsing failed: {}", e)))?;
    if v.get("error").is_some() {
        return Err(PksError::Internal(format!(
            "远程 DSQP 拒绝: {}",
            v["error"]["message"].as_str().unwrap_or("unknown")
        )));
    }
    if v.get("status").is_some_and(|s| s.as_str() != Some("success")) {
        return Err(PksError::Internal(format!(
            "远程 DSQP 状态非 success: {}",
            v["status"].as_str().unwrap_or("unknown")
        )));
    }
    Ok(())
}

/// CompactValue → JSON 转换（Phase 1 简化）
fn compact_value_to_json(v: &CompactValue) -> serde_json::Value {
    match v {
        CompactValue::Null => serde_json::Value::Null,
        CompactValue::Bool(b) => serde_json::Value::Bool(*b),
        CompactValue::I64(n) => serde_json::Value::Number((*n).into()),
        CompactValue::U64(n) => serde_json::Value::Number((*n).into()),
        CompactValue::F64(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        CompactValue::SmallStr(s) => serde_json::Value::String(s.to_string()),
        CompactValue::String(s) => serde_json::Value::String(s.clone()),
        CompactValue::Json(v) => v.clone(),
        // plan28：跨节点转发按 canonical 字符串（对端按 schema ColKind::Str 解析）
        CompactValue::Decimal128(v, scale) => serde_json::Value::String(
            crate::storage::pks_backend::decimal::format_decimal_i128(*v, *scale),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_value_to_json_basic() {
        assert_eq!(
            compact_value_to_json(&CompactValue::Null),
            serde_json::Value::Null
        );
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
                    rack_id: None,
                },
                crate::distributed::types::NodeAddr {
                    id: NodeId::new(2),
                    rpc_addr: "127.0.0.1:18002".parse().unwrap(),
                    internal_addr: None,
                    rack_id: None,
                },
            ],
        );
        let client = GrpcNodeClient::new(&config);
        assert_eq!(client.peer_addrs.len(), 1);
    }
}
