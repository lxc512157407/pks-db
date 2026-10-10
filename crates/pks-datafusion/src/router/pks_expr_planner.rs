//! PksExprPlanner（plan62 F-04 第一步）：JSON 操作符 ExprPlanner 迁移。
//!
//! DF 官方扩展点路线（datafusion.apache.org 2026-01 博客方法论）：表达式级
//! 自定义操作符在 **ExprPlanner::plan_binary_op** 挂载，替代 parse 前置的
//! AST 文本手术（df_jsonop）。DF 55 的 `RawBinaryExpr.op` 是
//! `sqlparser::ast::BinaryOperator`（feature=sql），JSON 操作符六枚举臂
//! （Arrow/LongArrow/HashArrow/HashLongArrow/AtArrow/ArrowAt）在
//! `datafusion-sql` 的 binary_op 映射表中**已有**映射臂（→ Operator::Arrow
//! 等 DF 内部算子）但无内置求值——ExprPlanner 在 plan 期拦截这些算子改写
//! 为 jsonb UDF 调用。
//!
//! 迁移纪律（plan62 F-04）：文本手术（df_jsonop AST 改写）保留为 fallback
//! 一个版本周期——本 planner 与 df_jsonop 幂等共存（planner 改写产物 =
//! df_jsonop 改写产物 = jsonb UDF 调用），双双命中时结果同形。pgvector
//! 语料零回退由 `bitwise_shift` 回归面守护。
//!
//! 注意：HashArrow/HashLongArrow（`#>`/`#>>`）的右操作数是路径文本
//! `'{a,b}'`——与 df_jsonop 同口径直传。

use datafusion::common::{DFSchema, Result};
use datafusion::logical_expr::planner::{ExprPlanner, PlannerResult, RawBinaryExpr};
use datafusion::logical_expr::{Expr, ScalarUDF};
use datafusion::prelude::SessionContext;
use sqlparser::ast::BinaryOperator;
use std::sync::OnceLock;

/// JSON 操作符 → UDF 名（与 df_jsonop 改写表 1:1 同源）。
fn json_op_target(op: &BinaryOperator) -> Option<(&'static str, bool)> {
    match op {
        BinaryOperator::Arrow => Some(("json_get", false)),
        BinaryOperator::LongArrow => Some(("json_get_text", false)),
        BinaryOperator::HashArrow => Some(("json_path_get", false)),
        BinaryOperator::HashLongArrow => Some(("json_path_get_text", false)),
        BinaryOperator::AtArrow => Some(("json_contains", false)),
        // `a <@ b` ≡ `b @> a`：交换操作数。
        BinaryOperator::ArrowAt => Some(("json_contains", true)),
        _ => None,
    }
}

/// 会话级 UDF 句柄缓存（register 时注入，plan 期零查找）。
static JSON_UDFS: OnceLock<std::collections::HashMap<&'static str, ScalarUDF>> = OnceLock::new();

/// 注册 JSON UDF 句柄供 planner 使用（PksSessionContext 构建期调用一次）。
pub fn init_json_planner_udfs(ctx: &SessionContext) {
    let mut map = std::collections::HashMap::new();
    map.insert("json_get", crate::sql_compat::jsonb_functions::json_get_udf());
    map.insert(
        "json_get_text",
        crate::sql_compat::jsonb_functions::json_get_text_udf(),
    );
    map.insert(
        "json_path_get",
        crate::sql_compat::jsonb_functions::json_path_get_udf(),
    );
    map.insert(
        "json_path_get_text",
        crate::sql_compat::jsonb_functions::json_path_get_text_udf(),
    );
    map.insert(
        "json_contains",
        crate::sql_compat::jsonb_functions::json_contains_udf(),
    );
    let _ = ctx; // UDF 已由 register_custom_functions 注册进会话；此处仅缓存句柄
    let _ = JSON_UDFS.set(map);
}

/// JSON 操作符 ExprPlanner（plan62 F-04 第一步）。
#[derive(Debug, Default)]
pub struct PksExprPlanner;

impl ExprPlanner for PksExprPlanner {
    fn plan_binary_op(
        &self,
        expr: RawBinaryExpr,
        _schema: &DFSchema,
    ) -> Result<PlannerResult<RawBinaryExpr>> {
        let Some((udf_name, swap)) = json_op_target(&expr.op) else {
            return Ok(PlannerResult::Original(expr));
        };
        let map = JSON_UDFS.get().expect("init_json_planner_udfs 未调用");
        let Some(udf) = map.get(udf_name) else {
            return Ok(PlannerResult::Original(expr));
        };
        let (left, right) = if swap {
            (expr.right, expr.left)
        } else {
            (expr.left, expr.right)
        };
        let planned = Expr::ScalarFunction(datafusion::logical_expr::expr::ScalarFunction {
            func: std::sync::Arc::new(udf.clone()),
            args: vec![left, right],
        });
        Ok(PlannerResult::Planned(planned))
    }
}
