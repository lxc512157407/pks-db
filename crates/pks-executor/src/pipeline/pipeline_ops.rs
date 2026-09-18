//! Pipeline 工作流编排入口模块
//!
//! 职责：
//! 1. Pipeline 工作流编排入口（校验步骤数、模式分发）
//! 2. 将并行执行委托给 pipeline_parallel 模块
//! 3. 将串行执行委托给 pipeline_serial 模块

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};

impl DsqpExecutor {
    /// Pipeline 工作流编排（完整实现，含 ErrorPolicy/Retry/on_error）
    ///
    /// 支持串行(steps 数组)和并行(steps Map)两种模式，
    /// 批量操作步数上限为 20（§10.3.4）。
    pub fn execute_pipeline(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 支持串行(steps 数组)和并行(steps Map)两种模式
        let has_serial = !req.pipeline_steps.is_empty();
        let has_parallel = req.pipeline_steps_parallel.is_some();

        // BUG-18-001 修复：空步骤应该被拒绝，无论 on_error 是否为空
        // on_error 只在有步骤失败时才会执行，空步骤时无法触发
        if !has_serial && !has_parallel {
            return Err(PksError::ValidationError("pipeline steps must not be empty".into()));
        }

        // §10.3.4: 批量操作步数上限（仅适用于串行模式）
        // 并行模式的限制由 pipeline_parallel.rs 中的 MAX_PIPELINE_STEPS (100) 控制
        const MAX_BATCH_STEPS: usize = 20;

        // BUG-18-002 修复：并行步骤应该跳过 mod.rs 的步数检查
        // 因为 pipeline_parallel.rs 有自己的 MAX_PIPELINE_STEPS = 100 限制
        let total_steps = req.pipeline_steps.len()
            + req
                .pipeline_steps_parallel
                .as_ref()
                .map(|m| m.len())
                .unwrap_or(0);

        // 只有在有串行步骤时才应用 MAX_BATCH_STEPS 限制
        if has_serial && total_steps > MAX_BATCH_STEPS {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "pipeline".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "batch step count {} exceeds limit {}",
                    total_steps, MAX_BATCH_STEPS
                )),
                error_code: Some(DsqpErrorCode::BatchLimitExceeded),
                retryable: Some(false),
                ..Default::default()
            });
        }

        // 并行步骤：委托给并行执行模块
        if has_parallel {
            return self.execute_pipeline_parallel(req);
        }

        // 串行步骤：委托给串行执行模块
        self.execute_pipeline_serial(req)
    }
}

// plan41.1 P0 批次C：空步骤拒绝 / 串行 20 步上限 / 并行委托分流
#[cfg(test)]
#[path = "pipeline_ops_cov_tests.rs"]
mod pipeline_ops_cov_tests;
