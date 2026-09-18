//! pipeline_serial 单元测试（plan41.1 P0 批次H：串行管线策略面清偿）。
//!
//! 覆盖：ErrorPolicy 三策略（Continue 记失败+警告 / FailFast 首错即断 /
//! Abort 带已完成步骤收场）、when 条件跳过与放行、retry 策略的尝试计数、
//! 非法步骤操作名的构建期失败。

use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

fn step(name: &str, operation: &str, table: &str) -> serde_json::Value {
    json!({"name": name, "operation": operation, "table": table})
}

fn pipeline_req(steps: Vec<serde_json::Value>, policy: &str) -> crate::protocol::DsqpRequest {
    crate::protocol::DsqpRequest {
        table: "tx".into(),
        pipeline_steps: steps
            .into_iter()
            .map(|s| serde_json::from_value(s).expect("step"))
            .collect(),
        error_policy: Some(policy.into()),
        ..Default::default()
    }
}

#[test]
fn continue_policy_records_failures_and_warnings() {
    let e = executor();
    as_admin(&e, |e| {
        let req = pipeline_req(
            vec![
                step("good1", "select", "tx"),
                step("bad_op", "frobnicate", "tx"), // 构建期失败
                step("good2", "select", "tx"),
            ],
            "continue",
        );
        let resp = e.execute_pipeline(&req).expect("continue 策略收成功");
        // 有失败步骤时状态为 partial_success（warnings 非空 → 非纯 success）
        assert!(
            resp.status == "success" || resp.status == "partial_success",
            "Continue 策略不中断: {}",
            resp.status
        );
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains("bad_op"), "失败步骤入结果: {s}");
        assert!(s.contains("warning"), "A38：失败步骤须生成警告: {s}");
    })
}

#[test]
fn failfast_stops_at_first_error() {
    let e = executor();
    as_admin(&e, |e| {
        let req = pipeline_req(
            vec![step("bad_op", "frobnicate", "tx"), step("never", "select", "tx")],
            "fail_fast",
        );
        let resp = e.execute_pipeline(&req).expect("failfast 错误响应");
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains("bad_op"), "失败步骤名可见: {s}");
        assert!(
            !s.contains("\"never\""),
            "fail_fast 后续步骤不得执行: {s}"
        );
    })
}

#[test]
fn abort_reports_completed_steps() {
    let e = executor();
    as_admin(&e, |e| {
        let req = pipeline_req(
            vec![
                step("first", "select", "tx"),
                step("bad_op", "frobnicate", "tx"),
                step("never", "select", "tx"),
            ],
            "abort",
        );
        let resp = e.execute_pipeline(&req).expect("abort 错误响应");
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains("first"), "已完成步骤入结果: {s}");
        assert!(s.contains("bad_op"), "失败步骤入结果: {s}");
        assert!(!s.contains("\"never\""), "abort 后续步骤不得执行: {s}");
    })
}

#[test]
fn when_condition_skips_step() {
    let e = executor();
    as_admin(&e, |e| {
        // 条件引用不存在字段 → 求值 false → 步骤跳过（记录 skipped）
        let cond_step = json!({
            "name": "conditional",
            "operation": "select",
            "table": "tx",
            "when": {"step": "ghost_step", "field": "no_such_field", "operator": "equals", "value": "x"}
        });
        let req = pipeline_req(vec![step("s1", "select", "tx"), cond_step], "continue");
        let resp = e.execute_pipeline(&req).expect("skip 场景成功");
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains("\"skipped\":true") || s.contains("\"skipped\": true"),
            "条件不满足步骤须记 skipped: {s}");
    })
}

#[test]
fn when_condition_pass_runs_step() {
    let e = executor();
    as_admin(&e, |e| {
        // s1 有结果（空表 select 也产出 result_count）→ 条件 greaterThan -1 恒真
        let cond_step = json!({
            "name": "conditional",
            "operation": "select",
            "table": "tx",
            "when": {"step": "s1", "field": "result_count", "operator": "greaterThan", "value": -1}
        });
        let req = pipeline_req(vec![step("s1", "select", "tx"), cond_step], "continue");
        let resp = e.execute_pipeline(&req).expect("条件通过场景成功");
        let s = serde_json::to_string(&resp).unwrap();
        assert!(
            !s.contains("\"skipped\":true"),
            "条件通过的步骤不得记 skipped: {s}"
        );
        assert!(
            s.contains("conditional"),
            "条件通过的步骤照常入 step_results"
        );
    })
}

#[test]
fn retry_policy_records_attempts() {
    let e = executor();
    as_admin(&e, |e| {
        // 幽灵表 select 持续失败 → retry.max_attempts=3 → 尝试 3 次
        let retry_step = json!({
            "name": "flaky",
            "operation": "select",
            "table": "ghost",
            "retry": {"max_attempts": 3, "delay_ms": 0}
        });
        let req = pipeline_req(vec![retry_step], "continue");
        let resp = e.execute_pipeline(&req).expect("retry 场景收成功");
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains("flaky"), "失败步骤入结果: {s}");
        assert!(s.contains("\"attempts\":3") || s.contains("\"attempts\": 3"),
            "重试后尝试数应为 3: {s}");
    })
}
