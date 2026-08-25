// auto_embed（executor 侧 impl 块）随 ai-native feature 门控；关闭时本文件不参与编译。
#![cfg(feature = "ai-native")]
//! executor/auto_embed.rs coverage tests
//!
//! Targets: 3 pub fn of DsqpExecutor - 100% reachable lines
//! - execute_auto_embed_config: configure Auto-Embed provider (5 branches + 2 Err)
//! - execute_auto_embed_status: query Auto-Embed state
//! - execute_auto_embed: run text embedding (1 Err + 1 Ok)
//!
//! embed_config/embed_manager are internal RwLock accessors, covered indirectly
//! via the public API.

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::{Value, json};
use std::sync::Arc;

/// Build an in-memory executor.
fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("failed to create in-memory backend"));
    DsqpExecutor::new(storage)
}

/// Build a single-row DsqpRequest with the given JSON object as `data`.
fn req_with_data(table: &str, data: Value) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

// ============================================================
// execute_auto_embed_config - happy paths
// ============================================================

/// Missing provider falls back to "dummy"; missing dimension → dummy 最小维度 256
/// （b917e4b4 起响应报告实际生效维度 manager.dimension()，dummy 钳到 ≥256）。
#[test]
fn config_defaults_to_dummy_provider_and_dim_256() {
    let executor = make_executor();
    let req = req_with_data("t", json!({}));

    let resp = executor
        .execute_auto_embed_config(&req)
        .expect("default config should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "auto_embed_config");
    assert_eq!(resp.total, Some(1));
    let row = &resp.data[0];
    assert_eq!(row["status"], Value::from("configured"));
    assert_eq!(row["provider"], Value::from("dummy"));
    assert_eq!(row["dimension"], Value::from(256u64));
    assert_eq!(row["enabled"], Value::from(true));
}

/// Explicit provider="dummy" + dimension=320 (≥256) should be reflected precisely.
/// （<256 会被钳到 256——dummy 最小维度契约。）
#[test]
fn config_dummy_provider_with_custom_dimension() {
    let executor = make_executor();
    let req = req_with_data("tbl", json!({"provider": "dummy", "dimension": 320}));

    let resp = executor
        .execute_auto_embed_config(&req)
        .expect("dummy + dim=320 should succeed");

    let row = &resp.data[0];
    assert_eq!(row["provider"], Value::from("dummy"));
    assert_eq!(row["dimension"], Value::from(320u64));
    assert_eq!(row["enabled"], Value::from(true));
}

/// provider="passthrough" creates a manager; response echoes cfg.provider_type.
/// PassthroughProvider::dimension() = 0（不做嵌入，无维度概念）。
#[test]
fn config_passthrough_provider_reflected_in_response() {
    let executor = make_executor();
    let req = req_with_data("t", json!({"provider": "passthrough"}));

    let resp = executor
        .execute_auto_embed_config(&req)
        .expect("passthrough should succeed");

    let row = &resp.data[0];
    assert_eq!(row["provider"], Value::from("passthrough"));
    assert_eq!(row["dimension"], Value::from(0u64));
    assert_eq!(row["enabled"], Value::from(true));
}

/// provider="remote" with remote_endpoint should succeed.
#[test]
fn config_remote_provider_with_endpoint() {
    // "remote" 不再是合法 provider 名（远程服务一律经预设 zhipu/tongyi/… 或
    // embedding_impl 插件配置）——应显式拒绝而非静默接受。
    let executor = make_executor();
    let req = req_with_data(
        "t",
        json!({"provider": "remote", "remote_endpoint": "http://localhost:11434/api"}),
    );

    let err = executor
        .execute_auto_embed_config(&req)
        .expect_err("unknown provider 'remote' must be rejected");
    let msg = format!("{}", err);
    assert!(
        msg.contains("unknown provider"),
        "error should mention unknown provider, got: {}",
        msg
    );
}

/// The table field propagates from request to response.
#[test]
fn config_propagates_table_from_request() {
    let executor = make_executor();
    let req = req_with_data("my_table_x", json!({}));

    let resp = executor
        .execute_auto_embed_config(&req)
        .expect("config should succeed");

    assert_eq!(resp.table, "my_table_x");
}

/// response.enabled is always true (EmbedConfig hard-codes enabled=true).
#[test]
fn config_response_always_reports_enabled_true() {
    let executor = make_executor();
    let req = req_with_data("t", json!({"provider": "dummy"}));

    let resp = executor
        .execute_auto_embed_config(&req)
        .expect("config should succeed");

    assert_eq!(resp.data[0]["enabled"], Value::from(true));
}

/// On success, error / error_code must be None.
#[test]
fn config_success_has_no_error_fields() {
    let executor = make_executor();
    let req = req_with_data("t", json!({}));

    let resp = executor
        .execute_auto_embed_config(&req)
        .expect("config should succeed");

    assert!(resp.error.is_none(), "error must be None");
    assert!(resp.error_code.is_none(), "error_code must be None");
}

// ============================================================
// execute_auto_embed_config - error paths
// ============================================================

/// provider="remote" without remote_endpoint -> ConfigError.
#[test]
fn config_remote_without_endpoint_returns_config_error() {
    let executor = make_executor();
    let req = req_with_data("t", json!({"provider": "remote"}));

    let err = executor
        .execute_auto_embed_config(&req)
        .expect_err("remote without endpoint must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("embed config error")
            || msg.contains("remote_endpoint")
            || msg.contains("config"),
        "error message should mention config context, got: {}",
        msg
    );
}

/// Unknown provider_type -> ConfigError (B129: no silent fallback).
#[test]
fn config_unknown_provider_returns_config_error() {
    let executor = make_executor();
    let req = req_with_data("t", json!({"provider": "nonexistent_provider"}));

    let err = executor
        .execute_auto_embed_config(&req)
        .expect_err("unknown provider must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("config") || msg.contains("nonexistent_provider"),
        "error should mention the unknown provider, got: {}",
        msg
    );
}

// ============================================================
// execute_auto_embed_status
// ============================================================

/// Default executor status reflects dummy/256 (initialised in state.rs).
#[test]
fn status_default_executor_reports_dummy_dim_256() {
    let executor = make_executor();
    let req = DsqpRequest::default();

    let resp = executor
        .execute_auto_embed_status(&req)
        .expect("status query should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "auto_embed_status");
    assert_eq!(resp.table, "auto_embed");
    assert_eq!(resp.total, Some(1));

    let row = &resp.data[0];
    assert_eq!(row["status"], Value::from("ok"));
    assert_eq!(row["enabled"], Value::from(true));
    // DummyProvider::name() returns "dummy-hash"
    assert_eq!(row["provider"], Value::from("dummy-hash"));
    assert_eq!(row["dimension"], Value::from(256u64));
}

/// After reconfig, status reflects the new state.
#[test]
fn status_after_config_reflects_new_state() {
    let executor = make_executor();

    let cfg_req = req_with_data("t", json!({"provider": "dummy", "dimension": 320}));
    executor
        .execute_auto_embed_config(&cfg_req)
        .expect("config should succeed");

    let resp = executor
        .execute_auto_embed_status(&DsqpRequest::default())
        .expect("status query should succeed");

    let row = &resp.data[0];
    assert_eq!(row["dimension"], Value::from(320u64));
    // DummyProvider::name() returns "dummy-hash"
    assert_eq!(row["provider"], Value::from("dummy-hash"));
}

/// status.provider comes from manager.provider_name(); switching to passthrough
/// surfaces "passthrough".
#[test]
fn status_provider_name_comes_from_manager() {
    let executor = make_executor();

    let cfg_req = req_with_data("t", json!({"provider": "passthrough"}));
    executor
        .execute_auto_embed_config(&cfg_req)
        .expect("config should succeed");

    let resp = executor
        .execute_auto_embed_status(&DsqpRequest::default())
        .expect("status query should succeed");

    let row = &resp.data[0];
    assert_eq!(row["provider"], Value::from("passthrough"));
}

// ============================================================
// execute_auto_embed
// ============================================================

/// Default executor + text="hello" -> returns a 256-dim vector.
#[test]
fn embed_default_returns_vector_of_default_dimension() {
    let executor = make_executor();
    let req = req_with_data("t", json!({"text": "hello world"}));

    let resp = executor
        .execute_auto_embed(&req)
        .expect("embed should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "auto_embed");
    assert_eq!(resp.total, Some(1));

    let row = &resp.data[0];
    assert_eq!(row["status"], Value::from("ok"));
    // DummyProvider::name() returns "dummy-hash"
    assert_eq!(row["provider"], Value::from("dummy-hash"));
    assert_eq!(row["length"], Value::from(256u64));

    let vec = row["vector"].as_array().expect("vector should be an array");
    assert_eq!(vec.len(), 256);
}

/// Missing text field -> ValidationError.
#[test]
fn embed_without_text_returns_validation_error() {
    let executor = make_executor();
    let req = req_with_data("t", json!({}));

    let err = executor
        .execute_auto_embed(&req)
        .expect_err("missing text must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("text") || msg.contains("field") || msg.contains("字段"),
        "error should mention text field, got: {}",
        msg
    );
}

/// text field present but non-string (e.g. number) -> ValidationError.
#[test]
fn embed_with_non_string_text_returns_validation_error() {
    let executor = make_executor();
    let req = req_with_data("t", json!({"text": 12345}));

    let err = executor
        .execute_auto_embed(&req)
        .expect_err("non-string text must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("text") || msg.contains("field") || msg.contains("字段"),
        "error should mention text field, got: {}",
        msg
    );
}

/// After reconfig, embed uses the new dimension.
#[test]
fn embed_after_config_uses_new_dimension() {
    let executor = make_executor();

    let cfg_req = req_with_data("t", json!({"provider": "dummy", "dimension": 320}));
    executor
        .execute_auto_embed_config(&cfg_req)
        .expect("config should succeed");

    let embed_req = req_with_data("t", json!({"text": "test"}));
    let resp = executor
        .execute_auto_embed(&embed_req)
        .expect("embed should succeed");

    let row = &resp.data[0];
    assert_eq!(row["length"], Value::from(320u64));
    let vec = row["vector"].as_array().expect("vector should be an array");
    assert_eq!(vec.len(), 320);
}

/// The table field propagates from request to response.
#[test]
fn embed_propagates_table_from_request() {
    let executor = make_executor();
    let req = req_with_data("vec_table", json!({"text": "x"}));

    let resp = executor
        .execute_auto_embed(&req)
        .expect("embed should succeed");

    assert_eq!(resp.table, "vec_table");
}

/// Dummy provider is deterministic: same text twice yields the same vector.
#[test]
fn embed_dummy_provider_is_deterministic() {
    let executor = make_executor();
    let req1 = req_with_data("t", json!({"text": "deterministic text"}));
    let req2 = req_with_data("t", json!({"text": "deterministic text"}));

    let v1 = executor
        .execute_auto_embed(&req1)
        .expect("embed 1 should succeed")
        .data[0]["vector"]
        .clone();
    let v2 = executor
        .execute_auto_embed(&req2)
        .expect("embed 2 should succeed")
        .data[0]["vector"]
        .clone();

    assert_eq!(v1, v2, "dummy provider should be deterministic");
}

/// Different texts should yield different vectors (hash-based embedding).
#[test]
fn embed_different_texts_yield_different_vectors() {
    let executor = make_executor();
    let req1 = req_with_data("t", json!({"text": "first text"}));
    let req2 = req_with_data("t", json!({"text": "second text"}));

    let v1 = executor
        .execute_auto_embed(&req1)
        .expect("embed 1 should succeed")
        .data[0]["vector"]
        .clone();
    let v2 = executor
        .execute_auto_embed(&req2)
        .expect("embed 2 should succeed")
        .data[0]["vector"]
        .clone();

    assert_ne!(v1, v2, "different texts should yield different vectors");
}

/// Empty-string text is a valid input (as_str returns Some("")).
#[test]
fn embed_empty_string_text_is_accepted() {
    let executor = make_executor();
    let req = req_with_data("t", json!({"text": ""}));

    let resp = executor
        .execute_auto_embed(&req)
        .expect("empty text should embed");

    let row = &resp.data[0];
    assert_eq!(row["status"], Value::from("ok"));
    let vec = row["vector"].as_array().expect("vector should be an array");
    assert_eq!(vec.len(), 256);
}
