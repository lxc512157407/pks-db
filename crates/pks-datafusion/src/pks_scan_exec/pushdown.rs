//! 谓词下推面（自 exec_plan.rs 1:1 下沉）：gather_filters/handle_child_pushdown。

use super::*;

impl PksScanExec {
    /// plan39 S8：物理 filter 下推协议（叶子版）。
    ///
    /// `gather`（Pre 相）：不做任何声明（叶子无 children 可推），全部标记
    /// unsupported——但这一步让 parent filters 沿协议到达 `handle_child_pushdown_result`。
    /// `handle`（回程）：把 **DynamicFilterPhysicalExpr** 挂进自身（克隆节点、
    /// 持有 Arc）。持有即 `is_used()=true`——HashJoin 侧 `enable_dynamic_filter_pushdown`
    /// 的判定条件，也是 perfect hash join（ArrayMap）bounds 计算的开关。
    /// 其余普通谓词仍按 unsupported 上报（FilterExec 兜底，语义与现状一致）。
    fn gather_filters_for_pushdown(
        &self,
        _phase: FilterPushdownPhase,
        parent_filters: Vec<Arc<dyn datafusion::physical_expr::PhysicalExpr>>,
        _config: &datafusion::config::ConfigOptions,
    ) -> Result<datafusion::physical_plan::filter_pushdown::FilterDescription> {
        use datafusion::physical_plan::filter_pushdown::FilterDescription;
        // P2x：S8 诊断探针转 tracing::debug（原 eprintln + PKS_S8_DEBUG 环境门）
        tracing::debug!(
            phase = ?_phase,
            parents = parent_filters.len(),
            "PksScanExec gather_filters_for_pushdown"
        );
        Ok(FilterDescription::all_unsupported(
            &parent_filters,
            &self.children(),
        ))
    }

    fn handle_child_pushdown_result(
        &self,
        _phase: FilterPushdownPhase,
        child_pushdown_result: ChildPushdownResult,
        _config: &datafusion::config::ConfigOptions,
    ) -> Result<FilterPushdownPropagation<Arc<dyn ExecutionPlan>>> {
        // 叶子节点：self_filters 结构上恒空，parent_filters 里找动态过滤表达式
        let dyn_filters: Vec<Arc<dyn datafusion::physical_expr::PhysicalExpr>> =
            child_pushdown_result
                .parent_filters
                .iter()
                .filter_map(|f| {
                    // 只认直接类型的 DynamicFilter（join 的 handle 阶段
                    // downcast 成功后重挂 plan，到 scan 的引用即直接类型；
                    // with_children 转换过的变体共享 inner Arc，物理树上
                    // 不出现在 scan 侧）。
                    f.filter
                        .downcast_ref::<
                            datafusion::physical_plan::expressions::DynamicFilterPhysicalExpr,
                        >()
                        .map(|_| Arc::clone(&f.filter))
                })
                .collect();
        // P2x：S8/S13 诊断探针转 tracing::debug（原 eprintln + PKS_S8_DEBUG 环境
        // 门，直刷 stderr）。S13 探针意图保留：dump 每个 dyn filter 的 inner 表达式
        // 类型——判定 DF55 membership（InList/Map）下推是否抵达 scan 侧，纯诊断。
        for (i, f) in dyn_filters.iter().enumerate() {
            let inner_desc = f
                .downcast_ref::<
                    datafusion::physical_plan::expressions::DynamicFilterPhysicalExpr,
                >()
                .map(|df| {
                    df.current()
                        .map(|e| format!("{:?}", e))
                        .unwrap_or_else(|e| format!("<err {e}>"))
                })
                .unwrap_or_else(|| "<not-dyn>".into());
            tracing::debug!(idx = i, inner = %inner_desc, "S8: dynamic filter inner expr");
        }
        tracing::debug!(
            phase = ?_phase,
            parents = child_pushdown_result.parent_filters.len(),
            dyn_found = dyn_filters.len(),
            "PksScanExec handle_child_pushdown_result"
        );
        // plan39 S8（2026-08-30 实测后默认关闭）：min/max 区间型 dyn filter 对
        // TPC-H 连续键值域（l_orderkey 全表覆盖）裁 0 行，纯付每批 evaluate 税
        // ——Q18 174→205ms 负优化。协议接线保留：等 DataFusion membership
        // （bloom）filter 下推时，PKS_DYN_FILTER=1 开启即生效（低选择性区间
        // 查询负载可先行打开验证）。
        if dyn_filters.is_empty()
            || std::env::var("PKS_DYN_FILTER").ok().as_deref() != Some("1")
        {
            return Ok(FilterPushdownPropagation::all_unsupported(
                child_pushdown_result,
            ));
        }
        // 克隆自身挂 filters（协议惯例：不可变节点 → 替换节点）
        let mut new_node = self.clone();
        new_node.dyn_filters = dyn_filters;
        let n_parent = child_pushdown_result.parent_filters.len();
        Ok(FilterPushdownPropagation {
            // 每个 parent filter 仍报 No：动态过滤是"参考性"消费（build 未完成时
            // lit(true) 放行），不能替代 FilterExec 的权威过滤
            filters: (0..n_parent).map(|_| PushedDown::No).collect(),
            updated_node: Some(Arc::new(new_node) as Arc<dyn ExecutionPlan>),
        })
    }
}
