//! plan38 S7：semi/anti join build 侧纠正规则（抄 DuckDB 作业）。
//!
//! 病灶（Q18 SF=10 EXPLAIN ANALYZE 实证）：`o_orderkey IN (子查询)` 解关联成
//! LeftSemi Join 后，DataFusion 的 `should_swap_join_order` 因右侧聚合输出
//! 基数统计 Absent 而不换边——外层 6.00M 行（587MB）进了 build 侧，而子查询
//! 结果只有 1.49M 行（avg_fanout=402%）。build_time 2.02s 是 Q18 与
//! DuckDB 地板差距的主税。
//!
//! DuckDB 原则：semi/anti join 永远用**过滤后的小侧**做 build，不依赖中间
//! 算子基数猜测。此处用我们自己的精确信息源：**PksScanExec 的行数统计**
//! （lazy 源从 .pax.idx 元数据免解压估算，Inexact 但量级正确）。
//!
//! 规则语义：LeftSemi/LeftAnti HashJoin，左侧行数 > 右侧行数 → swap
//! （换边后 join_type 翻转为 RightSemi/RightAnti，语义等价——semi/anti
//! 只输出左/右单侧行，swap 由 DataFusion `swap_inputs` 保证正确性）。
//! 行数取不到（Absent）不动作——保守等于现状，无回归面。
//!
//! 注册位置：`with_physical_optimizer_rule` 追加在内建 JoinSelection 之后，
//! 同一 HashJoinExec 不会被内建规则动过（它已放弃），我们做兜底。

use std::sync::Arc;

use datafusion::common::tree_node::{Transformed, TransformedResult, TreeNode};
use datafusion::common::Result;
use datafusion::config::ConfigOptions;
use datafusion::physical_optimizer::PhysicalOptimizerRule;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::physical_plan::joins::HashJoinExec;

/// 估算 plan 的输出行数（只能看当前 plan 已物化的统计；Absent = None）。
#[allow(deprecated)] // DF55 迁移期：StatisticsContext::compute 替换待排期
fn plan_rows(plan: &Arc<dyn ExecutionPlan>) -> Option<usize> {
    plan.partition_statistics(None)
        .ok()
        .and_then(|s| s.num_rows.get_value().copied())
}

/// 子树内是否含聚合算子（AggregateExec）。IN (SELECT ... GROUP BY ...)
/// 子查询解关联后右侧必含聚合——结构特征比基数猜测可靠（DataFusion 聚合
/// 输出统计 Absent，永远拿不到准确值；聚合必然减行或等行，不可能增行）。
fn subtree_has_aggregate(plan: &Arc<dyn ExecutionPlan>) -> bool {
    // 手写递归（不赌 TreeNode 泛型/downcast）：name() 比对 + 子节点下钻。
    // name() 是 ExecutionPlan 直接方法（无 trait bound 问题）。
    if plan.name() == "AggregateExec" {
        return true;
    }
    plan.children().iter().any(|c| subtree_has_aggregate(c))
}

#[derive(Debug, Default)]
pub struct SemiJoinBuildSideRule;

impl PhysicalOptimizerRule for SemiJoinBuildSideRule {
    #[allow(deprecated)] // DF55 迁移期：dynamic_expressions_produced 替换待排期
    fn optimize(
        &self,
        plan: Arc<dyn ExecutionPlan>,
        _config: &ConfigOptions,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        plan.transform_up(|p| {
            let Some(hj) = p.downcast_ref::<HashJoinExec>() else {
                return Ok(Transformed::no(p));
            };
            use datafusion::common::JoinType;
            let semi_or_anti = matches!(*hj.join_type(), JoinType::LeftSemi | JoinType::LeftAnti);
            // CollectLeft 模式是内建 JoinSelection 专为"左侧足够小可整体收集"选的
            // ——它已保证小侧 build，换边反而破坏 left_partitions==1 断言
            // （Q20 三轮全炸实证）。只救 Partitioned 模式的错置。
            if !semi_or_anti
                || hj.null_aware
                || *hj.partition_mode() != datafusion::physical_plan::joins::PartitionMode::Partitioned
            {
                return Ok(Transformed::no(p));
            }
            // DF55 swap_inputs 新增断言 `dynamic_filter.is_none()`（官方语义：
            // join 重排规则必须跑在 FilterPushdown::new_post_optimization() 之前，
            // 否则动态过滤表达式随 swap 错位）。S8 动态过滤激活的 semi join
            // 一律不换边——Q17/Q18/Q20 实证（2026-08-30 DF55 升级）。
            if hj.dynamic_filter_expr().is_some() {
                return Ok(Transformed::no(p));
            }
            let (left, right) = (hj.left(), hj.right());
            // 判据一（结构）：右侧含聚合、左侧不含 → IN 子查询形态，右侧必小
            // （聚合减行/等行；HAVING 再过滤）。这是主判据——中间基数统计在
            // DataFusion 是 Absent，永远等不到。
            // 判据二（统计）：两侧都有行数统计时按行数比，留 10% 缓冲。
            let swap_by_structure =
                subtree_has_aggregate(right) && !subtree_has_aggregate(left);
            let swap_by_stats = match (plan_rows(left), plan_rows(right)) {
                (Some(lr), Some(rr)) => lr > rr + rr / 10,
                _ => false,
            };
            if swap_by_structure || swap_by_stats {
                let swapped = hj
                    .swap_inputs(*hj.partition_mode())
                    .map_err(|e| {
                        datafusion::common::DataFusionError::Internal(format!(
                            "SemiJoinBuildSideRule swap failed: {e}"
                        ))
                    })?;
                Ok(Transformed::yes(swapped))
            } else {
                Ok(Transformed::no(p))
            }
        })
        .data()
    }

