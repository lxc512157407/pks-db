//! Pipeline 线上类型（Plan34 S3-b 预清：自 src/storage/pipeline.rs 数据段 +
//! pipeline_condition.rs 全文下沉）
//!
//! 纯 serde 数据契约 + 自含条件求值器（无 crate:: 依赖）；原位
//! src/storage/pipeline.rs 改 re-export shim，全库
//! `crate::storage::pipeline::PipelineStep` 等引用零改动
//! （protocol/request.rs transact 面是主要消费者）。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Pipeline 步骤定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineStep {
    /// 步骤名称（用于条件引用和变量传递）
    pub name: String,
    /// DSQP 操作类型
    pub operation: String,
    /// 目标表
    #[serde(default)]
    pub table: String,
    /// 过滤条件（支持变量插值）
    #[serde(default)]
    pub filters: HashMap<String, Value>,
    /// 操作数据（支持变量插值）
    #[serde(default)]
    pub data: HashMap<String, Value>,
    /// 条件表达式（JSON 结构化或旧格式字符串，为 None 时无条件执行）
    #[serde(default)]
    pub when: Option<WhenCondition>,
    /// 重试策略
    #[serde(default)]
    pub retry: Option<RetryPolicy>,
    /// 循环策略
    #[serde(default)]
    pub repeat: Option<RepeatPolicy>,
    /// 向量数据（可选）
    #[serde(default)]
    pub vector: Option<Vec<f32>>,
    /// 文本数据（可选）
    #[serde(default)]
    pub query_text: Option<String>,
}

/// 重试策略
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    #[serde(default)]
    pub delay_ms: u64,
}

/// 循环策略
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepeatPolicy {
    pub max: u32,
    #[serde(default)]
    pub until: Option<String>,
}

/// 错误处理策略
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum ErrorPolicy {
    #[default]
    FailFast,
    Continue,
    Abort,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineResult {
    pub status: PipelineStatus,
    pub total_steps: usize,
    pub completed_steps: usize,
    pub failed_step: Option<String>,
    pub error: Option<String>,
    pub error_handler_triggered: bool,
    pub step_results: Vec<PipelineStepResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PipelineStatus {
    Completed,
    Failed,
    PartiallyCompleted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineStepResult {
    pub name: String,
    pub success: bool,
    pub skipped: bool,
    pub rows_affected: u64,
    pub attempts: u32,
    pub error: Option<String>,
    #[serde(default)]
    pub output: Vec<Value>,
}

/// Pipeline 执行器（薄构造器：success/failure 结果组装 + 条件求值转发）
pub struct PipelineExecutor;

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

// ── WhenCondition（自 pipeline_condition.rs 全文下沉）──

/// when 条件（支持新旧两种格式）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WhenCondition {
    /// 旧格式: 字符串表达式（向后兼容）
    Expr(String),
    /// 新格式: JSON 结构化条件
    Cond(ConditionNode),
}

/// JSON 结构化条件节点
///
/// 规范示例:
/// ```json
/// {"and": [
///   {"step": "查用户", "field": "status", "operator": "equals", "value": "success"},
///   {"step": "查用户", "field": "result_count", "operator": "greaterThan", "value": 0}
/// ]}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionNode {
    /// AND 组合（全部满足）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub and: Option<Vec<ConditionNode>>,
    /// OR 组合（任一满足）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub or: Option<Vec<ConditionNode>>,
    /// NOT 取反
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not: Option<Box<ConditionNode>>,
    // ── 叶子条件字段 ──
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// equals / notEquals / greaterThan / greaterThanOrEqual / lessThan /
    /// lessThanOrEqual / contains / exists / isEmpty
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operator: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_some_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<Value>,
}

/// Bug #3 修复：区分 JSON 中的 `null`（→ Some(Value::Null)）和缺失字段（→ None）
/// serde 默认行为会将两者都反序列化为 None，导致 null 值无法用于比较
fn deserialize_some_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    Ok(Some(
        Option::<Value>::deserialize(deserializer)?.unwrap_or(Value::Null),
    ))
}

