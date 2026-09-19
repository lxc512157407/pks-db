//! 挂账②（Plan52 §2.4）：WITH RECURSIVE 深度上限——对齐 MySQL
//! `cte_max_recursion_depth`（默认 1000）。
//!
//! 病灶（TiDB executor_cte.slt 实证，2026-09-19）：`WITH RECURSIVE qn AS
//! (SELECT a*0 AS b UNION ALL SELECT b+1 FROM qn WHERE b=0 or b=1)` 型
//! 恒真谓词递归无限产出行。DataFusion 官方立场不设防
//! （recursive_query.rs:61 "no limit or checks applied to detect an
//! infinite recursion, it is up to the planner"），且逐轮物化是同步循环
//! ——tokio timeout 打不断（挂账①盲区），12min CPU 满核卡死。
//!
//! 方案：物理优化规则给 `RecursiveQueryExec` 的 recursive_term 包一层
//! 轮次守卫 Exec。DF 执行模型：每轮递归 = `RecursiveQueryStream::
//! poll_next_iteration` 调一次 `recursive_term.execute(0)`——守卫在
//! execute 入口计数，超限报错（MySQL 同款"Recursive query aborted
//! after N iterations"语义，SLT statement error 如实记账）。
//!
//! 计数器与节点分离（`Arc<AtomicUsize>`）：每轮执行前 DF 会
//! `reset_plan_states(recursive_term)`（transform_up `reset_state`，
//! 默认走 `with_new_children` 重建节点）——节点每轮重建，Arc 克隆
//! 保证计数连续不清零。计数生命周期挂查询实例，不挂 plan 节点。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use datafusion::common::tree_node::{Transformed, TransformedResult, TreeNode};
use datafusion::common::Result;
use datafusion::config::ConfigOptions;
use datafusion::error::DataFusionError;
use datafusion::physical_optimizer::PhysicalOptimizerRule;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::physical_plan::execution_plan::PlanProperties;
use datafusion::physical_plan::recursive_query::RecursiveQueryExec;

/// 深度上限默认值：MySQL cte_max_recursion_depth 默认 1000（对齐口径）。
pub const DEFAULT_MAX_RECURSION_DEPTH: usize = 1000;

/// 轮次守卫 Exec：包在 recursive_term 外，execute 入口计数熔断。
///
/// 透传 input 的全部 PlanProperties（不改 partitioning/ordering——
/// RecursiveQueryExec 本就要求 SinglePartition，守卫不改行为只计数）。
struct RecursiveDepthGuardExec {
    input: Arc<dyn ExecutionPlan>,
    /// 外置轮次计数器（节点每轮被 reset_state 重建，Arc 克隆保计数连续）
    counter: Arc<AtomicUsize>,
    max_depth: usize,
    cache: Arc<PlanProperties>,
}

impl RecursiveDepthGuardExec {
    fn new(input: Arc<dyn ExecutionPlan>, max_depth: usize) -> Self {
        Self {
            input: Arc::clone(&input),
            counter: Arc::new(AtomicUsize::new(0)),
            max_depth,
            cache: Arc::clone(input.properties()),
        }
    }
}

impl std::fmt::Debug for RecursiveDepthGuardExec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecursiveDepthGuardExec")
            .field("max_depth", &self.max_depth)
            .field("input", &self.input)
            .finish_non_exhaustive()
    }
}

impl datafusion::physical_plan::DisplayAs for RecursiveDepthGuardExec {
    fn fmt_as(
        &self,
        _t: datafusion::physical_plan::DisplayFormatType,
        f: &mut std::fmt::Formatter,
    ) -> std::fmt::Result {
        write!(
            f,
            "RecursiveDepthGuardExec: max_depth={}",
            self.max_depth
        )
    }
}

impl ExecutionPlan for RecursiveDepthGuardExec {
    fn name(&self) -> &'static str {
        "RecursiveDepthGuardExec"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.cache
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        vec![&self.input]
    }

    fn with_new_children(
        self: Arc<Self>,
        children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        // reset_state 每轮走这里重建节点：克隆同一 counter——计数不清零
        Ok(Arc::new(RecursiveDepthGuardExec {
            input: Arc::clone(&children[0]),
            counter: Arc::clone(&self.counter),
            max_depth: self.max_depth,
            cache: Arc::clone(children[0].properties()),
        }))
    }

    /// 守卫无自有表达式——透传 input 的表达式树（DF55 新契约，
    /// 签名口径同 pks_scan_exec.rs 先例）。
    fn apply_expressions(
        &self,
        f: &mut dyn for<'a> FnMut(
            &'a Arc<dyn datafusion::physical_expr::PhysicalExpr>,
        ) -> datafusion::common::Result<
            datafusion::common::tree_node::TreeNodeRecursion,
        >,
    ) -> datafusion::common::Result<datafusion::common::tree_node::TreeNodeRecursion> {
        self.input.apply_expressions(f)
    }

    fn execute(
        &self,
        partition: usize,
        context: Arc<datafusion::execution::TaskContext>,
    ) -> Result<datafusion::physical_plan::SendableRecordBatchStream> {
        let round = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        if round > self.max_depth {
            return Err(DataFusionError::Execution(format!(
                "Recursive query aborted after {round} iterations (max {}): \
                 check the recursive term's WHERE predicate — MySQL \
                 cte_max_recursion_depth 同款熔断语义",
                self.max_depth
            )));
        }
        self.input.execute(partition, context)
    }
}

