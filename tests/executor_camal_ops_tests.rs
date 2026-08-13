#![allow(clippy::cognitive_complexity)]
//! executor/dedup_graph_altindex_camal/camal_ops.rs 覆盖率测试。
//!
//! 覆盖 DsqpExecutor 的 2 个 CAMAL 公共方法：
//! - execute_camal_tune：自动调优（默认参数 + 自定义工作负载 + 多轮 + RL 阈值返回）
//! - execute_camal_status：查询调优状态（未调优 error + 已调优 success 含 summary）
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;
use std::sync::Arc;

// ============================================================
// helpers
// ============================================================

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存 backend 失败"));
    DsqpExecutor::new(storage)
}

fn make_request(table: &str, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

// ============================================================
// execute_camal_tune
// ============================================================

/// 默认参数调优应成功返回 CAMAL 参数 + RL GPU 阈值。
#[test]
fn camal_tune_with_defaults_succeeds() {
    // Arrange
    let exec = make_executor();
    let req = make_request("t1", json!({}));

    // Act
    let resp = exec.execute_camal_tune(&req).expect("默认参数调优应成功");

    // Assert — 返回 success + 完整 CAMAL 参数字段
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "camal_tune");
    assert_eq!(resp.table, "t1");
    assert_eq!(resp.total, Some(1));

    let data = &resp.data[0];
    // Bitcask 参数四元组
    assert!(data.get("region_size_mb").is_some(), "应含 region_size_mb");
    assert!(
        data.get("gc_threshold_regions").is_some(),
        "应含 gc_threshold_regions"
    );
    assert!(
        data.get("batch_buffer_kb").is_some(),
        "应含 batch_buffer_kb"
    );
    assert!(
        data.get("flush_interval_ms").is_some(),
        "应含 flush_interval_ms"
    );
    // 调优结果元信息
    assert!(
        data.get("improvement_pct").is_some(),
        "应含 improvement_pct"
    );
    assert!(data.get("reason").is_some(), "应含 reason");
    assert!(
        data.get("configs_explored").is_some(),
        "应含 configs_explored"
    );
    // A78 RL GPU 阈值
    assert!(
        data.get("rl_sm2_threshold").is_some(),
        "应含 rl_sm2_threshold"
    );
    assert!(
        data.get("rl_sm3_threshold").is_some(),
        "应含 rl_sm3_threshold"
    );
    assert!(
        data.get("rl_sm9_threshold").is_some(),
        "应含 rl_sm9_threshold"
    );
}

/// 自定义工作负载参数（write_heavy + large_data）应成功调优。
#[test]
fn camal_tune_with_custom_workload_succeeds() {
    // Arrange — 高写入 + 大数据量（>1GB）
    let exec = make_executor();
    let req = make_request(
        "t2",
        json!({
            "write_ratio": 0.8,
            "read_ratio": 0.15,
            "range_ratio": 0.05,
            "data_size": 2_000_000_000_u64,
            "key_size": 32_u64,
            "value_size": 1024_u64,
            "update_frequency": 0.5_f64,
            "write_weight": 2.0_f64,
            "read_weight": 0.5_f64,
            "space_weight": 0.1_f64
        }),
    );

    // Act
    let resp = exec.execute_camal_tune(&req).expect("自定义负载调优应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data[0]["rounds"], json!(3), "默认 rounds=3");
}

/// 指定 tune_rounds=5 应反映在返回的 rounds 字段。
#[test]
fn camal_tune_with_custom_rounds_reflects_in_response() {
    // Arrange
    let exec = make_executor();
    let mut req = make_request("t3", json!({}));
    req.tune_rounds = Some(5);

    // Act
    let resp = exec.execute_camal_tune(&req).expect("5 轮调优应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data[0]["rounds"], json!(5), "rounds 应为 5");
}

/// 连续两次调优同一表应成功（tuner 复用 entry）。
#[test]
fn camal_tune_twice_same_table_reuses_tuner() {
    // Arrange
    let exec = make_executor();
    let req = make_request("t4", json!({}));

    // Act — 两次调优
    let resp1 = exec.execute_camal_tune(&req).expect("第一次调优");
    let resp2 = exec.execute_camal_tune(&req).expect("第二次调优");

    // Assert — 两次都成功
    assert_eq!(resp1.status, "success");
    assert_eq!(resp2.status, "success");
}

// ============================================================
// execute_camal_status
// ============================================================

/// 未调优的表查询状态应返回 error（tuner 不存在）。
#[test]
fn camal_status_on_uninitialized_table_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = make_request("ghost", json!({}));

    // Act
    let resp = exec
        .execute_camal_status(&req)
        .expect("未调优表应返回 Ok(error_response)");

    // Assert
    assert_eq!(resp.status, "error", "未调优表应为 error 状态");
    assert_eq!(resp.operation, "camal_status");
    assert_eq!(resp.total, Some(0));
    assert!(
        resp.error
            .as_ref()
            .map(|e| e.contains("不存在") || e.contains("camal_tune"))
            .unwrap_or(false),
        "错误应提示需先执行 camal_tune"
    );
}

/// 调优后查询状态应返回 success 含 summary 字段。
#[test]
fn camal_status_after_tune_returns_summary() {
    // Arrange
    let exec = make_executor();
    let tune_req = make_request("t5", json!({}));
    exec.execute_camal_tune(&tune_req)
        .expect("先调优以初始化 tuner");

    let status_req = make_request("t5", json!({}));

    // Act
    let resp = exec
        .execute_camal_status(&status_req)
        .expect("查询已调优表状态应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "camal_status");
    assert_eq!(resp.table, "t5");
    assert_eq!(resp.total, Some(1));

    let data = &resp.data[0];
    assert!(data.get("rounds").is_some(), "应含 rounds");
    assert!(
        data.get("configs_explored").is_some(),
        "应含 configs_explored"
    );
    assert!(data.get("best_cost").is_some(), "应含 best_cost");
    assert!(data.get("best_region_mb").is_some(), "应含 best_region_mb");
    assert!(
        data.get("best_gc_threshold").is_some(),
        "应含 best_gc_threshold"
    );
    assert!(data.get("best_batch_kb").is_some(), "应含 best_batch_kb");
    assert!(data.get("best_flush_ms").is_some(), "应含 best_flush_ms");
}

/// 不同表的 CAMAL 状态相互隔离。
#[test]
fn camal_status_isolated_per_table() {
    // Arrange
    let exec = make_executor();
    // 只调优 t6，不调优 t7
    exec.execute_camal_tune(&make_request("t6", json!({})))
        .expect("调优 t6");

    // Act
    let status_tuned = exec
        .execute_camal_status(&make_request("t6", json!({})))
        .expect("t6 状态");
    let status_untuned = exec
        .execute_camal_status(&make_request("t7", json!({})))
        .expect("t7 状态");

    // Assert — t6 已调优，t7 未调优
    assert_eq!(status_tuned.status, "success");
    assert_eq!(status_untuned.status, "error");
}
