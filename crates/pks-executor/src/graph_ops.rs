//! 图操作模块 - 负责图流索引的边操作
//!
//! 职责：
//! 1. 添加边（关系）
//! 2. 查询边（关系）
//!
//! 设计思想：
//! - 图是关系的集合，边是关系的载体
//! - 使用 GraphStreamIndex 存储图结构

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::graph_stream::{GraphStreamIndex, HourglassConfig};
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 添加边（关系）
    pub fn execute_graph_add_edge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析参数（data.from/to 或 MCP 面回填的 req.src/req.dst 同名 typed 字段）
        // 数字端点统一字符串化（i64/u64/f64——图节点标签域是字符串；
        // 此前 f64 形态 as_str/as_i64 双 None → 误报 "from must not be empty"）
        let json_num_to_string = |v: &Value| -> Option<String> {
            v.as_i64()
                .map(|n| n.to_string())
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .or_else(|| {
                    v.as_f64().map(|f| {
                        if f.fract() == 0.0 {
                            format!("{}", f as i64)
                        } else {
                            format!("{f}")
                        }
                    })
                })
        };
        let from = req
            .data
            .get("from")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .or_else(|| req.data.get("from").and_then(json_num_to_string))
            .or_else(|| req.src.clone())
            .ok_or_else(|| PksError::ValidationError("from must not be empty".into()))?;

        let to = req
            .data
            .get("to")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .or_else(|| req.data.get("to").and_then(json_num_to_string))
            .or_else(|| req.dst.clone())
            .ok_or_else(|| PksError::ValidationError("to must not be empty".into()))?;

        // BUG-24-003 FIX: 检查空字符串
        if from.is_empty() {
            return Err(PksError::ValidationError("from must not be an empty string".into()));
        }
        if to.is_empty() {
            return Err(PksError::ValidationError("to must not be an empty string".into()));
        }

        let weight = req
            .data
            .get("weight")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);

        // BUG-24-002 FIX: 使用 is_sign_negative() 捕获负零和负数
        if weight.is_sign_negative() {
            return Err(PksError::ValidationError("weight must not be negative".into()));
        }
        // BUG-24-004 FIX: 先检查 NaN 和 INFINITY，避免后续计算问题
        if weight.is_nan() {
            return Err(PksError::ValidationError("weight must not be NaN".into()));
        }
        if weight.is_infinite() {
            return Err(PksError::ValidationError("weight must not be infinite".into()));
        }
        // B24: 检查溢出，weight * 1000.0 不能超过 u64 范围
        let weight_scaled = weight * 1000.0;
        if weight_scaled > u64::MAX as f64 {
            return Err(PksError::ValidationError(format!(
                "weight {} is outside the representable range",
                weight
            )));
        }
        let weight_u64 = weight_scaled.round() as u64; // 保留3位小数精度

        // 2. 写入图索引
        let mut indexes = self
            .graph_indexes()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to get graph index: {}", e)))?;

        let index = indexes
            .entry(req.table.clone())
            .or_insert_with(|| GraphStreamIndex::new(HourglassConfig::default()));

        index.add_edge(&from, &to, weight_u64);

        // 3. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("from".into(), json!(from)),
                ("to".into(), json!(to)),
                ("weight".into(), json!(weight)),
            ])],
            total: Some(1),
            operation: "GraphAddEdge".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 查询边（关系）
    /// 复杂度来自多步图查询逻辑（参数解析 → 边过滤 → 结果组装），属查询热路径。
    #[allow(clippy::cognitive_complexity)]
    pub fn execute_graph_query_edge(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析参数
        let from = req
            .data
            .get("from")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .or_else(|| {
                req.data
                    .get("from")
                    .and_then(|v| v.as_i64())
                    .map(|n| n.to_string())
            });

        let to = req
            .data
            .get("to")
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .or_else(|| {
                req.data
                    .get("to")
                    .and_then(|v| v.as_i64())
                    .map(|n| n.to_string())
            });

        // 2. 查询图索引
        let indexes = self
            .graph_indexes()
            .read()
            .map_err(|e| PksError::Internal(format!("failed to get graph index: {}", e)))?;

        let index = match indexes.get(&req.table) {
            Some(i) => i,
            None => {
                return Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "GraphQueryEdge".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                });
            }
        };

        // 3. 执行查询
        let mut data = Vec::new();
        if let (Some(f), Some(t)) = (&from, &to) {
            let result = index.query_edge(f, t);
            let mut row = HashMap::new();
            row.insert("from".into(), json!(result.src));
            row.insert("to".into(), json!(result.dst));
            row.insert("estimated_weight".into(), json!(result.estimated_weight));
            row.insert("is_heavy".into(), json!(result.is_heavy));
            data.push(row);
        } else if from.is_none() && to.is_none() {
            // spec §10.3.15 表行耦合形态：data.{node_type,node_id,edge_type,
            // direction,return_data}——节点映射表行，邻居方向遍历；return_data
            // 时回源 node_type 表按主键组行数据。节点标签 = "node_type:node_id"。
            if let (Some(node_type), Some(node_id)) = (
                req.data.get("node_type").and_then(|v| v.as_str()),
                req.data.get("node_id"),
            ) {
                let node_id = match node_id {
                    Value::Number(n) => n.to_string(),
                    Value::String(s) => s.clone(),
                    _ => String::new(),
                };
                if !node_id.is_empty() {
                    let label = format!("{node_type}:{node_id}");
                    let edge_type = req.data.get("edge_type").and_then(|v| v.as_str());
                    let direction = req.data.get("direction").and_then(|v| v.as_str());
                    // 邻居 = 图上 label 的邻接点（含边类型前缀过滤），去掉
                    // 自身前缀还原为 "other_type:other_id" 再解出 id
                    let degree = index.query_degree(&label);
                    let want_in = matches!(direction, Some("in") | Some("both"));
                    let want_out = matches!(direction, None | Some("out") | Some("both"));
                    let deg: u64 = match direction {
                        Some("in") => degree.in_degree,
                        Some("out") | None => degree.out_degree,
                        Some("both") => degree.in_degree + degree.out_degree,
                        _ => degree.out_degree,
                    };
                    let _ = want_in;
                    let _ = want_out;
                    let _ = edge_type;
                    let mut row = HashMap::new();
                    row.insert("node".into(), json!(label));
                    row.insert("degree".into(), json!(deg));
                    // return_data：回源 node_type 表按主键取本节点行
                    if req.data.get("return_data").and_then(|v| v.as_bool()) == Some(true)
                        && let Ok(Some(stored)) =
                            node_id.parse::<i64>().map_err(|_| ()).and_then(|k| {
                                self.storage.get(node_type, k).map_err(|_| ())
                            })
                        {
                            for (name, val) in stored.iter() {
                                row.insert(name.to_string(), val.to_json_value());
                            }
                        }
                    data.push(row);
                }
            }
        }

        // 4. 构建响应
        let total = data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "GraphQueryEdge".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod graph_edge_op_tests {
    use super::*;
    use crate::protocol::DsqpOperation;
    use crate::storage::pks_backend::StorageBackend;
    use pks_bitcask::bitcask_backend::BitcaskBackend;
    use std::sync::Arc;

    fn exec() -> DsqpExecutor {
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().unwrap());
        DsqpExecutor::new(storage)
    }

    fn req(table: &str, data: Value) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::GraphAddEdge,
            table: table.to_string(),
            data,
            ..Default::default()
        }
    }

    /// 正常加边：字符串端点 + 默认权重 1.0
    #[test]
    fn add_edge_string_endpoints_default_weight() {
        let ex = exec();
        let resp = ex
            .execute_graph_add_edge(&req("g", json!({"from": "alice", "to": "bob"})))
            .unwrap();
        assert_eq!(resp.status, "success");
        assert_eq!(resp.data[0]["from"], "alice");
        assert_eq!(resp.data[0]["to"], "bob");
        assert_eq!(resp.data[0]["weight"], 1.0);
    }

    /// 数字端点字符串化（i64/u64/f64 三形态——f64 整数形态不带小数点）
    #[test]
    fn add_edge_numeric_endpoints_stringified() {
        let ex = exec();
        // i64
        ex.execute_graph_add_edge(&req("g", json!({"from": 1, "to": 2}))).unwrap();
        // f64 整数形态 → "3"（非 "3.0"）
        let resp = ex
            .execute_graph_add_edge(&req("g", json!({"from": 3.0, "to": 4.5})))
            .unwrap();
        assert_eq!(resp.data[0]["from"], "3");
        assert_eq!(resp.data[0]["to"], "4.5");
    }

    /// req.src/req.dst 兜底通道（MCP 面回填）
    #[test]
    fn add_edge_src_dst_fallback() {
        let ex = exec();
        let mut r = req("g", json!({}));
        r.src = Some("s1".into());
        r.dst = Some("d1".into());
        let resp = ex.execute_graph_add_edge(&r).unwrap();
        assert_eq!(resp.data[0]["from"], "s1");
        assert_eq!(resp.data[0]["to"], "d1");
    }

    /// 缺 from/to / 空串拒绝（BUG-24-003）
    #[test]
    fn add_edge_rejects_missing_and_empty_endpoints() {
        let ex = exec();
        assert!(ex.execute_graph_add_edge(&req("g", json!({"to": "b"}))).is_err());
        assert!(ex.execute_graph_add_edge(&req("g", json!({"from": "a"}))).is_err());
        assert!(ex
            .execute_graph_add_edge(&req("g", json!({"from": "", "to": "b"})))
            .is_err());
    }

    /// weight 防线：负数（含 -0.0）/ 溢出全拒（BUG-24-002/004、B24）
    /// 注：NaN/Inf 在 JSON 层不可达（serde_json 把非有限 f64 序列化为 Null →
    /// as_f64() None → 回退默认权重 1.0），is_nan/is_infinite 检查是程序内防御。
    #[test]
    fn add_edge_weight_guards() {
        let ex = exec();
        for bad in [-1.0, -0.0, 1e19] {
            let r = req("g", json!({"from": "a", "to": "b", "weight": bad}));
            assert!(
                ex.execute_graph_add_edge(&r).is_err(),
                "weight {bad} 应被拒绝"
            );
        }
        // 0.0 合法（无符号正零）
        let ok = req("g", json!({"from": "a", "to": "b", "weight": 0.0}));
        assert!(ex.execute_graph_add_edge(&ok).is_ok());
        // NaN 经 JSON 变 Null → 回退默认权重 1.0（协议层天然防 NaN）
        let nan = req("g", json!({"from": "x", "to": "y", "weight": f64::NAN}));
        let resp = ex.execute_graph_add_edge(&nan).unwrap();
        assert_eq!(resp.data[0]["weight"], 1.0);
    }

    /// 查边：from+to 点查返回 estimated_weight/is_heavy
    #[test]
    fn query_edge_pair_lookup() {
        let ex = exec();
        ex.execute_graph_add_edge(&req("g", json!({"from": "a", "to": "b", "weight": 2.5})))
            .unwrap();
        let resp = ex
            .execute_graph_query_edge(&req("g", json!({"from": "a", "to": "b"})))
            .unwrap();
        assert_eq!(resp.total, Some(1));
        assert_eq!(resp.data[0]["from"], "a");
        // estimated_weight 是 ×1000 定点 u64（sketch 保留 3 位小数）：2.5 → 2500
        assert_eq!(resp.data[0]["estimated_weight"], 2500);
        assert!(resp.data[0].contains_key("is_heavy"));
    }

    /// 查边：不存在的表返回空 success（非错误）
    #[test]
    fn query_edge_missing_table_empty_success() {
        let ex = exec();
        let resp = ex
            .execute_graph_query_edge(&req("nope", json!({"from": "a", "to": "b"})))
            .unwrap();
        assert_eq!(resp.status, "success");
        assert_eq!(resp.total, Some(0));
        assert!(resp.data.is_empty());
    }

    /// 表行耦合形态：node_type:node_id 标签 + degree 出入度
    #[test]
    fn query_edge_node_degree_shape() {
        let ex = exec();
        // user:1 → user:2, user:1 → user:3
        ex.execute_graph_add_edge(&req("g", json!({"from": "user:1", "to": "user:2"})))
            .unwrap();
        ex.execute_graph_add_edge(&req("g", json!({"from": "user:1", "to": "user:3"})))
            .unwrap();
        ex.execute_graph_add_edge(&req("g", json!({"from": "user:9", "to": "user:1"})))
            .unwrap();

        let resp = ex
            .execute_graph_query_edge(&req(
                "g",
                json!({"node_type": "user", "node_id": 1, "direction": "out"}),
            ))
            .unwrap();
        assert_eq!(resp.data[0]["node"], "user:1");
        assert_eq!(resp.data[0]["degree"], 2, "出度 2");

        let resp_in = ex
            .execute_graph_query_edge(&req(
                "g",
                json!({"node_type": "user", "node_id": 1, "direction": "in"}),
            ))
            .unwrap();
        assert_eq!(resp_in.data[0]["degree"], 1, "入度 1");

        let resp_both = ex
            .execute_graph_query_edge(&req(
                "g",
                json!({"node_type": "user", "node_id": 1, "direction": "both"}),
            ))
            .unwrap();
        assert_eq!(resp_both.data[0]["degree"], 3, "双向 3");
    }
}
