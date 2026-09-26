use super::*;

impl PipelineExecutor {
    /// 评估 when 条件（支持 JSON 结构化和旧格式字符串）
    pub fn evaluate_condition(condition: &WhenCondition, context: &HashMap<String, Value>) -> bool {
        condition.evaluate(context)
    }

    pub fn success(step_results: Vec<PipelineStepResult>) -> PipelineResult {
        let total = step_results.len();
        PipelineResult {
            status: PipelineStatus::Completed,
            total_steps: total,
            completed_steps: total,
            failed_step: None,
            error: None,
            error_handler_triggered: false,
            step_results,
        }
    }

    pub fn failure(
        step_results: Vec<PipelineStepResult>,
        failed_name: String,
        error: String,
        error_handler_triggered: bool,
    ) -> PipelineResult {
        let completed = step_results.iter().filter(|r| r.success).count();
        PipelineResult {
            status: if completed > 0 {
                PipelineStatus::PartiallyCompleted
            } else {
                PipelineStatus::Failed
            },
            total_steps: step_results.len(),
            completed_steps: completed,
            failed_step: Some(failed_name),
            error: Some(error),
            error_handler_triggered,
            step_results,
        }
    }
}
