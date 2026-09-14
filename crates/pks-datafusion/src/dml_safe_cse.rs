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
