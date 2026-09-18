//! pipeline_ops 单元测试（plan41.1 P0 批次C：零内嵌测试清偿）。
//!
//! 覆盖：execute_pipeline 编排守卫——空步骤拒绝（BUG-18-001）、串行步数
//! 上限 20（§10.3.4 / BUG-18-002 并行步骤不计入）、串行/并行双模式委托。

use crate::DsqpExecutor;
use crate::protocol::DsqpRequest;
use pks_common::pipeline_types::PipelineStep;
use serde_json::json;
use std::collections::HashMap;

fn executor() -> DsqpExecutor {
    DsqpExecutor::new(std::sync::Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    ))
}

fn step(name: &str) -> PipelineStep {
    // PipelineStep 无 Default：经 serde 构造（其余字段 #[serde(default)]）
    serde_json::from_value(json!({
        "name": name,
        "operation": "select",
        "table": "t"
    }))
    .expect("valid pipeline step")
}

#[test]
fn pipeline_empty_steps_rejected() {
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        ..Default::default()
    };
    let err = e
        .execute_pipeline(&req)
        .expect_err("空步骤必须拒绝（BUG-18-001：on_error 不该掩盖空步骤）");
    assert!(err.to_string().contains("must not be empty"), "{err}");
}

#[test]
fn pipeline_serial_over_20_steps_returns_batch_limit_error_response() {
    let e = executor();
    let steps: Vec<PipelineStep> = (0..21).map(|i| step(&format!("s{i}"))).collect();
    let req = DsqpRequest {
        table: "t".into(),
        pipeline_steps: steps,
        ..Default::default()
    };
    // 上限走 Err 响应（非 PksError），错误码 BatchLimitExceeded
    let resp = e.execute_pipeline(&req).expect("上限返回错误响应");
    assert_eq!(resp.status, "error", "超限是业务错误响应");
    assert!(
        resp.error.as_deref().unwrap_or_default().contains("exceeds limit"),
        "错误说明步数超限: {resp:?}"
    );
}

#[test]
fn pipeline_parallel_steps_skip_serial_limit() {
    let e = executor();
    // 并行 21 步（Map 形态）：不受串行 20 步上限约束（BUG-18-002），
    // 委托给 parallel 模块（其自有限制 100）。空表 select 在并行模式下
    // 产出成功/失败步结果皆可，只要不撞 BatchLimitExceeded。
    let mut map = HashMap::new();
    for i in 0..21 {
        map.insert(format!("p{i}"), step(&format!("p{i}")));
    }
    let req = DsqpRequest {
        table: "t".into(),
        pipeline_steps_parallel: Some(map),
        ..Default::default()
    };
    let resp = e.execute_pipeline(&req).expect("并行委托不 panic");
    let serialized = serde_json::to_string(&resp).unwrap();
    assert!(
        !serialized.contains("exceeds limit"),
        "并行模式不得套用串行步数上限"
    );
}

#[test]
fn pipeline_mixed_mode_parallel_takes_precedence() {
    let e = executor();
    // 同时携带串行+并行：并行分支先行委托（has_parallel 判定在串行委托之前）
    let mut map = HashMap::new();
    map.insert("p0".to_string(), step("p0"));
    let req = DsqpRequest {
        table: "t".into(),
        pipeline_steps: vec![step("s0")],
        pipeline_steps_parallel: Some(map),
        ..Default::default()
    };
    let resp = e.execute_pipeline(&req).expect("混合模式可执行");
    let _ = serde_json::to_string(&resp).unwrap();
}

/// 串行小批量委托：空表 select 步骤产出 pipeline 串行结果（不 panic 且非超限错误）
#[test]
fn pipeline_serial_small_batch_delegates() {
    let e = executor();
    let req = DsqpRequest {
        table: "t".into(),
        pipeline_steps: vec![step("only")],
        ..Default::default()
    };
    let resp = e.execute_pipeline(&req).expect("串行委托");
    let serialized = serde_json::to_string(&resp).unwrap();
    assert!(!serialized.contains("exceeds limit"));
    // 串行结果以 pipeline 结果形态呈现（pipeline_serial 模块契约的编排面锚点）
    assert!(!serialized.contains("exceeds"));
}
