//! NodeRpcClient trait 实现（trait impl 单块约束，整体 1:1 下沉）。

use super::{check_dsqp_success, compact_value_to_json, parse_hop_from_body};
use crate::remote_backend::NodeRpcClient;
use super::GrpcNodeClient;
use crate::distributed::types::{ClusterConfig, NodeId};
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use crate::storage::wal::{TxnId, WalLsn};
use std::collections::HashMap;
use std::sync::Arc;

impl NodeRpcClient for GrpcNodeClient {
    fn remote_insert(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
        field_names: &[String],
    ) -> PksResult<()> {
        // CR-2026-09-08-P27：转发 body 用协议标准的命名字段格式。原
        // `{key, values}` 格式对端 data_array() 把 key/values 当字段名解析：
        // 主键缺失 → auto_id 回退分配大数 key、值列错位（E2E Follower 读回
        // id/val 互换的根因）。field_names 为空（无 schema 裸 KV）退回旧格式
        // （对端同样按旧语义处理——兼容 path，不比修复前更坏）。
        let body = if field_names.len() == values.len() && !field_names.is_empty() {
            let mut row = serde_json::Map::new();
            for (name, v) in field_names.iter().zip(values.iter()) {
                row.insert(name.clone(), compact_value_to_json(v));
            }
            serde_json::json!({
                "operation": "insert",
                "table": table,
                "data": [row],
            })
        } else {
            serde_json::json!({
                "operation": "insert",
                "table": table,
                "data": {
                    "key": key,
                    "values": values.iter().map(compact_value_to_json).collect::<Vec<_>>(),
                }
            })
        };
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
        field_names: &[String],
    ) -> PksResult<()> {
        // P27：同 remote_insert（命名字段格式，见其注释）
        let body = if field_names.len() == values.len() && !field_names.is_empty() {
            let mut row = serde_json::Map::new();
            for (name, v) in field_names.iter().zip(values.iter()) {
                row.insert(name.clone(), compact_value_to_json(v));
            }
            serde_json::json!({
                "operation": "update",
                "table": table,
                "data": row,
            })
        } else {
            serde_json::json!({
                "operation": "update",
                "table": table,
                "data": {
                    "key": key,
                    "values": values.iter().map(compact_value_to_json).collect::<Vec<_>>(),
                }
            })
        };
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
            return Err(PksError::Internal(pks_common::i18n::msg(
                "remote DSQP rejected: {0} (full: {1})",
                &[
                    err["message"].as_str().unwrap_or("unknown"),
                    &err.to_string(),
                ],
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
    system_values: std::collections::HashMap::new(),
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
                Err(e) => tracing::warn!(error = %e, "filters serialization failed; sending without filters"),
            }
        }
        let resp = self.send_dsqp(target, &body.to_string())?;

        let resp_json: serde_json::Value = serde_json::from_str(&resp)
            .map_err(|e| PksError::Internal(format!("JSON parsing failed: {}", e)))?;
        if let Some(err) = resp_json.get("error") {
            return Err(PksError::Internal(pks_common::i18n::msg(
                "remote DSQP rejected: {0} (full: {1})",
                &[
                    err["message"].as_str().unwrap_or("unknown"),
                    &err.to_string(),
                ],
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
    system_values: std::collections::HashMap::new(),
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
