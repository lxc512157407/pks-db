//! Pipeline 串行执行模块
//!
//! 职责：
//! 1. 按顺序逐步执行 Pipeline 步骤
//! 2. 支持条件路由（when）、重试（retry）、错误处理（on_error）
//! 3. 支持三种错误策略：FailFast、Abort（逆序回滚）、Continue
//! 4. 维护执行上下文 context，支持跨步骤条件依赖

use super::super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse, DsqpWarning};
use crate::storage::pipeline::{
    self as pipe, ErrorPolicy, PipelineExecutor, PipelineResult, PipelineStepResult,
};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 串行执行 Pipeline 步骤
    ///
    /// 按顺序执行每个步骤，维护上下文 context 以支持条件路由，
    /// 根据 ErrorPolicy 在失败时决定中止/回滚/继续。
    pub(crate) fn execute_pipeline_serial(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let all_steps = req.pipeline_steps.clone();
        // B21: Pipeline 步数上限检查（与 Saga 的 MAX_BATCH_STEPS 对齐）
        if let Some(err_resp) = Self::check_pipeline_steps_limit(&all_steps, req) {
            return Ok(err_resp);
        }
        let policy = Self::resolve_error_policy(req);
        let mut step_results: Vec<PipelineStepResult> = Vec::new();
        let mut context: HashMap<String, serde_json::Value> = HashMap::new();
        // 追踪已成功执行的步骤（用于 Abort 回滚）
        let mut completed_steps: Vec<(usize, &pipe::PipelineStep)> = Vec::new();
        // H10 修复：捕获每个成功步骤的响应，用于精确回滚（INSERT 需要知道生成的 key）
        let mut step_responses: Vec<Vec<HashMap<String, serde_json::Value>>> = Vec::new();
        for (step_idx, step) in all_steps.iter().enumerate() {
            // 条件检查：不满足 when 则跳过
            if Self::is_step_skipped(step, &context, &mut step_results) {
                continue;
            }
            // 构建步骤请求，如果失败则记录错误并根据策略决定是否继续
            let step_req = match Self::build_step_request(step) {
                Ok(mut r) => {
                    // ADR-039 meta 透传：外层意图声明继承到内层（整链单确认）
                    r.meta = req.meta.clone();
                    r
                }
                Err(error) => {
                    Self::record_step_failure(
                        step,
                        1,
                        &error.to_string(),
                        &mut step_results,
                        &mut context,
                    );
                    if policy == ErrorPolicy::FailFast {
                        return self.failfast_on_step_error(
                            req,
                            step,
                            step_results,
                            error.to_string(),
                        );
                    }
                    if policy == ErrorPolicy::Abort {
                        return self.abort_on_step_error(
                            req,
                            step,
                            step_results,
                            error.to_string(),
                            &completed_steps,
                            &step_responses,
                        );
                    }
                    // Continue 策略：跳过失败步骤继续执行
                    continue;
                }
            };
            let max_attempts = Self::resolve_max_attempts(step);
            let (attempts, outcome) = self.execute_step_with_retry(&step_req, max_attempts);
            match outcome {
                Ok(resp) => {
                    Self::record_step_success(
                        step,
                        attempts,
                        &resp,
                        &mut step_results,
                        &mut context,
                    );
                    completed_steps.push((step_idx, step));
                    step_responses.push(resp.data.clone()); // H10: 捕获响应用于回滚
                }
                Err(error) => {
                    Self::record_step_failure(
                        step,
                        attempts,
                        &error,
                        &mut step_results,
                        &mut context,
                    );
                    if policy == ErrorPolicy::FailFast {
                        return self.failfast_on_step_error(req, step, step_results, error);
                    }
                    if policy == ErrorPolicy::Abort {
                        return self.abort_on_step_error(
                            req,
                            step,
                            step_results,
                            error,
                            &completed_steps,
                            &step_responses,
                        );
                    }
                    // Continue 策略：跳过失败步骤继续执行
                }
            }
        }
        // A38: Continue 模式下为失败步骤生成 warning
        let warnings = Self::build_continue_warnings(&step_results, policy);
        let result = PipelineExecutor::success(step_results);
        Ok(Self::build_pipeline_success_response(req, result, warnings))
    }

    /// 校验 Pipeline 步数上限，超限返回错误响应
    fn check_pipeline_steps_limit(
        all_steps: &[pipe::PipelineStep],
        req: &DsqpRequest,
    ) -> Option<DsqpResponse> {
        const MAX_PIPELINE_STEPS: usize = 100;
        if all_steps.len() <= MAX_PIPELINE_STEPS {
            return None;
        }
        Some(DsqpResponse {
            status: "error".into(),
            data: vec![],
            total: None,
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: Some(format!(
                "pipeline step count {} exceeds limit {}",
                all_steps.len(),
                MAX_PIPELINE_STEPS
            )),
            error_code: Some(DsqpErrorCode::BatchLimitExceeded),
            retryable: Some(false),
            ..Default::default()
        })
    }

    /// 解析错误策略，缺省为 FailFast
    fn resolve_error_policy(req: &DsqpRequest) -> pipe::ErrorPolicy {
        req.error_policy
            .as_deref()
            .and_then(|p| serde_json::from_value::<pipe::ErrorPolicy>(json!(p)).ok())
            .unwrap_or(pipe::ErrorPolicy::FailFast)
    }

    /// 判断步骤是否因 when 条件不满足而跳过；若是则记录 skipped 结果并返回 true
    fn is_step_skipped(
        step: &pipe::PipelineStep,
        context: &HashMap<String, serde_json::Value>,
        step_results: &mut Vec<PipelineStepResult>,
    ) -> bool {
        let Some(ref cond) = step.when else {
            return false;
        };
        if PipelineExecutor::evaluate_condition(cond, context) {
            return false;
        }
        step_results.push(PipelineStepResult {
            name: step.name.clone(),
            success: false,
            skipped: true,
            rows_affected: 0,
            attempts: 0,
            error: None,
            output: vec![],
        });
        true
    }

    /// 由 Pipeline 步骤构建对应的 DsqpRequest
    fn build_step_request(step: &pipe::PipelineStep) -> PksResult<DsqpRequest> {
        Ok(DsqpRequest {
            operation: Self::parse_operation(&step.operation)?,
            table: step.table.clone(),
            data: serde_json::Value::Object(step.data.clone().into_iter().collect()),
            filters: step.filters.clone(),
            ..Default::default()
        })
    }

    /// 解析步骤最大重试次数；B11: 防御 max_attempts=0 导致的死循环/空执行
    fn resolve_max_attempts(step: &pipe::PipelineStep) -> u32 {
        step.retry
            .as_ref()
            .map(|r| r.max_attempts)
            .unwrap_or(1)
            .max(1)
    }

    /// 含重试地执行单个步骤请求，返回 (实际尝试次数, 结果)
    fn execute_step_with_retry(
        &self,
        step_req: &DsqpRequest,
        max_attempts: u32,
    ) -> (u32, Result<DsqpResponse, String>) {
        let mut attempts = 0;
        let mut last_error: Option<String> = None;
        for _ in 0..max_attempts {
            attempts += 1;
            match self.execute(step_req) {
                Ok(resp) => return (attempts, Ok(resp)),
                Err(e) => last_error = Some(e.to_string()),
            }
        }
        (attempts, Err(last_error.unwrap_or_default()))
    }

    /// 记录步骤成功：构造 step_result 并更新 context
    fn record_step_success(
        step: &pipe::PipelineStep,
        attempts: u32,
        resp: &DsqpResponse,
        step_results: &mut Vec<PipelineStepResult>,
        context: &mut HashMap<String, serde_json::Value>,
    ) {
        let output: Vec<serde_json::Value> = resp.data.iter().map(|row| json!(row)).collect();
        let step_result = PipelineStepResult {
            name: step.name.clone(),
            success: true,
            skipped: false,
            rows_affected: resp.total.unwrap_or(0),
            attempts,
            error: None,
            output: output.clone(),
        };
        context.insert(
            step.name.clone(),
            json!({ "success": true, "rows_affected": resp.total.unwrap_or(0), "output": output }),
        );
        step_results.push(step_result);
    }

    /// 记录步骤失败：构造 step_result 并更新 context
    fn record_step_failure(
        step: &pipe::PipelineStep,
        attempts: u32,
        error: &str,
        step_results: &mut Vec<PipelineStepResult>,
        context: &mut HashMap<String, serde_json::Value>,
    ) {
        let step_result = PipelineStepResult {
            name: step.name.clone(),
            success: false,
            skipped: false,
            rows_affected: 0,
            attempts,
            error: Some(error.to_string()),
            output: vec![],
        };
        context.insert(
            step.name.clone(),
            json!({ "success": false, "error": error }),
        );
        step_results.push(step_result);
    }

    /// FailFast 策略下处理步骤失败：执行 on_error 处理器后返回错误响应
    fn failfast_on_step_error(
        &self,
        req: &DsqpRequest,
        step: &pipe::PipelineStep,
        step_results: Vec<PipelineStepResult>,
        error: String,
    ) -> PksResult<DsqpResponse> {
        let error_triggered = self.run_on_error_handlers(req)?;
        let result =
            PipelineExecutor::failure(step_results, step.name.clone(), error, error_triggered);
        Ok(Self::build_failfast_response(req, result))
    }

    /// Abort 策略下处理步骤失败：逆序回滚已成功步骤后返回 aborted 响应
    fn abort_on_step_error(
        &self,
        req: &DsqpRequest,
        step: &pipe::PipelineStep,
        step_results: Vec<PipelineStepResult>,
        error: String,
        completed_steps: &[(usize, &pipe::PipelineStep)],
        step_responses: &[Vec<HashMap<String, serde_json::Value>>],
    ) -> PksResult<DsqpResponse> {
        let rollback_results = self.rollback_completed_steps(completed_steps, step_responses)?;
        let result = PipelineExecutor::failure(step_results, step.name.clone(), error, false);
        Ok(Self::build_abort_response(req, result, rollback_results))
    }

    /// 顺序执行 on_error 处理器，返回是否有任一处理器执行成功
    fn run_on_error_handlers(&self, req: &DsqpRequest) -> PksResult<bool> {
        let mut error_triggered = false;
        for error_step in &req.on_error {
            let error_req = DsqpRequest {
                operation: Self::parse_operation(&error_step.operation)?,
                table: error_step.table.clone(),
                data: serde_json::Value::Object(error_step.data.clone().into_iter().collect()),
                filters: error_step.filters.clone(),
                ..Default::default()
            };
            if self.execute(&error_req).is_ok() {
                error_triggered = true;
            }
        }
        Ok(error_triggered)
    }

    /// 逆序回滚已成功执行的步骤，返回每个步骤的回滚结果
    fn rollback_completed_steps(
        &self,
        completed_steps: &[(usize, &pipe::PipelineStep)],
        step_responses: &[Vec<HashMap<String, serde_json::Value>>],
    ) -> PksResult<Vec<serde_json::Value>> {
        let mut rollback_results = Vec::new();
        // 逆序回滚（后执行的先回滚）
        for (i, &(_, done_step)) in completed_steps.iter().rev().enumerate() {
            let rev_idx = completed_steps.len() - 1 - i;
            let resp_data = step_responses.get(rev_idx);
            let rollback_filters = Self::build_rollback_filters(done_step, resp_data);
            let rollback_req = DsqpRequest {
                operation: Self::reverse_operation(&done_step.operation),
                table: done_step.table.clone(),
                filters: rollback_filters,
                data: serde_json::Value::Object(done_step.data.clone().into_iter().collect()),
                ..Default::default()
            };
            let rollback_ok = self.execute(&rollback_req).is_ok();
            rollback_results.push(json!({
                "step": done_step.name,
                "operation": done_step.operation,
                "rollback_success": rollback_ok,
            }));
        }
        Ok(rollback_results)
    }

    /// 构建回滚过滤条件；H10: 对 INSERT 操作用响应中 id 精确定位回滚目标
    fn build_rollback_filters(
        done_step: &pipe::PipelineStep,
        resp_data: Option<&Vec<HashMap<String, serde_json::Value>>>,
    ) -> HashMap<String, serde_json::Value> {
        let mut rollback_filters = done_step.filters.clone();
        if done_step.operation.eq_ignore_ascii_case("insert")
            && let Some(data) = resp_data
        {
            // 从响应中提取 id 字段作为精确过滤条件
            let keys: Vec<serde_json::Value> = data
                .iter()
                .filter_map(|row| row.get("id").cloned())
                .collect();
            if !keys.is_empty() {
                rollback_filters.insert("id".into(), serde_json::json!({"$in": keys}));
            }
        }
        rollback_filters
    }

    /// Continue 模式下为失败步骤生成 warning（避免错误信息被静默丢弃）
    fn build_continue_warnings(
        step_results: &[PipelineStepResult],
        policy: ErrorPolicy,
    ) -> Vec<DsqpWarning> {
        if policy != ErrorPolicy::Continue {
            return Vec::new();
        }
        step_results
            .iter()
            .filter(|r| !r.success && !r.skipped)
            .map(|r| DsqpWarning {
                code: "PIPELINE_STEP_FAILED".into(),
                message: format!(
                    "step '{}' failed (skipped by Continue policy): {}",
                    r.name,
                    r.error.as_deref().unwrap_or("unknown error")
                ),
                fields: Some(vec![r.name.clone()]),
            })
            .collect()
    }

    /// 由 PipelineResult 构建 FailFast 错误响应
    fn build_failfast_response(req: &DsqpRequest, result: PipelineResult) -> DsqpResponse {
        DsqpResponse {
            status: "error".into(),
            data: vec![Self::pipeline_result_to_data(&result)],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: result.error.clone(),
            error_code: Some(DsqpErrorCode::TransactionConflict),
            ..Default::default()
        }
    }

    /// 由 PipelineResult 与回滚结果构建 Abort 响应
    fn build_abort_response(
        req: &DsqpRequest,
        result: PipelineResult,
        rollback_results: Vec<serde_json::Value>,
    ) -> DsqpResponse {
        let mut data = Self::pipeline_result_to_data(&result);
        data.insert("rollback".into(), json!(rollback_results));
        data.insert(
            "abort_reason".into(),
            json!("step_failed_rollback_executed"),
        );
        DsqpResponse {
            status: "aborted".into(),
            data: vec![data],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: result.error.clone(),
            error_code: Some(DsqpErrorCode::TransactionConflict),
            ..Default::default()
        }
    }

    /// 由 PipelineResult 与 warnings 构建成功/部分成功响应
    fn build_pipeline_success_response(
        req: &DsqpRequest,
        result: PipelineResult,
        warnings: Vec<DsqpWarning>,
    ) -> DsqpResponse {
        DsqpResponse {
            status: if warnings.is_empty() {
                "success".into()
            } else {
                "partial_success".into()
            },
            data: vec![Self::pipeline_result_to_data(&result)],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            warnings,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod pipeline_route_tests {
    use pks_common::pipeline_types::PipelineStep;
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::json;
    use std::collections::HashMap;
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
            table_name: "nums".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        e.entity_graph.insert("nums".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        e
    }

    fn pipe_req(steps: Vec<PipelineStep>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "nums".into(),
            via: HashMap::new(),
            data: json!({}),
            pipeline_steps: steps,
            ..Default::default()
        }
    }

    fn step(name: &str, op: &str, table: &str, data: serde_json::Value) -> PipelineStep {
        PipelineStep {
            name: name.into(),
            operation: op.into(),
            table: table.into(),
            filters: HashMap::new(),
            data: serde_json::from_value(data).unwrap_or_default(),
            when: None,
            retry: None,
            repeat: None,
            vector: None,
            query_text: None,
        }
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

    #[test]
    fn pipeline_two_inserts_both_applied() {
        let e = executor();
        as_admin(&e, |e| {
            let req = pipe_req(vec![
                step("s1", "insert", "nums", json!({"id": 1})),
                step("s2", "insert", "nums", json!({"id": 2})),
            ]);
            let resp = e.execute(&req).expect("pipeline");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            // 两步都落盘
            let scan = e.storage.scan("nums").unwrap();
            assert_eq!(scan.len(), 2, "两步 insert 全生效: {scan:?}");
        })
    }

    #[test]
    fn pipeline_empty_steps_returns_empty() {
        let e = executor();
        as_admin(&e, |e| {
            let req = pipe_req(vec![]);
            // 空步骤链：显式校验错（防误提交空事务语义）
            let err = e.execute(&req).unwrap_err();
            assert!(err.to_string().contains("not be empty"), "{err}");
        })
    }

    #[test]
    fn pipeline_second_step_failure_failfast() {
        let e = executor();
        as_admin(&e, |e| {
            // 第二步写不存在的表 → 失败；默认 FailFast → 第一步保留（无 Abort 回滚）
            let req = pipe_req(vec![
                step("ok1", "insert", "nums", json!({"id": 10})),
                step("bad2", "insert", "ghost_table", json!({"id": 11})),
            ]);
            let resp = e.execute(&req).expect("failfast 响应体");
            // FailFast：第一步已执行（保留）
            let scan = e.storage.scan("nums").unwrap();
            assert!(
                scan.len() >= 1,
                "FailFast 不回滚已成功步骤: {scan:?}"
            );
            let _ = resp;
        })
    }
}

// plan41.1 P0 批次H：ErrorPolicy 三策略 / when 跳过与放行 / retry 尝试计数
#[cfg(test)]
#[path = "pipeline_serial_cov_tests.rs"]
mod pipeline_serial_cov_tests;