/// 物理优化规则：`RecursiveQueryExec` → 官方 `try_new` 路径重建，
/// recursive_term 包守卫（static_term 原样）。
///
/// 注册在物理规则队尾（`context.rs::state_with_pks_rules`）——包裹后
/// 不再有内建规则改写其子树；即使后续 `with_new_children` 重建，
/// `try_new` 的 `assign_work_table` 对子树内 WorkTableExec 幂等替换，
/// 守卫节点结构不受影响。
#[derive(Debug)]
pub struct RecursiveDepthLimitRule {
    pub max_depth: usize,
}

impl Default for RecursiveDepthLimitRule {
    fn default() -> Self {
        Self {
            max_depth: DEFAULT_MAX_RECURSION_DEPTH,
        }
    }
}

impl PhysicalOptimizerRule for RecursiveDepthLimitRule {
    #[allow(deprecated)] // DF55 迁移期：与 SemiJoinBuildSideRule 同款豁免
    fn optimize(
        &self,
        plan: Arc<dyn ExecutionPlan>,
        _config: &ConfigOptions,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        plan.transform_up(|p| {
            let Some(rq) = p.downcast_ref::<RecursiveQueryExec>() else {
                return Ok(Transformed::no(p));
            };
            let guarded = Arc::new(RecursiveDepthGuardExec::new(
                Arc::clone(rq.recursive_term()),
                self.max_depth,
            )) as Arc<dyn ExecutionPlan>;
            let rebuilt = RecursiveQueryExec::try_new(
                rq.name().to_string(),
                rq.schema(),
                Arc::clone(rq.static_term()),
                guarded,
                rq.is_distinct(),
            )
            .map_err(|e| {
                DataFusionError::Internal(format!(
                    "RecursiveDepthLimitRule rebuild failed: {e}"
                ))
            })?;
            Ok(Transformed::yes(Arc::new(rebuilt) as _))
        })
        .data()
    }

    fn name(&self) -> &str {
        "RecursiveDepthLimitRule"
    }

    /// 守卫不改 schema（透传 input），无需校验。
    fn schema_check(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::execution::TaskContext;
    use datafusion::physical_plan::empty::EmptyExec;

    fn batch_plan() -> Arc<dyn ExecutionPlan> {
        Arc::new(EmptyExec::new(Arc::new(Schema::new(vec![Field::new(
            "c1",
            DataType::Int64,
            false,
        )]))))
    }

    fn recursive_plan() -> Arc<dyn ExecutionPlan> {
        let term = batch_plan();
        Arc::new(
            RecursiveQueryExec::try_new(
                "cte1".to_string(),
                term.schema(),
                Arc::clone(&term),
                term,
                false,
            )
            .unwrap(),
        )
    }

    #[test]
    fn rule_metadata() {
        let rule = RecursiveDepthLimitRule::default();
        assert_eq!(rule.name(), "RecursiveDepthLimitRule");
        assert!(!rule.schema_check());
        assert_eq!(rule.max_depth, DEFAULT_MAX_RECURSION_DEPTH);
    }

    #[test]
    fn wraps_recursive_term_keeps_static() {
        let plan = recursive_plan();
        let out = RecursiveDepthLimitRule { max_depth: 7 }
            .optimize(plan, &ConfigOptions::new())
            .unwrap();
        let rq = out.downcast_ref::<RecursiveQueryExec>().unwrap();
        let guard = rq.recursive_term();
        assert_eq!(guard.name(), "RecursiveDepthGuardExec");
        // static_term 不被包裹（保持原算子名，与守卫名不同）
        assert_ne!(rq.static_term().name(), "RecursiveDepthGuardExec");
        // schema 不变（透传）
        assert_eq!(out.schema(), rq.recursive_term().schema());
    }

    #[test]
    fn counter_survives_node_rebuild() {
        // reset_state 每轮重建守卫节点——计数器必须连续（Arc 克隆语义）
        let inner = batch_plan();
        let guard = Arc::new(RecursiveDepthGuardExec::new(inner, 3));
        let rebuilt = Arc::clone(&guard)
            .with_new_children(guard.children().into_iter().cloned().collect())
            .unwrap();
        let g2 = rebuilt.downcast_ref::<RecursiveDepthGuardExec>().unwrap();
        // g2 与原 guard 共享同一计数器
        assert!(Arc::ptr_eq(&guard.counter, &g2.counter));
    }

    #[test]
    fn depth_exceeded_errors() {
        let inner = batch_plan();
        let guard = RecursiveDepthGuardExec::new(inner, 2);
        let ctx = Arc::new(TaskContext::default());
        // 前两轮放行（execute 成功），第三轮熔断
        assert!(guard.execute(0, Arc::clone(&ctx)).is_ok());
        assert!(guard.execute(0, Arc::clone(&ctx)).is_ok());
        let err = match guard.execute(0, ctx) {
            Err(e) => e,
            Ok(_) => panic!("third execute must hit depth limit"),
        };
        assert!(
            err.to_string().contains("aborted after 3 iterations"),
            "err={err}"
        );
    }
}