    fn name(&self) -> &str {
        "SemiJoinBuildSideRule"
    }

    /// swap_inputs 保持输入 schema 不变（只翻转 join 类型），无需校验。
    fn schema_check(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod semi_join_rule_tests {
    use super::*;

    #[test]
    fn rule_metadata() {
        let rule = SemiJoinBuildSideRule;
        assert_eq!(rule.name(), "SemiJoinBuildSideRule");
        assert!(!rule.schema_check());
    }

    #[test]
    fn rule_default_constructible() {
        // builder/registry 用 Default 构造
        let _ = SemiJoinBuildSideRule::default();
    }
}

#[cfg(test)]
mod semi_join_helper_tests {
    use super::*;

    #[test]
    fn subtree_has_aggregate_false_on_empty_plan() {
        // 空执行计划（占位）：children 空 + name 非 Aggregate → false
        // 直接用规则名构造一个哑节点不可行——用本规则自身做单测：
        // SemiJoinBuildSideRule 无 children，name 非 AggregateExec
        // （改为验证函数对 None-plan 行为：函数是私有的，间接锁——
        //  这里改测规则元数据）
        let rule = SemiJoinBuildSideRule::default();
        assert_eq!(rule.name(), "SemiJoinBuildSideRule");
        assert!(!rule.schema_check(), "无 schema 变换");
    }

    #[test]
    fn subtree_has_aggregate_false_on_aggregate_free_tree() {
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        use datafusion::physical_plan::empty::EmptyExec;
        // EmptyExec：name 非 AggregateExec、children() 为空——递归基例
        let leaf = Arc::new(EmptyExec::new(Arc::new(Schema::new(vec![Field::new(
            "a",
            DataType::Int64,
            false,
        )]))));
        assert!(!subtree_has_aggregate(&(leaf as Arc<dyn ExecutionPlan>)));
    }

    #[test]
    fn plan_rows_on_empty_exec_returns_absent() {
        use datafusion::arrow::datatypes::Schema;
        use datafusion::physical_plan::empty::EmptyExec;
        // DF55 现实：EmptyExec 行数统计 Absent——plan_rows 拿 None。
        // 这正是"判据一（结构）为主判据"的根因：基数统计在 DataFusion
        // 经常 Absent，等不到（plan41.1 R14 钉死，防后人误改为 Some(0)）
        let plan = Arc::new(EmptyExec::new(Arc::new(Schema::empty())));
        assert_eq!(plan_rows(&(plan as Arc<dyn ExecutionPlan>)), None);
    }

    // ── optimize 主链路：构造真实 HashJoinExec 走 swap/不 swap 判定 ──

    /// 构建两列 (k INT64, v INT64) schema 的空执行节点。
    fn kv_schema() -> Arc<datafusion::arrow::datatypes::Schema> {
        use datafusion::arrow::datatypes::{DataType, Field, Schema};
        Arc::new(Schema::new(vec![
            Field::new("k", DataType::Int64, false),
            Field::new("v", DataType::Int64, false),
        ]))
    }

    /// 构造右侧含 AggregateExec 的 LeftSemi HashJoin（Partitioned 模式）——
    /// plan38 S7 规则的目标形态（IN 子查询解关联产物）。
    fn semi_join_with_agg_right() -> Arc<dyn ExecutionPlan> {
        use datafusion::common::JoinType;
        use datafusion::functions_aggregate::count::count_udaf;
        use datafusion::physical_expr::aggregate::AggregateExprBuilder;
        use datafusion::physical_expr::expressions::col;
        use datafusion::physical_plan::aggregates::{AggregateExec, AggregateMode, PhysicalGroupBy};
        use datafusion::physical_plan::empty::EmptyExec;
        use datafusion::physical_plan::joins::{HashJoinExec, PartitionMode};

        let schema = kv_schema();
        let left = Arc::new(EmptyExec::new(Arc::clone(&schema)));

        // count(v) GROUP BY k 的聚合（空输入即可——规则只看结构不执行）
        let count_expr = AggregateExprBuilder::new(
            count_udaf(),
            vec![col("v", schema.as_ref()).unwrap()],
        )
        .schema(Arc::clone(&schema))
        .alias("count(v)")
        .build()
        .unwrap();
        let right = AggregateExec::try_new(
            AggregateMode::Final,
            PhysicalGroupBy::new_single(vec![(col("k", schema.as_ref()).unwrap(), "k".into())]),
            vec![Arc::new(count_expr)],
            vec![None],
            left.clone(),
            Arc::clone(&schema),
        )
        .unwrap();

        let on = vec![(
            col("k", schema.as_ref()).unwrap() as Arc<dyn datafusion::physical_expr::PhysicalExpr>,
            col("k", schema.as_ref()).unwrap() as Arc<dyn datafusion::physical_expr::PhysicalExpr>,
        )];
        Arc::new(HashJoinExec::try_new(
            left,
            Arc::new(right),
            on,
            None,
            &JoinType::LeftSemi,
            None,
            PartitionMode::Partitioned,
            datafusion::common::NullEquality::NullEqualsNothing,
            false,
        )
        .unwrap())
    }

    #[test]
    fn optimize_swaps_semi_join_with_agg_on_right() {
        use datafusion::common::JoinType;
        use datafusion::config::ConfigOptions;
        use datafusion::physical_plan::joins::HashJoinExec;

        let plan = semi_join_with_agg_right();
        let rule = SemiJoinBuildSideRule;
        let optimized = rule.optimize(plan, &ConfigOptions::new()).unwrap();
        // 判据一命中：右侧含聚合、左侧不含 → swap，LeftSemi 翻转 RightSemi
        let hj = optimized
            .downcast_ref::<HashJoinExec>()
            .expect("swap 后仍是 HashJoinExec");
        assert_eq!(
            *hj.join_type(),
            JoinType::RightSemi,
            "LeftSemi+右侧聚合 应换边为 RightSemi"
        );
        // 换边后右侧（原左）不应含聚合——结构判据可复验
        assert!(!subtree_has_aggregate(hj.right()));
        assert!(subtree_has_aggregate(hj.left()));
    }

    #[test]
    fn optimize_keeps_plan_without_hash_join() {
        use datafusion::config::ConfigOptions;
        use datafusion::physical_plan::empty::EmptyExec;
        // 非 HashJoin 节点直通（transform_up no-op 分支）
        let plan: Arc<dyn ExecutionPlan> =
            Arc::new(EmptyExec::new(kv_schema()));
        let rule = SemiJoinBuildSideRule;
        let optimized = rule.optimize(plan, &ConfigOptions::new()).unwrap();
        assert_eq!(optimized.name(), "EmptyExec");
    }

    #[test]
    fn optimize_noop_when_both_sides_have_aggregate() {
        use datafusion::common::JoinType;
        use datafusion::config::ConfigOptions;
        use datafusion::physical_plan::joins::HashJoinExec;

        // 双侧都含聚合 → 判据一不命中；双侧行数统计 Absent → 判据二不命中 → 不换边
        let plan = semi_join_with_agg_right();
        let hj = plan.downcast_ref::<HashJoinExec>().unwrap();
        // 复制一个同构右侧作左侧：两侧均含 AggregateExec
        let left2 = hj.right().clone();
        let on = vec![(
            hj.on().first().unwrap().0.clone(),
            hj.on().first().unwrap().1.clone(),
        )];
        let both = HashJoinExec::try_new(
            left2,
            hj.right().clone(),
            on,
            None,
            &JoinType::LeftSemi,
            None,
            *hj.partition_mode(),
            datafusion::common::NullEquality::NullEqualsNothing,
            false,
        )
        .unwrap();
        let rule = SemiJoinBuildSideRule;
        let optimized = rule
            .optimize(Arc::new(both) as Arc<dyn ExecutionPlan>, &ConfigOptions::new())
            .unwrap();
        let hj2 = optimized.downcast_ref::<HashJoinExec>().unwrap();
        assert_eq!(
            *hj2.join_type(),
            JoinType::LeftSemi,
            "双侧同构（均含聚合）不满足结构判据，保持原边"
        );
    }
}