impl WhenCondition {
    /// 评估条件是否满足
    pub fn evaluate(&self, context: &HashMap<String, Value>) -> bool {
        match self {
            WhenCondition::Expr(s) => Self::eval_legacy(s, context),
            WhenCondition::Cond(node) => Self::eval_node(node, context),
        }
    }

    fn eval_node(node: &ConditionNode, ctx: &HashMap<String, Value>) -> bool {
        if let Some(and_nodes) = &node.and {
            return and_nodes.iter().all(|n| Self::eval_node(n, ctx));
        }
        if let Some(or_nodes) = &node.or {
            return or_nodes.iter().any(|n| Self::eval_node(n, ctx));
        }
        if let Some(not_node) = &node.not {
            return !Self::eval_node(not_node, ctx);
        }
        Self::eval_leaf(node, ctx)
    }

    fn eval_leaf(node: &ConditionNode, ctx: &HashMap<String, Value>) -> bool {
        let step = match &node.step {
            Some(s) => s.as_str(),
            None => return false,
        };
        let field = match &node.field {
            Some(f) => f.as_str(),
            None => return false,
        };
        let operator = match &node.operator {
            Some(o) => o.as_str(),
            None => return false,
        };
        let expected = node.value.as_ref();

        let step_data = match ctx.get(step) {
            Some(d) => d,
            None => return false,
        };

        let actual = Self::resolve_field(field, step_data);
        match operator {
            "equals" => expected.is_some_and(|e| actual.as_ref() == Some(e)),
            "notEquals" => expected.is_none_or(|e| actual.as_ref() != Some(e)),
            "greaterThan" => Self::cmp_num(&actual, expected, |a, e| a > e),
            "greaterThanOrEqual" => Self::cmp_num(&actual, expected, |a, e| a >= e),
            "lessThan" => Self::cmp_num(&actual, expected, |a, e| a < e),
            "lessThanOrEqual" => Self::cmp_num(&actual, expected, |a, e| a <= e),
            "contains" => match (
                actual.as_ref().and_then(|v| v.as_str()),
                expected.and_then(|e| e.as_str()),
            ) {
                (Some(a), Some(e)) => a.contains(e),
                _ => false,
            },
            "exists" => actual.is_some(),
            "isEmpty" => match &actual {
                None => true,
                Some(Value::Array(a)) => a.is_empty(),
                Some(Value::String(s)) => s.is_empty(),
                Some(Value::Null) => true,
                Some(Value::Number(n)) => n.as_f64() == Some(0.0),
                _ => false,
            },
            _ => false,
        }
    }

    fn cmp_num(
        actual: &Option<Value>,
        expected: Option<&Value>,
        cmp: impl Fn(f64, f64) -> bool,
    ) -> bool {
        match (
            actual.as_ref().and_then(|v| v.as_f64()),
            expected.and_then(|e| e.as_f64()),
        ) {
            (Some(a), Some(e)) => cmp(a, e),
            _ => false,
        }
    }

    /// 从步骤数据中解析字段值
    fn resolve_field(field: &str, step_data: &Value) -> Option<Value> {
        // 特殊字段
        match field {
            "status" => {
                return step_data.get("success").map(|v| {
                    if v.as_bool() == Some(true) {
                        Value::String("success".into())
                    } else {
                        Value::String("failed".into())
                    }
                });
            }
            "result_count" => {
                return step_data
                    .get("output")
                    .and_then(|v| v.as_array())
                    .map(|a| Value::from(a.len() as u64));
            }
            "rows_affected" => return step_data.get("rows_affected").cloned(),
            _ => {}
        }
        // result[0].field_name 或直接 field_name
        if let Some(rest) = field.strip_prefix("result[") {
            if let Some(idx_end) = rest.find(']') {
                let idx: usize = rest[..idx_end].parse().ok()?;
                let sub_field = rest.get(idx_end + 2..)?; // skip "]."
                let results = step_data.get("output")?.as_array()?;
                results.get(idx)?.get(sub_field).cloned()
            } else {
                None
            }
        } else {
            step_data.get(field).cloned()
        }
    }

    // ── 旧格式字符串解析（向后兼容）──

