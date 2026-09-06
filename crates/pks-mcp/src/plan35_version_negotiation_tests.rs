//! plan35：协议版本声明在 MCP 层的透传验证（上帝视角复核补测）
//!
//! 复核背景：版本协商 e2e 直调 `db.execute` 绕过 MCP 层，漏测了
//! `call_dsqp` → `build_request_v2`/`build_request_legacy` 的字段透传——
//! `apply_dsqp_v15_fields` 漏透传 protocol_version 曾使 /dsqp 主路径版本
//! 声明静默丢失（plan37 ① response_format 断链完全同款同位置）。本文件
//! 锁定 MCP 层透传契约，防回归。
//!
//! 探针选择说明：actuate 响应走 call_actuate 的专属形态（非标准
//! DsqpResponse，不经 enrich_response_metadata），不能作协商回显探针；
//! select 是标准响应路径。

use crate::engine::PksDb;
use crate::mcp::McpServer;
use serde_json::json;

fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory 失败");
    McpServer::new(db)
}

/// 通过 MCP create_table 工具注册一张表（schema-first，照抄
/// mcp_tools_call_dsqp_tests 的 create_table 模式）
fn create_table(srv: &McpServer, table: &str) {
    srv.call_create_table(&json!({
        "table_name": table,
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": true},
            {"name": "name", "field_type": "string"},
        ]
    }))
    .expect("create_table 应成功");
}

/// v2 白名单操作（select）：JSON protocol_version 必须透传到
/// DsqpRequest.protocol_version（经 apply_dsqp_v15_fields），响应回显
/// 服务端版本 + 支持操作清单
#[test]
fn v2_route_passes_protocol_version_through() {
    let srv = make_server();
    create_table(&srv, "vnego");
    let args = json!({
        "operation": "query",
        "table": "vnego",
        "protocol_version": "1.0"
    });
    let raw = srv.call_dsqp(&args).expect("query 应成功");
    let resp: serde_json::Value = serde_json::from_str(&raw).expect("响应应为 JSON");
    assert_eq!(
        resp.get("protocol_version").and_then(|v| v.as_str()),
        Some("1.6"),
        "协商响应应回显服务端版本"
    );
    assert!(
        resp.get("supported_operations").is_some(),
        "协商响应应回显支持操作清单"
    );
}

/// legacy 面（backup 等非 v2 白名单操作）声明未来版本 → 版本校验拒绝
/// （被拒即证明声明穿越 legacy 构造抵达了 dispatch 校验点）
#[test]
fn legacy_route_passes_protocol_version_through() {
    let srv = make_server();
    let args = json!({
        "operation": "backup",
        "protocol_version": "9.9"
    });
    let raw = srv
        .call_dsqp(&args)
        .expect("调用本身应成功（错误在响应体内）");
    let resp: serde_json::Value = serde_json::from_str(&raw).expect("响应应为 JSON");
    let err = resp
        .get("error")
        .and_then(|e| e.as_str())
        .unwrap_or_default();
    assert!(
        err.contains("9.9") || err.contains("protocol_version") || err.contains("supports"),
        "legacy 面声明 9.9 应触发版本校验拒绝（证明透传生效），实际: {resp}"
    );
}

/// 未声明版本 → 响应不含协商字段（wire 零变化，MCP 层同样成立）
#[test]
fn v2_route_without_version_keeps_wire_unchanged() {
    let srv = make_server();
    create_table(&srv, "vnego");
    let args = json!({
        "operation": "query",
        "table": "vnego"
    });
    let raw = srv.call_dsqp(&args).expect("query 应成功");
    let resp: serde_json::Value = serde_json::from_str(&raw).expect("响应应为 JSON");
    assert!(
        resp.get("protocol_version").is_none(),
        "未协商响应不得回显 protocol_version"
    );
    assert!(resp.get("supported_operations").is_none());
}
