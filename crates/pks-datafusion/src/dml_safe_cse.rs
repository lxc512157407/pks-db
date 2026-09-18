//! DML 安全的 CommonSubexprEliminate 包装（SLT index/delete/10 深水区根因修复）。
//!
//! # 根因（2026-09-09 定性）
//! DF 逻辑优化器的公共子表达式消除（CSE）会把 DML Filter 谓词里重复出现的
//! 子表达式改写成 `__common_expr_N` 占位列。`TableProvider::delete_from` 实收
//! 的 filters 因此带占位列名，行级复核 `row_matches_expr` 无法求值 → 按设计
//! 返回 false（宁不删不误删）→ **少删**。SLT 实锤（delete/10/slt_good_0:21244）：
//! `DELETE ... WHERE col0 > 17 OR (... OR col0 > 17 ...)` 首分支对全部 10 行
//! 为 true 应全删，实际只删 1 行——首分支被 CSE 改写为占位列后整支失效，
//! 命中的那行靠嵌套深处未被改写的 `col1 > 88.3` 子谓词。同款谓词的 SELECT
//! 正确（FilterExec 求值完整谓词），仅 DML 路径受害。
//!
//! # 修法
//! CSE 规则对 `LogicalPlan::Dml` 子树短路：DML 全表扫描 + 行级求值本就不吃
//! CSE 红利（CSE 的收益在 Projection/Aggregate 复用计算），跳过无性能损失；
//! SELECT/DDL 路径完整保留 CSE 优化。

use datafusion::common::tree_node::Transformed;
use datafusion::logical_expr::LogicalPlan;
use datafusion::optimizer::common_subexpr_eliminate::CommonSubexprEliminate;
use datafusion::optimizer::{OptimizerConfig, OptimizerRule};
use std::fmt::Debug;
use std::result::Result;

/// 包装 [`CommonSubexprEliminate`]：DML 语句子树短路，其余委托原规则。
#[derive(Debug)]
pub struct DmlSafeCommonSubexprEliminate;

impl OptimizerRule for DmlSafeCommonSubexprEliminate {
    fn name(&self) -> &str {
        "DmlSafeCommonSubexprEliminate"
    }

    fn rewrite(
        &self,
        plan: LogicalPlan,
        config: &dyn OptimizerConfig,
    ) -> Result<Transformed<LogicalPlan>, datafusion::error::DataFusionError> {
        if matches!(plan, LogicalPlan::Dml(_)) {
            return Ok(Transformed::no(plan));
        }
        CommonSubexprEliminate::new().rewrite(plan, config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
    use datafusion::logical_expr::builder::LogicalTableSource;
    use datafusion::logical_expr::dml::{DmlStatement, WriteOp};
    use datafusion::logical_expr::logical_plan::Projection;
    use datafusion::logical_expr::{col, LogicalPlanBuilder};
    use datafusion::optimizer::OptimizerContext;
    use std::sync::Arc as StdArc;

    fn test_schema() -> SchemaRef {
        StdArc::new(Schema::new(vec![
            Field::new("a", DataType::Int64, false),
            Field::new("b", DataType::Int64, false),
        ]))
    }

    fn table_source() -> StdArc<LogicalTableSource> {
        StdArc::new(LogicalTableSource::new(test_schema()))
    }

    /// DELETE 的 DML 计划（SLT 实锤形态：DML 根 + 输入为源表扫描）
    fn dml_delete_plan() -> LogicalPlan {
        let scan = LogicalPlanBuilder::scan("t", table_source(), None)
            .unwrap()
            .build()
            .unwrap();
        LogicalPlan::Dml(DmlStatement::new(
            "t".into(),
            table_source(),
            WriteOp::Delete,
            StdArc::new(scan),
        ))
    }

    /// SELECT 上的 CSE 候选：投影里 `a + b` 重复出现两次
    fn cse_candidate_plan() -> LogicalPlan {
        let scan = LogicalPlanBuilder::scan("t", table_source(), None)
            .unwrap()
            .build()
            .unwrap();
        let e1 = col("a") + col("b");
        let e2 = col("a") + col("b");
        LogicalPlan::Projection(
            Projection::try_new(vec![e1.alias("x"), e2.alias("y")], StdArc::new(scan)).unwrap(),
        )
    }

    #[test]
    fn rule_name_is_stable() {
        assert_eq!(
            DmlSafeCommonSubexprEliminate.name(),
            "DmlSafeCommonSubexprEliminate"
        );
    }

    #[test]
    fn dml_subtree_short_circuits_without_rewrite() {
        let plan = dml_delete_plan();
        let ctx = OptimizerContext::new();
        let out = DmlSafeCommonSubexprEliminate
            .rewrite(plan.clone(), &ctx)
            .unwrap();
        assert!(!out.transformed, "DML 子树必须 Transformed::no 短路");
        assert!(matches!(out.data, LogicalPlan::Dml(_)), "短路必须原样归还 DML 计划");
    }

    #[test]
    fn select_path_delegates_to_cse_and_extracts_common_expr() {
        let plan = cse_candidate_plan();
        let ctx = OptimizerContext::new();
        let out = DmlSafeCommonSubexprEliminate.rewrite(plan, &ctx).unwrap();
        assert!(out.transformed, "SELECT 路径必须保留 CSE 改写（委托原规则）");
        let rendered = format!("{}", out.data);
        assert!(
            rendered.contains("__common_expr"),
            "重复子表达式必须被提取为 __common_expr 占位列，实际: {rendered}"
        );
    }

    #[test]
    fn dml_input_subtree_is_also_left_untouched() {
        // 修复语义：短路发生在 Dml 根，输入投影里的重复子表达式同样不被改写
        // （DML 行级复核吃的是未改写谓词，任何占位列泄漏都会少删）
        let scan = LogicalPlanBuilder::scan("t", table_source(), None)
            .unwrap()
            .build()
            .unwrap();
        let proj = Projection::try_new(
            vec![(col("a") + col("b")).alias("x"), (col("a") + col("b")).alias("y")],
            StdArc::new(scan),
        )
        .unwrap();
        let plan = LogicalPlan::Dml(DmlStatement::new(
            "t".into(),
            table_source(),
            WriteOp::Delete,
            StdArc::new(LogicalPlan::Projection(proj)),
        ));

        let ctx = OptimizerContext::new();
        let out = DmlSafeCommonSubexprEliminate.rewrite(plan, &ctx).unwrap();
        assert!(!out.transformed);
        let rendered = format!("{}", out.data);
        assert!(
            !rendered.contains("__common_expr"),
            "DML 子树内不得出现 CSE 占位列，实际: {rendered}"
        );
    }

    #[test]
    fn non_dml_plans_without_duplication_pass_through() {
        // 无重复子表达式的普通计划：CSE 委托不改写、不报错
        let scan = LogicalPlanBuilder::scan("t", table_source(), None)
            .unwrap()
            .filter(col("a").gt(col("b")))
            .unwrap()
            .build()
            .unwrap();
        let ctx = OptimizerContext::new();
        let out = DmlSafeCommonSubexprEliminate.rewrite(scan, &ctx).unwrap();
        assert!(!out.transformed, "无公共子表达式的计划必须原样通过");
    }
}