    /// 查找运算符位置，确保其后不紧跟 '=' 字符（避免 === 被匹配为 ==）
    /// Bug #2 修复：find("==") 会贪婪匹配 === 的前两个字符
    fn find_op(rest: &str, op: &str) -> Option<usize> {
        let bytes = rest.as_bytes();
        let op_bytes = op.as_bytes();
        let op_len = op_bytes.len();
        let mut start = 0;
        while start + op_len <= bytes.len() {
            if let Some(idx) = rest[start..].find(op) {
                let abs_idx = start + idx;
                // 检查运算符后面是否紧跟 '='
                let after = abs_idx + op_len;
                if after < bytes.len() && bytes.get(after).copied() == Some(b'=') {
                    // 跳过这个匹配，继续查找
                    start = abs_idx + op_len;
                    continue;
                }
                return Some(abs_idx);
            } else {
                break;
            }
        }
        None
    }

    /// H69 修复：添加边界检查，防止 condition[end + 1..] 越界 panic
    fn eval_legacy(condition: &str, ctx: &HashMap<String, Value>) -> bool {
        if condition.is_empty() {
            return true;
        }
        // 解析 ${var.path} == value
        if condition.starts_with("${")
            && let Some(end) = condition.find('}')
        {
            let var_path = &condition[2..end];
            // H69 修复：检查 end + 1 是否越界
            let rest = if end + 1 < condition.len() {
                condition[end + 1..].trim()
            } else {
                ""
            };
            if let Some(val) = Self::resolve_legacy_var(var_path, ctx) {
                // 修复 Bug #2：避免 "===" 被贪婪匹配为 "=="
                // 必须检查 == 后面不紧跟另一个 =（否则是 === 严格相等，不支持）
                if let Some(eq_idx) = Self::find_op(rest, "==") {
                    return val == rest[eq_idx + 2..].trim();
                }
                // != 后面不能紧跟 =（避免 !== 被误匹配）
                if let Some(ne_idx) = Self::find_op(rest, "!=") {
                    return val != rest[ne_idx + 2..].trim();
                }
                return !rest.is_empty() && val != "null" && val != "false" && val != "0";
            }
            return false;
        }
        condition == "true"
    }

