//! 投影位置 uncorrelated IN-subquery → LeftMark join 上提规则。
//!
//! 病灶（SLT in1.test 48 条实证，2026-09-16）：DF55 的子查询解关联规则
//! （`ScalarSubqueryToJoin` / `DecorrelatePredicateSubquery`）只匹配
//! `LogicalPlan::Filter`——IN/标量子查询出现在**投影列表**（如
//! `SELECT 1 IN (SELECT * FROM t1)`）时无人处理，InSubquery 残留到物理
//! 表达式规划报 "This feature is not implemented: Physical plan does not
//! support logical expression InSubquery"（copy/ 全量 sweep 失败面大头）。
//!
//! 规则语义（复刻 DF 官方 `decorrelate_predicate_subquery::mark_join` 的
//! 结构，仅改挂载位置）：把投影表达式树里的 uncorrelated（outer_ref_columns
//! 空）`Expr::InSubquery` 逐个上提——
//! - 子查询 plan 加 SubqueryAlias（`__inproj_sq_N`）
//! - input 与其做 `JoinType::LeftMark`，条件 `expr = 子查询输出列`
//!   （`NullEquality::NullEqualsNothing`，与 IN 的 NULL 语义一致：mark 列
//!   true=有匹配 / false=无匹配 / NULL=左键 NULL 或右侧含 NULL 无匹配）
//! - 表达式替换为 mark 列引用；`NOT IN` → `!mark`（NOT(NULL)=NULL 保持
//!   三值逻辑）
//! - 投影表达式显式 alias 回原 schema 列名——上游节点（Aggregate/Window/
//!   Filter）按名引用列，schema 必须逐位不变。
//!
//! correlated（outer_ref_columns 非空）不动作——保守留给 DF 内建规则与
//! 后续轮次。本规则 `supports_rewrite=true`，注册在逻辑优化规则表尾
//!（`state_with_pks_rules`），内建规则先行、此处只兜投影位的漏。

use std::sync::Arc;

use datafusion::common::tree_node::{Transformed, TransformedResult, TreeNode};
use datafusion::common::Column;
use datafusion::common::Result;
use datafusion::common::ScalarValue;
use datafusion::functions_aggregate::count::count;
use datafusion::logical_expr::LogicalPlan;
use datafusion::logical_expr::LogicalPlanBuilder;
use datafusion::logical_expr::Expr;
use datafusion::optimizer::{OptimizerConfig, OptimizerRule};
use datafusion::prelude::col;
use datafusion::prelude::lit;
use datafusion::prelude::JoinType;

/// 投影位 uncorrelated IN-subquery 上提规则。见模块文档。
#[derive(Debug, Default)]
pub struct InSubqueryProjectionRule;

impl OptimizerRule for InSubqueryProjectionRule {
    fn name(&self) -> &str {
        "in_subquery_projection"
    }

    fn supports_rewrite(&self) -> bool {
        true
    }

