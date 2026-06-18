/// DSQP v1.5 Pipeline JSON 结构化条件（WhenCondition）
///
/// 替代旧的字符串模板表达式（${step.field} == value），
/// 使用纯 JSON 结构描述条件，AI 生成准确率更高。
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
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

    /// H69 修复：添加边界检查，防止 condition[end + 1..] 越界 panic
    fn eval_legacy(condition: &str, ctx: &HashMap<String, Value>) -> bool {
        if condition.is_empty() {
            return true;
        }
        // 解析 ${var.path} == value
        if condition.starts_with("${") {
            if let Some(end) = condition.find('}') {
                let var_path = &condition[2..end];
                // H69 修复：检查 end + 1 是否越界
                let rest = if end + 1 < condition.len() {
                    condition[end + 1..].trim()
                } else {
                    ""
                };
                if let Some(val) = Self::resolve_legacy_var(var_path, ctx) {
                    if let Some(eq_idx) = rest.find("==") {
                        return val == rest[eq_idx + 2..].trim();
                    }
                    if let Some(ne_idx) = rest.find("!=") {
                        return val != rest[ne_idx + 2..].trim();
                    }
                    return !rest.is_empty() && val != "null" && val != "false" && val != "0";
                }
                return false;
            }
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
            None
        }
    }
}