    fn resolve_legacy_var(path: &str, ctx: &HashMap<String, Value>) -> Option<String> {
        let (step, field) = path.split_once('.')?;
        let data = ctx.get(step)?;
        let val_str = |v: &Value| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if field == "rows_affected" {
            return data.get("rows_affected").map(val_str);
        }
        if let Some(rest) = field.strip_prefix("result[") {
            let idx_end = rest.find(']')?;
            let idx: usize = rest[..idx_end].parse().ok()?;
            let sub = rest.get(idx_end + 2..).unwrap_or("");
            let results = data.get("output")?.as_array()?;
            let item = results.get(idx)?;
            Some(if sub.is_empty() {
                val_str(item)
            } else {
                item.get(sub).map_or("null".into(), val_str)
            })
        } else {
            // 修复：支持普通字段访问（如 count, name, success 等）
            data.get(field).map(val_str)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx() -> HashMap<String, Value> {
        HashMap::from([(
            "step1".to_string(),
            json!({
                "success": true,
                "rows_affected": 5,
                "output": [{"id": 1, "name": "alice"}, {"id": 2, "name": "bob"}],
                "count": 42
            }),
        )])
    }

    fn leaf(field: &str, op: &str, value: Option<Value>) -> WhenCondition {
        WhenCondition::Cond(ConditionNode {
            and: None,
            or: None,
            not: None,
            step: Some("step1".into()),
            field: Some(field.into()),
            operator: Some(op.into()),
            value,
        })
    }

    // ── 新格式（ConditionNode）──

    #[test]
    fn cond_equals_on_direct_field() {
        assert!(leaf("count", "equals", Some(json!(42))).evaluate(&ctx()));
        assert!(!leaf("count", "equals", Some(json!(99))).evaluate(&ctx()));
    }

    #[test]
    fn cond_special_field_status_maps_success_bool() {
        assert!(leaf("status", "equals", Some(json!("success"))).evaluate(&ctx()));
    }

    #[test]
    fn cond_special_field_result_count() {
        assert!(leaf("result_count", "greaterThan", Some(json!(1))).evaluate(&ctx()));
        assert!(!leaf("result_count", "greaterThan", Some(json!(2))).evaluate(&ctx()));
    }

    #[test]
    fn cond_numeric_operators_matrix() {
        assert!(leaf("count", "greaterThan", Some(json!(41))).evaluate(&ctx()));
        assert!(!leaf("count", "greaterThan", Some(json!(42))).evaluate(&ctx()));
        assert!(leaf("count", "greaterThanOrEqual", Some(json!(42))).evaluate(&ctx()));
        assert!(leaf("count", "lessThan", Some(json!(43))).evaluate(&ctx()));
        assert!(leaf("count", "lessThanOrEqual", Some(json!(42))).evaluate(&ctx()));
        assert!(leaf("count", "notEquals", Some(json!(41))).evaluate(&ctx()));
    }

    #[test]
    fn cond_contains_on_string_field() {
        let mut c = ctx();
        c.insert("s".into(), json!({"name": "hello world"}));
        let cond = WhenCondition::Cond(ConditionNode {
            and: None, or: None, not: None,
            step: Some("s".into()), field: Some("name".into()),
            operator: Some("contains".into()), value: Some(json!("world")),
        });
        assert!(cond.evaluate(&c));
    }

    #[test]
    fn cond_result_index_field_access() {
        assert!(leaf("result[0].name", "equals", Some(json!("alice"))).evaluate(&ctx()));
        assert!(!leaf("result[1].name", "equals", Some(json!("alice"))).evaluate(&ctx()));
    }

    #[test]
    fn cond_and_or_not_combinators() {
        let node = |and: Option<Vec<ConditionNode>>, or: Option<Vec<ConditionNode>>, not: Option<Box<ConditionNode>>| {
            WhenCondition::Cond(ConditionNode { and, or, not, step: None, field: None, operator: None, value: None })
        };
        let t = |v: i64| ConditionNode {
            and: None, or: None, not: None,
            step: Some("step1".into()), field: Some("count".into()),
            operator: Some("equals".into()), value: Some(json!(v)),
        };
        // and 全真才真
        assert!(node(Some(vec![t(42), t(42)]), None, None).evaluate(&ctx()));
        assert!(!node(Some(vec![t(42), t(0)]), None, None).evaluate(&ctx()));
        // or 任一真即真
        assert!(node(None, Some(vec![t(0), t(42)]), None).evaluate(&ctx()));
        assert!(!node(None, Some(vec![t(0), t(1)]), None).evaluate(&ctx()));
        // not 取反
        assert!(node(None, None, Some(Box::new(t(0)))).evaluate(&ctx()));
    }

    #[test]
    fn cond_missing_step_field_operator_false() {
        let no_step = WhenCondition::Cond(ConditionNode {
            and: None, or: None, not: None,
            step: None, field: Some("count".into()),
            operator: Some("equals".into()), value: Some(json!(42)),
        });
        assert!(!no_step.evaluate(&ctx()));

        let ghost = WhenCondition::Cond(ConditionNode {
            and: None, or: None, not: None,
            step: Some("ghost".into()), field: Some("count".into()),
            operator: Some("equals".into()), value: Some(json!(42)),
        });
        assert!(!ghost.evaluate(&ctx()));
    }

    #[test]
    fn cond_exists_operator() {
        assert!(leaf("count", "exists", None).evaluate(&ctx()));
        assert!(!leaf("nope", "exists", None).evaluate(&ctx()));
    }

    #[test]
    fn cond_isempty_operator_variants() {
        let mut c = ctx();
        c.insert("e".into(), json!({"arr": [], "s": "", "zero": 0, "n": 1}));
        let chk = |field: &str| {
            WhenCondition::Cond(ConditionNode {
                and: None, or: None, not: None,
                step: Some("e".into()), field: Some(field.into()),
                operator: Some("isEmpty".into()), value: None,
            }).evaluate(&c)
        };
        assert!(chk("arr"));
        assert!(chk("s"));
        assert!(chk("zero"));
        assert!(!chk("n"));
        assert!(chk("missing"), "缺失字段视为空");
    }

    #[test]
    fn cond_unknown_operator_is_false() {
        assert!(!leaf("count", "regex", Some(json!(42))).evaluate(&ctx()));
    }

    // ── 旧格式（Expr）──

    #[test]
    fn legacy_empty_condition_is_true() {
        assert!(WhenCondition::Expr(String::new()).evaluate(&ctx()));
    }

    #[test]
    fn legacy_literal() {
        assert!(WhenCondition::Expr("true".into()).evaluate(&ctx()));
        assert!(!WhenCondition::Expr("false".into()).evaluate(&ctx()));
        assert!(!WhenCondition::Expr("whatever".into()).evaluate(&ctx()));
    }

    #[test]
    fn legacy_var_equals_and_not_equals() {
        assert!(WhenCondition::Expr("${step1.count} == 42".into()).evaluate(&ctx()));
        assert!(!WhenCondition::Expr("${step1.count} == 0".into()).evaluate(&ctx()));
        assert!(!WhenCondition::Expr("${step1.count} != 42".into()).evaluate(&ctx()));
        assert!(WhenCondition::Expr("${step1.count} != 0".into()).evaluate(&ctx()));
    }

    #[test]
    fn legacy_result_index_and_rows_affected() {
        assert!(WhenCondition::Expr("${step1.result[0].name} == alice".into()).evaluate(&ctx()));
        assert!(WhenCondition::Expr("${step1.rows_affected} == 5".into()).evaluate(&ctx()));
    }

    #[test]
    fn legacy_unknown_var_is_false() {
        assert!(!WhenCondition::Expr("${ghost.field} == 1".into()).evaluate(&ctx()));
        assert!(!WhenCondition::Expr("bad.path == 1".into()).evaluate(&ctx()));
    }

    // ── PipelineExecutor 组装 ──

    fn step_result(name: &str, success: bool) -> PipelineStepResult {
        PipelineStepResult {
            name: name.into(),
            success,
            skipped: false,
            rows_affected: 1,
            attempts: 1,
            error: None,
            output: vec![],
        }
    }

    #[test]
    fn executor_success_assembly() {
        let r = PipelineExecutor::success(vec![step_result("a", true), step_result("b", true)]);
        assert_eq!(r.status, PipelineStatus::Completed);
        assert_eq!(r.total_steps, 2);
        assert_eq!(r.completed_steps, 2);
        assert!(r.failed_step.is_none());
        assert!(!r.error_handler_triggered);
    }

    #[test]
    fn executor_failure_with_prior_success_is_partial() {
        let r = PipelineExecutor::failure(
            vec![step_result("a", true), step_result("b", false)],
            "b".into(),
            "boom".into(),
            true,
        );
        assert_eq!(r.status, PipelineStatus::PartiallyCompleted);
        assert_eq!(r.completed_steps, 1);
        assert_eq!(r.failed_step.as_deref(), Some("b"));
        assert_eq!(r.error.as_deref(), Some("boom"));
        assert!(r.error_handler_triggered);
    }

    #[test]
    fn executor_failure_first_step_is_failed() {
        let r = PipelineExecutor::failure(
            vec![step_result("a", false)],
            "a".into(),
            "boom".into(),
            false,
        );
        assert_eq!(r.status, PipelineStatus::Failed);
        assert_eq!(r.completed_steps, 0);
    }

    // ── serde 契约 ──

    #[test]
    fn pipeline_step_deserializes_minimal_json() {
        let s: PipelineStep =
            serde_json::from_str(r#"{"name": "s1", "operation": "select"}"#)
                .expect("必填字段齐全即可反序列化");
        assert_eq!(s.name, "s1");
        assert_eq!(s.operation, "select");
        assert!(s.table.is_empty());
        assert!(s.filters.is_empty());
        assert!(s.when.is_none());
    }

    #[test]
    fn when_condition_untagged_parses_both_formats() {
        let expr: WhenCondition = serde_json::from_str(r#""${a.b} == 1""#).unwrap();
        assert!(matches!(expr, WhenCondition::Expr(_)));
        let cond: WhenCondition = serde_json::from_str(
            r#"{"step": "a", "field": "b", "operator": "exists"}"#,
        )
        .unwrap();
        assert!(matches!(cond, WhenCondition::Cond(_)));
    }
}
