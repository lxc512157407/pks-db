//! 配置生效视图（plan26 3.1）：GET /api/config/effective
//!
//! 每个配置项返回 实际生效值 + 来源层标注，回答"改了为什么不生效"：
//!  - **default**：与 `PksConfig::default()` 相同（未被任何层覆盖）
//!  - **toml|env**：与默认不同、且数据目录存在 pks.toml（env 覆盖在
//!    `PksConfig::load` 内已烘入快照，运行时无法区分两者，合并标注）
//!  - **runtime**：与默认不同的其余情况——典型是 PUT /api/config 热切换
//!    后的新快照值，以及 2a/2b/2c 原子覆盖与快照不一致时的实际生效值
//!
//! 诚实边界（不造假来源）：
//!  - instance/table 分层（ConfigHierarchy）当前零运行时消费——返回空
//!    数组 + notes 说明，不虚构覆盖
//!  - env 与 toml 无法区分（load 时已合并），标注为 "toml|env"

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::{Value, json};

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use super::{config::config_path, err, ok};

/// 递归 diff 两个 JSON 配置树，输出 `字段路径 → {value, source}` 扁平表。
///
/// 叶子节点：old 缺失或值不同 → 记录 new 值 + 来源；相同 → default。
fn flatten_with_source(
    prefix: &str,
    default: &Value,
    live: &Value,
    toml_exists: bool,
    out: &mut serde_json::Map<String, Value>,
) {
    match (default, live) {
        (Value::Object(d), Value::Object(l)) => {
            for (k, lv) in l {
                let dv = d.get(k);
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                match dv {
                    Some(dv) if dv.is_object() && lv.is_object() => {
                        flatten_with_source(&path, dv, lv, toml_exists, out);
                    }
                    Some(dv) if dv == lv => {
                        out.insert(path, json!({ "value": lv, "source": "default" }));
                    }
                    Some(_dv) => {
                        let source = if toml_exists { "toml|env" } else { "runtime" };
                        out.insert(path, json!({ "value": lv, "source": source }));
                    }
                    // live 有而 default 没有（新配置字段）：视作 toml|env 或 runtime
                    None => {
                        let source = if toml_exists { "toml|env" } else { "runtime" };
                        out.insert(path, json!({ "value": lv, "source": source }));
                    }
                }
            }
        }
        // 顶层不是对象（不会发生，PksConfig 序列化总是对象）：原样记录
        _ => {
            out.insert(
                prefix.to_string(),
                json!({ "value": live, "source": "unknown" }),
            );
        }
    }
}

/// 2a/2b/2c 运行时原子覆盖：与快照不一致的字段标注 runtime_override
/// （快照值 ≠ 实际生效值——调参器可能已把基线刷走，覆盖仍压制）。
fn runtime_overrides() -> Vec<Value> {
    let mut out = Vec::new();
    #[cfg(feature = "vector-search")]
    {
        let ef =
            crate::storage::vector::EF_SEARCH_RUNTIME.load(std::sync::atomic::Ordering::Relaxed);
        if ef > 0 {
            out.push(json!({
                "field": "hnsw.ef_search",
                "effective": ef,
                "note": "admin override armed (plan26 2b)",
            }));
        }
        let entries =
            crate::storage::vector::MAX_ENTRIES_RUNTIME.load(std::sync::atomic::Ordering::Relaxed);
        if entries > 0 {
            out.push(json!({
                "field": "semantic_cache.max_entries",
                "effective": entries,
                "note": "admin override armed (plan26 2c)",
            }));
        }
    }
    #[cfg(feature = "fulltext")]
    {
        let k1 = crate::storage::bm25::effective_k1(0.0);
        // effective_k1(0.0)：回落 0.0 说明未设置覆盖（配置基线不可能为 0）
        if k1 != 0.0 {
            out.push(json!({
                "field": "bm25.k1",
                "effective": k1,
                "note": "admin override armed (plan26 2b)",
            }));
        }
        let b = crate::storage::bm25::effective_b(2.0);
        // effective_b(2.0)：回落 2.0 说明未设置覆盖（配置基线必在 [0,1]）
        if b != 2.0 {
            out.push(json!({
                "field": "bm25.b",
                "effective": b,
                "note": "admin override armed (plan26 2b)",
            }));
        }
    }
    out
}

/// GET /api/config/effective — 生效配置 + 来源层
pub fn handle_effective_config(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let cfg = match server.db.export_config() {
        Ok(c) => c,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export_config: {}", e)),
            ));
        }
    };

    let live = match serde_json::to_value(&cfg) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("serialize: {}", e)),
            ));
        }
    };
    let default = serde_json::to_value(crate::config::PksConfig::default())
        .expect("PksConfig::default serializable");

    let toml_exists = config_path().exists();
    let mut fields = serde_json::Map::new();
    flatten_with_source("", &default, &live, toml_exists, &mut fields);

    let data = json!({
        "effective": live,
        "fields": Value::Object(fields),
        // instance/table 分层：ConfigHierarchy 有定义但零运行时消费——
        // 诚实返回空，不虚构覆盖（plan26 3.2 表级遮蔽警告的前提）
        "instance_overrides": [],
        "table_overrides": [],
        "runtime_overrides": runtime_overrides(),
        "notes": "来源层：default=未覆盖 | toml|env=pks.toml 存在时与默认不同的\
                  字段（env 已在加载时烘入，无法区分）| runtime=热切换新值；\
                  runtime_overrides=管理员原子覆盖压制调参基线的字段",
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

#[cfg(test)]
mod effective_handler_tests {
    use super::*;
    use http_body_util::BodyExt;

    #[tokio::test]
    async fn effective_config_returns_object() {
        let server = McpServer::new(crate::engine::PksDb::open_memory().expect("open"));
        let resp = handle_effective_config(&server).expect("effective");
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b.to_bytes()).unwrap();
        assert!(v["data"].is_object(), "{v}");
    }
}
