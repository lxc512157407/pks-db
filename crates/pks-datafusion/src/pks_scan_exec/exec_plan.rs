use super::*;
impl ExecutionPlan for PksScanExec {
    fn name(&self) -> &'static str {
        Self::static_name()
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        Vec::new() // 叶子节点
    }

    fn with_new_children(
        self: Arc<Self>,
        _children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> Result<Arc<dyn ExecutionPlan>> {
        Ok(self) // 无 children，原样返回
    }

    fn execute(
        &self,
        partition: usize,
        _context: Arc<TaskContext>,
    ) -> Result<SendableRecordBatchStream> {
        let total = self.partition_count();
        if partition >= total {
            return Err(DataFusionError::Execution(format!(
                "PksScanExec: partition {partition} out of bounds ({total} total)"
            )));
        }
        match &self.source {
            ScanSource::Chunks(chunks) => {
                // 空表（chunks 为空）时构造函数保证 partitions=1，取 0 号分区出空 batch。
                if chunks.is_empty() {
                    let schema = Arc::clone(&self.schema);
                    let fut = futures::future::ready(Ok(RecordBatch::new_empty(schema)));
                    return Ok(Box::pin(RecordBatchStreamAdapter::new(
                        Arc::clone(&self.schema),
                        futures::stream::once(fut),
                    )));
                }
                let chunk = chunks.get(partition).and_then(|slot| {
                    slot.lock()
                        .ok()
                        // take 所有权（重复执行同分区 = 上一次已消费 → 此处 None → 响亮报错）
                        .and_then(|mut g| g.take())
                });
                let chunk = chunk.ok_or_else(|| {
                    DataFusionError::Execution(format!(
                        "PksScanExec: partition {partition} unavailable or already consumed (same plan instance cannot execute twice; re-scan required)"
                    ))
                })?;
                let baseline = BaselineMetrics::new(&self.metrics, partition);
                self.execute_chunk(chunk, baseline)
            }
            ScanSource::Streaming(stream) => {
                // plan37 无锁取块：游标 fetch_add 原子推进，解码（next_chunk 内
                // 解压+转换）在各分区线程并行执行——不持有任何锁。
                //
                // plan36 §10.5 分区合并：每分区循环取块直到流尽（分区数远小于
                // 块数时，一个分区 task 消费多个块；游标原子性保证跨分区不重
                // 不漏）。转换即产即弃（futures::stream::unfold），流式不物化。
                let visible_fields = self.visible_fields.clone();
                let stream = Arc::clone(stream);
                let schema = Arc::clone(&self.schema);
                // plan38 C 案：物化前行级裁剪（谓词空 = 零开销直通；裁剪
                // 失败变体保守放行，FilterExec 保底）
                let predicates = self.predicates.clone();
                // plan39 S8：join 动态过滤（build 侧 min/max），batch 产出后应用
                let dyn_filters = self.dyn_filters.clone();
                // P3（RLS lazy 通道）：归属白名单 chunk 层裁剪（权威过滤——
                // owner 列是 hidden 列不在 Arrow schema，FilterExec 无法兜底，
                // 必须在此裁净；裁不动 = 安全失败直接报错而非放行）
                let owner_allowed = self.owner_allowed.clone();
                // plan39 S12：解码可观测性（每块转换计时累计）
                let baseline = BaselineMetrics::new(&self.metrics, partition);
                // unfold 状态 = (Option<ColumnarChunk>, Vec<RecordBatch>, usize)：
                // chunk 暂存 / 攒批暂存 / 攒批行数。二十四期：出口攒批——
                // 22 题 A/B 全量净输 14.6%（Q13 -66% 大赢但 Q12 +86% 等
                // 17 题大输）。二十五期自适应：默认 0=关；provider 侧
                // filters 含 Like 时 with_batch_target(65536)（like kernel
                // 逐批 matcher 固定成本，Q13 Filter 237→26ms）；环境变量
                // PKS_BATCH_ROWS 显式值优先（手工 A/B 门保留）。
                let batch_target: usize = std::env::var("PKS_BATCH_ROWS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(self.batch_target);
                let unfold = futures::stream::unfold(
                    (None, Vec::new(), 0usize),
                    move |(mut stash_opt, mut batch_acc, mut acc_rows)| {
                        let visible_fields = visible_fields.clone();
                        let stream = Arc::clone(&stream);
                        let schema = Arc::clone(&schema);
                        let predicates = predicates.clone();
                        let dyn_filters = dyn_filters.clone();
                        let owner_allowed = owner_allowed.clone();
                        let baseline = baseline.clone();
                        async move {
                            loop {
                            let chunk = match stash_opt.take() {
                                Some(c) => c,
                                None => match stream.next_chunk() {
                                    Some(Ok(c)) => c,
                                    Some(Err(e)) => {
                                        return Some((
                                            Err(DataFusionError::Execution(format!(
                                                "PksScanExec: lazy scan failed: {e}"
                                            ))),
                                            (None, batch_acc, acc_rows),
                                        ))
                                    }
                                    None => {
                                        // 流尽：冲刷攒批余量（可能空——空不产批）
                                        if batch_acc.is_empty() {
                                            return None;
                                        }
                                        let merged = datafusion::arrow::compute::concat_batches(
                                            &schema, &batch_acc,
                                        )
                                        .map_err(|e| {
                                            DataFusionError::ArrowError(Box::new(e), None)
                                        });
                                        return Some((merged, (None, Vec::new(), 0usize)));
                                    }
                                },
                            };
                            let _timer = baseline.elapsed_compute().timer();
                            // P3：归属裁剪先于谓词裁剪（权威安全过滤）。
                            // 无归属约束直通；chunk 缺 owner 列 = schema 违约
                            //（白名单在则表必有归属列），fail-closed 报错。
                            let chunk = match &owner_allowed {
                                None => chunk,
                                Some(allowed) => {
                                    match owner_prune_chunk(chunk, allowed) {
                                        Ok(pruned) => pruned,
                                        Err(e) => {
                                            return Some((
                                                Err(DataFusionError::Execution(format!(
                                                    "PksScanExec: owner filtering failed: {e}"
                                                ))),
                                                (None, batch_acc, acc_rows),
                                            ))
                                        }
                                    }
                                }
                            };
                            let chunk = if predicates.is_empty() {
                                chunk
                            } else {
                                // 借用求存活下标；有任何不可裁情形（缺列/不可比/
                                // 全存活/prune 变体不支持）直通原 chunk——
                                // FilterExec 保底，多扫不算错
                                match crate::datafusion::arrow_conv::chunk_live_rows(
                                    &chunk, &predicates,
                                ) {
                                    Some(live) if live.len() < chunk.num_rows() => {
                                        crate::datafusion::arrow_conv::prune_chunk_by_rows(
                                            &chunk, &live,
                                        )
                                        .unwrap_or(chunk)
                                    }
                                    _ => chunk,
                                }
                            };
                            let rows = chunk.num_rows();
                            let result = if rows == 0 {
                                Ok(RecordBatch::new_empty(Arc::clone(&schema)))
                            } else if visible_fields.is_empty() {
                                RecordBatch::try_new_with_options(
                                    Arc::clone(&schema),
                                    Vec::new(),
                                    &RecordBatchOptions::new().with_row_count(Some(rows)),
                                )
                                .map_err(|e| DataFusionError::ArrowError(Box::new(e), None))
                            } else {
                                columnar_chunk_into_record_batch(chunk, &visible_fields, Arc::clone(&schema))
                                    .map_err(|e| DataFusionError::ArrowError(Box::new(e), None))
                            }
                            // plan39 S8：动态过滤（join build 侧区间）在 batch 产出后应用
                            .map(|b| {
                                let out = Self::apply_dyn_filters(&dyn_filters, b);
                                baseline.record_output(out.num_rows());
                                out
                            });
                            match result {
                                Ok(b) => {
                                    let rows = b.num_rows();
                                    // 空批不进暂存（防 concat_batches 空 batch 语义）
                                    if rows == 0 {
                                        continue;
                                    }
                                    // 攒批关闭（target=0）：直通单 chunk 批（旧路径口径）
                                    if batch_target == 0 {
                                        return Some((Ok(b), (None, Vec::new(), 0usize)));
                                    }
                                    batch_acc.push(b);
                                    acc_rows += rows;
                                    if acc_rows >= batch_target {
                                        let merged = datafusion::arrow::compute::concat_batches(
                                            &schema, &batch_acc,
                                        )
                                        .map_err(|e| {
                                            DataFusionError::ArrowError(Box::new(e), None)
                                        });
                                        return Some((merged, (None, Vec::new(), 0usize)));
                                    }
                                    // 未够线：继续取下一 chunk（loop 回 stash 空→取流）
                                }
                                Err(e) => {
                                    return Some((Err(e), (None, batch_acc, acc_rows)));
                                }
                            }
                            }
                        }
                    },
                );
                Ok(Box::pin(RecordBatchStreamAdapter::new(
                    Arc::clone(&self.schema),
                    unfold,
                )))
            }
        }
    }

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

    fn partition_statistics(&self, partition: Option<usize>) -> Result<Arc<Statistics>> {
        // 统计已不再被 CBO 使用，缺省 Unknown 即可。
        //
        // Streaming 源（plan37 P1）：免解压从 .pax.idx 元数据估算（key_range
        // 交叠块行数和 + 尾块），报 **Inexact**——旧版此处报 Exact(0) 是主动
        // 谎报"0 行表"，物理优化器按行数选 build 侧/Join 策略时被系统性误导。
        // delta 行级排除与块内剪枝使实际产出 ≤ 估算（保守上界，量级正确）。
        // 单分区（Some(p)）是 work-stealing 消费槽而非固定块区间，均摊值。
        let (rows, exact) = match (&self.source, partition) {
            (ScanSource::Chunks(chunks), Some(p)) => (
                chunks
                    .get(p)
                    .and_then(|m| m.lock().ok())
                    .map(|g| g.as_ref().map(|c| c.num_rows()).unwrap_or(0))
                    .unwrap_or(0),
                true,
            ),
            (ScanSource::Chunks(chunks), None) => (
                chunks
                    .iter()
                    .map(|m| {
                        m.lock()
                            .map(|g| g.as_ref().map(|c| c.num_rows()).unwrap_or(0))
                            .unwrap_or(0)
                    })
                    .sum(),
                true,
            ),
            (ScanSource::Streaming(s), None) => (s.estimated_rows() as usize, false),
            (ScanSource::Streaming(s), Some(_)) => {
                let parts = self.partition_count().max(1);
                (s.estimated_rows() as usize / parts, false)
            }
        };
        let mut stats = Statistics::new_unknown(self.schema.as_ref());
        stats.num_rows = if exact {
            datafusion::common::stats::Precision::Exact(rows)
        } else {
            datafusion::common::stats::Precision::Inexact(rows)
        };
        // 列级 null_count（Chunks 源逐块求和，Exact）——**默认开**（2026-09-04 W1
        // 翻转）：税源=逐块 O(n) 迭代（旧 `ChunkColumn::null_count()`）已被 plan43
        // E1a-1 惰性 memoize 消除（每 chunk 每列 O(1) 惰性计数）；Streaming 源
        // 由 idx v2 统计节提供免解压 null/distinct（物化期真值，open 时聚合）。
        // 规划税（Q2/Q19 +15~25ms，2026-08-31 实测）已消除——统计默认开。
        // 逃生门：`PKS_NULL_STATS=0` 强制关（Chunks 源恢复 O(n) 旧税）。
        //
        // 消费方：null_count=Exact(0) 使 DF 消恒真 join 键 IS NOT NULL；DF55
        // FilterExec 构造经 StatisticsContext 每查询拉取本统计（税源即此）。
        // Streaming 源未解码无逐列 null 计数——由 idx v2 统计节聚合后上报。
        let null_stats_on =
            std::env::var("PKS_NULL_STATS").ok().as_deref() != Some("0");
        if null_stats_on {
            match &self.source {
                ScanSource::Chunks(chunks) => {
                    let n_cols = self.schema.fields().len();
                    let mut nulls: Vec<usize> = vec![0; n_cols];
                    for m in chunks.iter() {
                        let Ok(guard) = m.lock() else { continue };
                        let Some(c) = guard.as_ref() else { continue };
                        for (out_i, f) in self.schema.fields().iter().enumerate() {
                            if let Some(col_i) = c
                                .field_names
                                .iter()
                                .position(|n| n == f.name())
                            {
                                if let Some(out_slot) = nulls.get_mut(out_i) {
                                    *out_slot += c.columns.get(col_i).map(|col| col.null_count()).unwrap_or(0);
                                }
                            }
                        }
                    }
                    stats.column_statistics = nulls
                        .into_iter()
                        .map(|n| datafusion::common::stats::ColumnStatistics {
                            null_count: datafusion::common::stats::Precision::Exact(n),
                            ..Default::default()
                        })
                        .collect();
                }
                ScanSource::Streaming(s) => {
                    // plan44 W1：idx v2 统计节——免解压 null/distinct 聚合
                    // delta 非空 → Inexact（idx 快照与实际有偏差）；delta 空 → Exact
                    if let Some((nulls, distincts)) = s.column_null_distinct_counts() {
                        let exact = s.delta_free();
                        stats.column_statistics = self
                            .schema
                            .fields()
                            .iter()
                            
                            .map(|f| {
                                // 按实体字段名映射到 idx 统计位（column_null_distinct_counts
                                // 按实体字段位索引，与 schema 列名一一对应）
                                let idx_i = self
                                    .fields
                                    .iter()
                                    .position(|ef| ef.name == *f.name());
                                let null = idx_i.and_then(|i| nulls.get(i).copied());
                                let distinct = idx_i.and_then(|i| distincts.get(i).copied());
                                datafusion::common::stats::ColumnStatistics {
                                    // null_count：idx 快照 + delta 尾块合并，delta 非空时 Inexact
                                    null_count: match (null, exact) {
                                        (Some(n), true) => {
                                            datafusion::common::stats::Precision::Exact(n as usize)
                                        }
                                        (Some(n), false) => {
                                            datafusion::common::stats::Precision::Inexact(n as usize)
                                        }
                                        (None, _) => datafusion::common::stats::Precision::Absent,
                                    },
                                    // distinct_count：跨块求和恒 Inexact（每块独立去重，跨块重复值双计）
                                    distinct_count: match distinct {
                                        Some(d) => {
                                            datafusion::common::stats::Precision::Inexact(d as usize)
                                        }
                                        None => datafusion::common::stats::Precision::Absent,
                                    },
                                    ..Default::default()
                                }
                            })
                            .collect();
                    }
                }
            }
        }
        Ok(Arc::new(stats))
    }

    /// plan39 S12：扫描解码可观测性——`elapsed_compute`（解码+转换 CPU）
    /// 与 `output_rows`（物化行数）。S11 Q1 拆账暴露本算子 metrics 空白
    /// （75% 端到端靠减法推出）；补挂后 EXPLAIN ANALYZE 直读。
    fn metrics(&self) -> Option<MetricsSet> {
        Some(self.metrics.clone_inner())
    }

    /// DF55 ExecutionPlan 协议（#24068 世代）：暴露本节点持有的 PhysicalExpr
    /// 根供外部遍历（优化器 CSE/模式匹配用）。PksScanExec 持有的是 S8 动态
    /// 过滤表达式（dyn_filters）；predicates 是内部 ScanPredicate 非引擎类型。
    fn apply_expressions(
        &self,
        f: &mut dyn for<'a> FnMut(
            &'a Arc<dyn datafusion::physical_expr::PhysicalExpr>,
        ) -> datafusion::common::Result<
            datafusion::common::tree_node::TreeNodeRecursion,
        >,
    ) -> datafusion::common::Result<datafusion::common::tree_node::TreeNodeRecursion> {
        use datafusion::common::tree_node::TreeNodeRecursion;
        for expr in &self.dyn_filters {
            f(expr)?;
        }
        Ok(TreeNodeRecursion::Continue)
    }
}