    fn rewrite(
        &self,
        plan: LogicalPlan,
        config: &dyn OptimizerConfig,
    ) -> Result<Transformed<LogicalPlan>> {
        let LogicalPlan::Projection(proj) = plan else {
            return Ok(Transformed::no(plan));
        };
        // 快速跳过：表达式树无 InSubquery 不动（fixpoint 多轮下的常态路径）
        let has_in_subquery = proj.expr.iter().any(|e| {
            e.exists(|x| Ok(matches!(x, Expr::InSubquery(_))))
                .unwrap_or(false)
        });
        if !has_in_subquery {
            return Ok(Transformed::no(LogicalPlan::Projection(proj)));
        }
        // correlated IN 保守不碰：任一 correlated → 整节点跳过
        //（部分改写会让表达式树处于半改写态，下一轮再也凑不齐原始形态）
        let all_uncorrelated = proj.expr.iter().all(|e| {
            e.exists(|x| {
                Ok(match x {
                    Expr::InSubquery(sq) => sq.subquery.outer_ref_columns.is_empty(),
                    _ => true,
                })
            })
            .unwrap_or(true)
        });
        if !all_uncorrelated {
            return Ok(Transformed::no(LogicalPlan::Projection(proj)));
        }

        let mut cur_input = Arc::clone(&proj.input);
        let mut new_exprs = Vec::with_capacity(proj.expr.len());
        // key 列全局序号：一次改写可能命中多个 InSubquery，每个都要唯一 key
        let mut key_seq = 0usize;
        for expr in &proj.expr {
            let orig_name = expr.schema_name().to_string();
            let rewritten = expr.clone().transform_up(|e| {
                let Expr::InSubquery(sq) = e else {
                    return Ok(Transformed::no(e));
                };
                // 单列校验：IN 子查询输出必为单列（sql 语法保证，防御性）
                if sq.subquery.subquery.schema().fields().len() != 1 {
                    return Ok(Transformed::no(Expr::InSubquery(sq)));
                }
                key_seq += 1;
                let alias = config.alias_generator().next("__inproj_sq");
                let agg_alias = config.alias_generator().next("__inproj_agg");
                let key_col = format!("__in_key_{key_seq}");
                // 子查询输出列（可能带表 qualifier，如 t1.x）——聚合 count 参数
                // 在子查询 schema 上解析，必须带原 qualifier；join 右列在 alias
                // 后，qualifier 统一为 __inproj_sq_N。
                let (sub_qual, sub_field) = sq.subquery.subquery.schema().qualified_field(0);
                let sub_col_name = sub_field.name().to_string();
                let right = LogicalPlanBuilder::from(Arc::clone(&sq.subquery.subquery))
                    .alias(alias.as_str())?
                    .build()?;
                // 左侧包装：等值键上提为投影列（外层 IN 表达式可能是任意标量，
                // 而 hash join 的匹配只认 join keys 列对——走 filter 路径时
                // build 侧含 NULL 行会让 mark 匹配检测失效，t4n 实证）。
                let wrapped_cols = cur_input.schema().iter().map(|(qual, f)| {
                    Expr::Column(Column::new(qual.cloned(), f.name().clone()))
                });
                let wrapped = LogicalPlanBuilder::from(Arc::clone(&cur_input))
                    .project(
                        wrapped_cols
                            .chain(std::iter::once(
                                (*sq.expr).clone().alias(key_col.as_str()),
                            ))
                            .collect::<Vec<_>>(),
                    )?
                    .build()?;
                let joined = LogicalPlanBuilder::from(wrapped)
                    .join(
                        right,
                        JoinType::LeftMark,
                        (
                            vec![key_col.as_str()],
                            vec![Column::new(Some(alias.as_str()), sub_col_name.clone())],
                        ),
                        None,
                    )?
                    .build()?;
                cur_input = Arc::new(joined);
                // null-aware 补偿（SLT in1.test 26 条 NULL 语义实证）：mark join
                // 只给 true/false，而 IN 的三值语义要求——空集→false、左键 NULL
                // 且列表非空→NULL、右含 NULL 无匹配→NULL。挂一个单行聚合
                //（count(*)=列表行数 n、count(col)=非 NULL 数 nn）cross join，
                // CASE 精确还原三值逻辑（NOT 侧套 NOT：NOT(NULL)=NULL 保持）。
                let n_col_name = "__sq_n";
                let nn_col_name = "__sq_nn";
                let agg = LogicalPlanBuilder::from(Arc::clone(&sq.subquery.subquery))
                    .aggregate(
                        Vec::<Expr>::new(),
                        vec![
                            count(lit(1i64)).alias(n_col_name),
                            count(col(Column::new(
                                sub_qual.cloned(),
                                sub_col_name.clone(),
                            )))
                            .alias(nn_col_name),
                        ],
                    )?
                    .alias(agg_alias.as_str())?
                    .build()?;
                cur_input = Arc::new(
                    LogicalPlanBuilder::from(Arc::clone(&cur_input))
                        .cross_join(agg)?
                        .build()?,
                );
                let mark = Expr::Column(Column::new(Some(alias.as_str()), "mark"));
                let n_col = Expr::Column(Column::new(Some(agg_alias.as_str()), n_col_name));
                let nn_col = Expr::Column(Column::new(Some(agg_alias.as_str()), nn_col_name));
                let x_expr = (*sq.expr).clone();
                let bool_lit = |v: Option<bool>| Expr::Literal(ScalarValue::Boolean(v), None);
                let in_value = datafusion::logical_expr::expr_fn::when(
                    n_col.clone().eq(lit(0i64)),
                    bool_lit(Some(false)),
                )
                .when(mark.clone(), bool_lit(Some(true)))
                .when(x_expr.clone().is_null(), bool_lit(None))
                .when(nn_col.lt(n_col), bool_lit(None))
                .otherwise(bool_lit(Some(false)))?;
                let replaced = if sq.negated {
                    Expr::Not(Box::new(in_value))
                } else {
                    in_value
                };
                Ok(Transformed::yes(replaced))
            });
            let rewritten = rewritten.data()?;
            // 保 schema 逐位不变：显式 alias 回原列名
            new_exprs.push(rewritten.alias(orig_name));
        }

        let new_proj = LogicalPlanBuilder::from(cur_input)
            .project(new_exprs)?
            .build()?;
        Ok(Transformed::yes(new_proj))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_supports_rewrite() {
        assert!(InSubqueryProjectionRule.supports_rewrite());
    }
}
