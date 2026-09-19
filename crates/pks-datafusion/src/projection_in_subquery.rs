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
use datafusion::common::{DFSchema, ScalarValue};
use datafusion::logical_expr::expr_schema::ExprSchemable;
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
                // 跨类型不可比短路（SLT in1.test label-15..18 实锤）：SQLite/
                // DuckDB 的 IN 对类型不可比的操作数按值语义逐个比较——不同
                // 系（Utf8 vs Int、Binary vs 数值）永不相等，空表/任意列表
                // 都得 false（NOT IN 得 true），不报错。DF 的 LeftMark join
                // 在 type_coercion 期就拒绝 cast → exec error。改写期测左右
                // 静态类型：不可比直接落常量，join/aggregation 全跳过。
                let (sub_qual, sub_field) = sq.subquery.subquery.schema().qualified_field(0);
                let lhs_ty = (*sq.expr).get_type(&DFSchema::empty()).ok();
                if let Some(lt) = lhs_ty
                    && !in_types_compatible(&lt, sub_field.data_type())
                {
                    let v = sq.negated; // 不可比：IN→false、NOT IN→true
                    return Ok(Transformed::yes(Expr::Literal(
                        ScalarValue::Boolean(Some(v)),
                        None,
                    )));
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

/// 投影位跨类型 InSubquery 计划级短路（analyzer 前调用）：
/// 对 LogicalPlan 顶层 Projection 的每个 InSubquery 表达式测左右静态类型，
/// 不可比（如 `'hello'` vs Int 列）直接替换常量 false（negated → true）。
/// 返回 Some(new_plan) 表示已改写；None 表示无可短路项（原样执行）。
///
/// 为何不在优化器规则里做：DF55 的 analyzer type_coercion 跑在逻辑优化器
/// **之前**，对 InSubquery 直接抛 "expr type Binary/Utf8 can't cast to ..."
///（in1.test label-15..18 实锤）——规则序再靠前也轮不到。此函数在
/// `create_logical_plan` 之后、`execute` 之前调用，抢在 analyzer 前。
pub fn fold_cross_type_in_subqueries(
    plan: &datafusion::logical_expr::LogicalPlan,
) -> Option<datafusion::logical_expr::LogicalPlan> {
    use datafusion::logical_expr::LogicalPlan;
    let LogicalPlan::Projection(proj) = plan else {
        return None;
    };
    // 快速路径：无 InSubquery 不动
    if !proj
        .expr
        .iter()
        .any(|e| e.exists(|x| Ok(matches!(x, Expr::InSubquery(_)))).unwrap_or(false))
    {
        return None;
    }
    let mut changed = false;
    let mut new_exprs = Vec::with_capacity(proj.expr.len());
    for expr in &proj.expr {
        let orig_name = expr.schema_name().to_string();
        let t = expr
            .clone()
            .transform_up(|e| {
                let Expr::InSubquery(sq) = e else {
                    return Ok(Transformed::no(e));
                };
                if sq.subquery.subquery.schema().fields().len() != 1 {
                    return Ok(Transformed::no(Expr::InSubquery(sq)));
                }
                let (_, sub_field) = sq.subquery.subquery.schema().qualified_field(0);
                let Ok(lhs_ty) = (*sq.expr).get_type(&DFSchema::empty()) else {
                    return Ok(Transformed::no(Expr::InSubquery(sq)));
                };
                if in_types_compatible(&lhs_ty, sub_field.data_type()) {
                    return Ok(Transformed::no(Expr::InSubquery(sq)));
                }
                changed = true;
                // 不可比：IN 恒 false、NOT IN 恒 true
                let v = sq.negated;
                Ok(Transformed::yes(Expr::Literal(
                    ScalarValue::Boolean(Some(v)),
                    None,
                )))
            })
            .ok()?;
        new_exprs.push(t.data.alias(orig_name));
    }
    if !changed {
        return None;
    }
    let input = Arc::clone(&proj.input);
    let new_proj = datafusion::logical_expr::logical_plan::Projection::try_new(new_exprs, input)
        .ok()?;
    Some(LogicalPlan::Projection(new_proj))
}

/// IN 操作数类型族可比性判定（SQLite/DuckDB 值语义口径）：
/// 同系可比（数值↔数值、字符串↔字符串、布尔、时间）；跨系（数值 vs
/// 字符串/Binary）永不相等。Null 家族与任意类型可比（NULL 比较走三值
/// 逻辑由上层 null-aware CASE 处理，不该在此短路）。Decimal 归数值系。
fn in_types_compatible(lhs: &datafusion::arrow::datatypes::DataType, rhs: &datafusion::arrow::datatypes::DataType) -> bool {
    use datafusion::arrow::datatypes::DataType;
    use std::sync::Arc;
    let num = |t: &DataType| {
        t.is_numeric() || matches!(t, DataType::Decimal128(_, _) | DataType::Decimal256(_, _))
    };
    let str_ = |t: &DataType| {
        matches!(t, DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View)
    };
    match (lhs, rhs) {
        (DataType::Null, _) | (_, DataType::Null) => true,
        (l, r) => (num(l) && num(r)) || (str_(l) && str_(r)) || l == r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::datatypes::DataType;

    #[test]
    fn rule_supports_rewrite() {
        assert!(InSubqueryProjectionRule.supports_rewrite());
    }

    // ── in_types_compatible 判定矩阵（SQLite/DuckDB 值语义口径）──

    #[test]
    fn numeric_family_is_mutually_compatible() {
        assert!(in_types_compatible(&DataType::Int64, &DataType::Float64));
        assert!(in_types_compatible(&DataType::Float32, &DataType::Int8));
        assert!(in_types_compatible(
            &DataType::Decimal128(38, 4),
            &DataType::Int64
        ));
        assert!(in_types_compatible(
            &DataType::Decimal256(38, 4),
            &DataType::Float64
        ));
    }

    #[test]
    fn string_family_is_mutually_compatible() {
        assert!(in_types_compatible(&DataType::Utf8, &DataType::LargeUtf8));
        assert!(in_types_compatible(&DataType::Utf8View, &DataType::Utf8));
    }

    #[test]
    fn cross_family_incompatible() {
        // 数值 vs 字符串：永不相等（SLT in1 label-15..18 实锤链的判定根基）
        assert!(!in_types_compatible(&DataType::Int64, &DataType::Utf8));
        assert!(!in_types_compatible(&DataType::Utf8, &DataType::Float64));
        // Binary 不入字符串族（二进制 vs 文本永不相等）
        assert!(!in_types_compatible(&DataType::Utf8, &DataType::Binary));
    }

    #[test]
    fn null_type_compatible_with_everything() {
        assert!(in_types_compatible(&DataType::Null, &DataType::Int64));
        assert!(in_types_compatible(&DataType::Utf8, &DataType::Null));
    }

    #[test]
    fn identical_types_compatible_even_outside_families() {
        // 同系判定兜底 l == r：布尔、时间戳、Binary 同型可比
        assert!(in_types_compatible(&DataType::Boolean, &DataType::Boolean));
        assert!(in_types_compatible(
            &DataType::Timestamp(datafusion::arrow::datatypes::TimeUnit::Microsecond, None),
            &DataType::Timestamp(datafusion::arrow::datatypes::TimeUnit::Microsecond, None)
        ));
        assert!(in_types_compatible(&DataType::Binary, &DataType::Binary));
    }

    #[test]
    fn boolean_vs_numeric_incompatible() {
        assert!(!in_types_compatible(&DataType::Boolean, &DataType::Int64));
    }

    // ── fold_cross_type_in_subqueries（默认面纯函数矩阵）────────

    use datafusion::arrow::datatypes::{Field, Schema};
    use datafusion::logical_expr::builder::LogicalTableSource;
    use datafusion::logical_expr::logical_plan::Projection;
    use datafusion::logical_expr::{in_subquery, not_in_subquery};
    use datafusion::logical_expr::{Expr, LogicalPlan, LogicalPlanBuilder};
    use datafusion::scalar::ScalarValue;
    use std::sync::Arc as StdArc;

    /// 单列 typed 扫描（子查询/外层输入的最小构造）
    fn typed_scan(name: &str, col: &str, dt: DataType) -> LogicalPlan {
        let source = StdArc::new(LogicalTableSource::new(StdArc::new(Schema::new(vec![Field::new(
            col, dt, false,
        )]))));
        LogicalPlanBuilder::scan(name, source, None)
            .unwrap()
            .build()
            .unwrap()
    }

    /// `SELECT <lhs> IN (SELECT col FROM sub) AS r FROM src` 形态
    fn in_subquery_projection(lhs: Expr, sub: LogicalPlan, negated: bool) -> LogicalPlan {
        let e = if negated {
            not_in_subquery(lhs, StdArc::new(sub))
        } else {
            in_subquery(lhs, StdArc::new(sub))
        };
        let input = StdArc::new(typed_scan("src", "a", DataType::Int64));
        LogicalPlan::Projection(
            Projection::try_new(vec![e.alias("r")], input).expect("projection 构造"),
        )
    }

    fn folded_literal(plan: LogicalPlan) -> Option<ScalarValue> {
        let LogicalPlan::Projection(p) = &plan else {
            return None;
        };
        // 折叠产物 = Alias(Literal)（fold 以 schema_name 再别名，可能双层 Alias）
        let mut inner: &Expr = p.expr.first()?;
        while let Expr::Alias(a) = inner {
            inner = a.expr.as_ref();
        }
        match inner {
            Expr::Literal(sv, _) => Some(sv.clone()),
            _ => None,
        }
    }

    #[test]
    fn fold_no_in_subquery_returns_none() {
        let scan = typed_scan("src", "a", DataType::Int64);
        let plan = LogicalPlan::Projection(
            Projection::try_new(vec![col("a").alias("r")], StdArc::new(scan)).unwrap(),
        );
        assert!(fold_cross_type_in_subqueries(&plan).is_none(), "无 IN 子查询不动");
    }

    #[test]
    fn fold_non_projection_root_returns_none() {
        let plan = typed_scan("src", "a", DataType::Int64);
        assert!(fold_cross_type_in_subqueries(&plan).is_none(), "非 Projection 根不动");
    }

    #[test]
    fn fold_string_vs_int_folds_to_false() {
        // 'hello' IN (SELECT x FROM t[Int])：跨系 → 常量 false（in1 label-15..18 契约）
        let sub = typed_scan("t", "x", DataType::Int64);
        let plan = in_subquery_projection(lit("hello"), sub, false);
        let out = fold_cross_type_in_subqueries(&plan).expect("跨类型必须折叠");
        assert_eq!(
            folded_literal(out),
            Some(ScalarValue::Boolean(Some(false))),
            "IN 跨类型折叠为 false"
        );
    }

    #[test]
    fn fold_negated_folds_to_true() {
        // 'hello' NOT IN (SELECT x[Int]) → true
        let sub = typed_scan("t", "x", DataType::Int64);
        let plan = in_subquery_projection(lit("hello"), sub, true);
        let out = fold_cross_type_in_subqueries(&plan).expect("NOT IN 跨类型同样折叠");
        assert_eq!(folded_literal(out), Some(ScalarValue::Boolean(Some(true))));
    }

    #[test]
    fn fold_binary_vs_int_folds_to_false() {
        // x'31' IN (SELECT x[Int])：Binary 不入数值系 → false
        let sub = typed_scan("t", "x", DataType::Int64);
        let lhs = Expr::Literal(ScalarValue::Binary(Some(vec![0x31])), None);
        let plan = in_subquery_projection(lhs, sub, false);
        let out = fold_cross_type_in_subqueries(&plan).expect("Binary×数值跨系折叠");
        assert_eq!(folded_literal(out), Some(ScalarValue::Boolean(Some(false))));
    }

    #[test]
    fn fold_comparable_types_left_untouched() {
        // 数值 × 数值：可比 → 不折叠（交给原优化器）
        let sub = typed_scan("t", "x", DataType::Int64);
        let plan = in_subquery_projection(lit(1_i64), sub, false);
        assert!(fold_cross_type_in_subqueries(&plan).is_none(), "同系可比不折叠");
    }

    #[test]
    fn fold_null_lhs_left_untouched() {
        // Null 家族与任意类型可比 → 不折叠
        let sub = typed_scan("t", "x", DataType::Int64);
        let plan = in_subquery_projection(
            Expr::Literal(ScalarValue::Null, None),
            sub,
            false,
        );
        assert!(fold_cross_type_in_subqueries(&plan).is_none());
    }

    #[test]
    fn fold_multi_column_subquery_ignored() {
        // 子查询非单列：结构性不满足 → 不动
        let source = StdArc::new(LogicalTableSource::new(StdArc::new(Schema::new(vec![
            Field::new("x", DataType::Int64, false),
            Field::new("y", DataType::Int64, false),
        ]))));
        let sub = LogicalPlanBuilder::scan("t", source, None)
            .unwrap()
            .build()
            .unwrap();
        let plan = in_subquery_projection(lit("hello"), sub, false);
        assert!(fold_cross_type_in_subqueries(&plan).is_none(), "多列子查询不折叠");
    }

    // ── OptimizerRule::rewrite 主链路（LeftMark join 改写）─────────

    /// plan 树内是否残留 InSubquery 表达式
    fn plan_has_in_subquery(plan: &LogicalPlan) -> bool {
        plan.exists(|p| {
            Ok(p
                .expressions()
                .iter()
                .any(|e| e.exists(|x| Ok(matches!(x, Expr::InSubquery(_)))).unwrap_or(false)))
        })
        .unwrap_or(false)
    }

    #[test]
    fn rewrite_non_projection_passes_through() {
        let scan = typed_scan("src", "a", DataType::Int64);
        let ctx = datafusion::optimizer::OptimizerContext::new();
        let out = InSubqueryProjectionRule
            .rewrite(scan, &ctx)
            .expect("非 Projection 根应原样通过");
        assert!(!out.transformed, "无改写");
    }

    #[test]
    fn rewrite_projection_without_in_subquery_noop() {
        let scan = typed_scan("src", "a", DataType::Int64);
        let plan = LogicalPlan::Projection(
            Projection::try_new(vec![col("a").alias("r")], StdArc::new(scan)).unwrap(),
        );
        let ctx = datafusion::optimizer::OptimizerContext::new();
        let out = InSubqueryProjectionRule
            .rewrite(plan, &ctx)
            .expect("无 InSubquery 直通");
        assert!(!out.transformed, "无 InSubquery 不改写");
    }

    #[test]
    fn rewrite_uncorrelated_in_subquery_to_mark_join() {
        // SELECT 1 IN (SELECT x FROM t) AS r FROM src：同系可比 → 完整改写
        let sub = typed_scan("t", "x", DataType::Int64);
        let plan = in_subquery_projection(lit(1_i64), sub, false);
        let ctx = datafusion::optimizer::OptimizerContext::new();
        let out = InSubqueryProjectionRule
            .rewrite(plan, &ctx)
            .expect("uncorrelated IN 投影位应可改写");
        assert!(out.transformed, "必须发生改写");
        assert!(
            !plan_has_in_subquery(&out.data),
            "改写后 plan 树不应残留 InSubquery"
        );
        // 结构断言：改写产物含 LeftMark join（挂在 Projection 输入链上）
        let has_mark = out
            .data
            .exists(|p| {
                Ok(matches!(
                    p,
                    LogicalPlan::Join(j) if j.join_type == JoinType::LeftMark
                ))
            })
            .unwrap_or(false);
        assert!(has_mark, "产物应含 LeftMark join");
        // schema 逐位不变：投影输出仍 1 列、名为 r
        assert_eq!(out.data.schema().fields().len(), 1);
        assert_eq!(out.data.schema().field(0).name(), "r");
    }

    #[test]
    fn rewrite_negated_wraps_not() {
        // SELECT 1 NOT IN (SELECT x FROM t) AS r FROM src：CASE 外再套 NOT
        let sub = typed_scan("t", "x", DataType::Int64);
        let plan = in_subquery_projection(lit(1_i64), sub, true);
        let ctx = datafusion::optimizer::OptimizerContext::new();
        let out = InSubqueryProjectionRule
            .rewrite(plan, &ctx)
            .expect("NOT IN 投影位应可改写");
        assert!(out.transformed);
        assert!(!plan_has_in_subquery(&out.data));
    }

    #[test]
    fn rewrite_cross_type_folds_constant_in_rule() {
        // 'hello' IN (Int 列)：rewrite 内的跨类型短路（常量 false 分支，
        // 与 fold_cross_type 同判据但在优化器规则内生效）
        let sub = typed_scan("t", "x", DataType::Int64);
        let plan = in_subquery_projection(lit("hello"), sub, false);
        let ctx = datafusion::optimizer::OptimizerContext::new();
        let out = InSubqueryProjectionRule
            .rewrite(plan, &ctx)
            .expect("跨类型短路应成功");
        assert!(out.transformed);
        assert!(!plan_has_in_subquery(&out.data));
        assert_eq!(folded_literal(out.data), Some(ScalarValue::Boolean(Some(false))));
    }

    #[test]
    fn rewrite_multiple_in_subqueries_get_unique_keys() {
        // 两个 IN 子查询同投影：key_seq 递增，两处都改写
        let sub1 = typed_scan("t1", "x", DataType::Int64);
        let sub2 = typed_scan("t2", "x", DataType::Int64);
        let e1 = in_subquery(lit(1_i64), StdArc::new(sub1)).alias("r1");
        let e2 = in_subquery(lit(2_i64), StdArc::new(sub2)).alias("r2");
        let input = StdArc::new(typed_scan("src", "a", DataType::Int64));
        let plan = LogicalPlan::Projection(
            Projection::try_new(vec![e1, e2], input).expect("projection"),
        );
        let ctx = datafusion::optimizer::OptimizerContext::new();
        let out = InSubqueryProjectionRule
            .rewrite(plan, &ctx)
            .expect("多 IN 子查询改写");
        assert!(out.transformed);
        assert!(!plan_has_in_subquery(&out.data));
        assert_eq!(out.data.schema().fields().len(), 2, "双列 schema 保持");
    }
}

#[cfg(test)]
mod in_subquery_rule_meta {
    use super::*;

    #[test]
    fn rule_name_distinct_from_official() {
        // 官方 decorrelate 规则不含 inproj 标记——本规则名可区分
        let r = InSubqueryProjectionRule;
        assert!(r.name().contains("in_subquery"), "规则名可识别: {}", r.name());
    }
}

/// 跨类型 IN 短路端到端验收（SLT in1.test label-15..18）：
/// `'hello' IN (SELECT * FROM t1[Int])` → 常量 false、NOT IN → true，
/// 不再抛 simplify_expressions 的 Cast error。经完整 Router 管线验证
/// 规则序（插在 simplify_expressions 前）真实生效。
#[cfg(all(test, feature = "sql-compat"))]
mod cross_type_in_e2e {
    #[tokio::test]
    async fn cross_type_in_subquery_constant_folds() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().unwrap());
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        router
            .execute("CREATE TABLE t1(x INTEGER)")
            .await
            .expect("create");
        for sql_expect in [
            ("SELECT 'hello' IN (SELECT * FROM t1)", "false"),
            ("SELECT 'hello' NOT IN (SELECT * FROM t1)", "true"),
            ("SELECT x'303132' IN (SELECT * FROM t1)", "false"),
            ("SELECT x'303132' NOT IN (SELECT * FROM t1)", "true"),
            // 同类型不短路：空表 IN → false（null-aware CASE 路径）
            ("SELECT 1 IN (SELECT * FROM t1)", "false"),
        ] {
            let (sql, expect) = sql_expect;
            let rows = router.execute_rows(sql).await.unwrap_or_else(|e| {
                panic!("{sql} 不应报错（跨类型 IN 是值语义比较，SQLite/DuckDB 不抛 cast error）: {e}")
            });
            let got = rows
                .first()
                .and_then(|r| r.as_object().and_then(|o| o.values().next().cloned()))
                .map(|v| v.to_string())
                .unwrap_or_default();
            assert_eq!(got, expect, "{sql} → {expect}");
        }
    }
}

