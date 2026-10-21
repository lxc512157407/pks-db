use super::*;
/// chunk 来源：eager 已全量在手 / plan36 S2 流式逐块拉取。
#[derive(Clone)]
pub(crate) enum ScanSource {
    /// eager：chunks 按 provider `scan_columns` 调用序原样持有（多块表 = 块序，
    /// 与旧 MemTable 路径分区序一致——对拍等价性的锚点之一）。
    ///
    /// 每分区 `Mutex<Option<ColumnarChunk>>`：`execute(&self)` 只能借出共享引用，
    /// 而消费型转换需要 chunk 所有权——execute 时 `take()` 一次性移交。
    /// DataFusion 对同一 plan 的多次执行会重新调 `scan()`（新 plan 新 chunks），
    /// 但防御性兜底：同一 plan 实例重复 execute 同一分区 = 响亮报错，不静默空数据。
    Chunks(Arc<Vec<Mutex<Option<ColumnarChunk>>>>),
    /// plan37：lazy 无锁并行流。旧版把迭代器包 `Mutex`，`next()` 内的解压+解码
    /// 被串行化（N 分区 work-stealing 退化为单线程解码，实测 29K 块 × 0.75ms
    /// ≈ 22s/查询）。`LazyChunkStream::next_chunk` 以 AtomicUsize 游标推进，
    /// 各分区并行解码同一只读 mmap——锁零持有，解码墙钟 ÷ 分区数。
    Streaming(Arc<crate::storage::pks_backend::pax_lazy_stream::LazyChunkStream>),
}

/// PKS 列直出数据源 plan（叶子节点，无 children）。
///
/// Clone 仅用于 filter pushdown 协议的节点替换（handle_child_pushdown_result
/// 克隆自身挂 dyn_filters）：ScanSource 两变体都是 Arc/Mutex 包裹的共享态，
/// 克隆后共享同一数据流——但注意 eager 源的 `Mutex<Option<Chunk>>` take 语义
/// 意味着克隆节点与原节点二选一执行（原节点被替换后不再执行，无副作用）。
#[derive(Clone)]
pub struct PksScanExec {
    pub(crate) source: ScanSource,
    /// 全字段集（含 hidden）；保留用于后续 schema 演进，当前仅 visible_fields 被消费。
    #[allow(dead_code)]
    pub(crate) fields: Vec<FieldDef>,
    pub(crate) visible_fields: Vec<FieldDef>,
    pub(crate) schema: SchemaRef,
    pub(crate) properties: Arc<PlanProperties>,
    /// plan38 C 案：下推谓词（物化前行级裁剪；FilterExec 保底）。空 = 无裁剪。
    pub(crate) predicates: Vec<crate::datafusion::arrow_conv::ScanPredicate>,
    /// plan39 S8：物理层下推的动态过滤表达式（HashJoin build 侧 min/max 区间）。
    ///
    /// 语义：初值 `lit(true)`（放行），HashJoin build 完成后 `update` 为真区间。
    /// 每 batch `evaluate` —— build 未完成时不过滤（正确性等价于没有此优化，
    /// probe 通常在 build 后才开始消费流），完成后按区间裁行。
    /// 这是 DataFusion `DynamicFilterPhysicalExpr` 的消费端接线：PksScanExec
    /// 持有 Arc 引用使 `is_used()=true`，join 侧才会真正计算并下推 bounds。
    pub(crate) dyn_filters: Vec<Arc<dyn datafusion::physical_expr::PhysicalExpr>>,
    /// P3（RLS lazy 通道）：归属白名单（`_pks_owner ∈ allowed` 才放行）。
    /// None = 无归属约束。chunk 层裁剪（转换前），hidden 列不进 Arrow schema。
    pub(crate) owner_allowed: Option<Vec<String>>,
    /// 二十五期：自适应出口攒批目标行数。0 = 关（默认）。provider 侧
    /// 判定（filters 含 Like → 65536）：like kernel 逐批 matcher 构建
    /// 固定成本在小批下每行摊 2~4×（Q13 Filter 237→26ms）；但高选择性
    /// 剪枝/直出型的 concat 拷贝税盖过批开销节省（Q12 +86%——二十四期
    /// 22 题 A/B 全量净输 14.6% 的教训），故只在 Like 谓词在场时开。
    /// PKS_BATCH_ROWS 环境变量显式值优先（手工 A/B 门保留）。
    pub(crate) batch_target: usize,
    /// C-2（2026-10-21）：JSONB/数组 包含谓词的倒排/ZoneMap 索引选择。
    /// 由 `scan_impl` 经 `build_inverted_index_selections` 识别后携带进本 plan
    /// （EXPLAIN 可见），完成审计 §七 C-2 "索引选择"接线。空 = 无包含谓词
    /// 被识别为可走倒排/ZoneMap。
    pub(crate) inverted_index_selections: Vec<crate::pks_provider::InvertedIndexSelection>,
    /// plan39 S12：扫描解码可观测性。S11 Q1 拆账暴露本算子 metrics 空白
    /// （75% 端到端靠减法推出）——`elapsed_compute`（解码+转换 CPU）+ 
    /// `output_rows`（物化行数）按分区累计，EXPLAIN ANALYZE 直读。
    pub(crate) metrics: ExecutionPlanMetricsSet,
    /// C-2 深化（2026-10-21）：GIN 倒排候选率仪表句柄。
    ///
    /// `PruningMetrics` 的原生语义 =「N total → M matched」，正是倒排
    /// 候选率：`pruned` = 被必要条件剪掉的行、`matched` = 进入下游的行。
    /// 挂在 plan 上而非全局计数器的原因：EXPLAIN ANALYZE 逐 plan 归因，
    /// 全局原子计数器会把并发/多 plan 的剪枝混在一起（zone_map 那种
    /// 全局计数只适合 bench，不能进 plan 归因）。
    ///
    /// `None` = 本plan 无 GIN 探测（不占指标行）。
    pub(crate) gin_prune: Option<datafusion::physical_plan::metrics::PruningMetrics>,
    /// C-2 深化：扫描前的存储层剪枝计数基线（(candidate, pruned)）。
    /// lazy 流消费期才发生剪枝，故差异在流尽时才结算。
    pub(crate) gin_prune_baseline: Option<(u64, u64)>,
}

impl PksScanExec {
    /// 构造：`chunks` 为空时仍保持 1 个空分区（0 行 batch 维持 schema）。
    pub fn new(chunks: Vec<ColumnarChunk>, fields: Vec<FieldDef>, schema: SchemaRef) -> Self {
        let visible_fields: Vec<FieldDef> = fields.iter().filter(|f| !f.hidden).cloned().collect();
        let partitions = chunks.len().max(1);
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(Arc::clone(&schema)),
            Partitioning::UnknownPartitioning(partitions),
            EmissionType::Final,
            Boundedness::Bounded,
        ));
        Self {
            source: ScanSource::Chunks(Arc::new(
                chunks
                    .into_iter()
                    .map(|c| Mutex::new(Some(c)))
                    .collect(),
            )),
            fields,
            visible_fields,
            schema,
            properties,
            predicates: Vec::new(),
            dyn_filters: Vec::new(),
            owner_allowed: None,
            batch_target: 0,
            inverted_index_selections: Vec::new(),
            metrics: ExecutionPlanMetricsSet::new(),
            gin_prune: None,
            gin_prune_baseline: None,
        }
    }

    /// plan37 无锁流式构造：chunk 由 `LazyChunkStream::next_chunk` 并行产出
    /// （游标原子推进，解码锁外并行）。
    ///
    /// plan36 §10.5 分区合并：分区数不再 = 块数——一 chunk 一分区曾让 30M 行
    /// 裂成 29297 个 ~1024 行微 task（DataFusion 每分区起微任务 + 微聚合，
    /// 调度税压倒扫描本体，Q1 对 DataFusion 地板 63x）。现分区封顶
    /// `MAX_PARTITIONS`，每分区循环取块直到流尽（原子游标保不重不漏），
    /// 每块仍是一个独立 RecordBatch，行数/块序语义不变。
    pub fn new_streaming(
        stream: Arc<crate::storage::pks_backend::pax_lazy_stream::LazyChunkStream>,
        fields: Vec<FieldDef>,
        schema: SchemaRef,
        predicates: Vec<crate::datafusion::arrow_conv::ScanPredicate>,
    ) -> Self {
        let visible_fields: Vec<FieldDef> = fields.iter().filter(|f| !f.hidden).cloned().collect();
        let partitions = stream.partitions().clamp(1, MAX_PARTITIONS);
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(Arc::clone(&schema)),
            Partitioning::UnknownPartitioning(partitions),
            EmissionType::Final,
            Boundedness::Bounded,
        ));
        Self {
            source: ScanSource::Streaming(stream),
            fields,
            visible_fields,
            schema,
            properties,
            predicates,
            dyn_filters: Vec::new(),
            owner_allowed: None,
            batch_target: 0,
            inverted_index_selections: Vec::new(),
            metrics: ExecutionPlanMetricsSet::new(),
            gin_prune: None,
            gin_prune_baseline: None,
        }
    }

    /// P3（RLS lazy 通道）：注入归属白名单——流式扫描逐 chunk 裁掉
    /// `_pks_owner` 不在白名单内的行（chunk 层有 hidden 列数据，裁剪在
    /// chunk→Arrow 转换前做，owner 列天然不暴露给 DataFusion）。
    /// None = 无归属约束（超管/off 档，原行为）。
    pub fn with_owner_allowed(mut self, allowed: Vec<String>) -> Self {
        self.owner_allowed = (!allowed.is_empty()).then_some(allowed);
        self
    }

    /// 二十五期：自适应攒批目标行数（provider 侧 Like 判定后注入）。
    pub fn with_batch_target(mut self, target: usize) -> Self {
        self.batch_target = target;
        self
    }

    /// C-2（2026-10-21）：携带 JSONB/数组 包含谓词的倒排/ZoneMap 索引选择
    /// （由 `scan_impl` 经 `build_inverted_index_selections` 识别后注入）。
    /// EXPLAIN 可见，完成审计 §七 C-2 "索引选择"接线。
    pub fn with_inverted_index_selections(
        mut self,
        selections: Vec<crate::pks_provider::InvertedIndexSelection>,
    ) -> Self {
        self.inverted_index_selections = selections;
        self
    }

    /// C-2 深化：挂 GIN 候选率指标（EXPLAIN ANALYZE 直读剪枝率）。
    ///
    /// provider 侧在识别出包含谓词（GinProbe 非空）时调用，传入**扫描前**
    /// 的存储层计数基线；eager 路径剪枝已在 `scan_columns_pruned_with_gin`
    /// 内完成 → 立即按差值回填；lazy 路径剪枝发生在流消费期 → 只存基线，
    /// 由 `flush_gin_prune` 在流尽时回填。
    pub fn with_gin_prune_baseline(mut self, baseline: (u64, u64)) -> Self {
        let m = MetricBuilder::new(&self.metrics).pruning_metrics("gin_candidate_pruning", 0);
        self.gin_prune = Some(m.clone());
        self.gin_prune_baseline = Some(baseline);
        self
    }

    /// C-2 深化：lazy 流尽时回填剪枝增量（add 语义，可多次调用累加——
    /// 但基线只在流尽时取一次故实际只调一次）。
    pub fn flush_gin_prune(&self, now: (u64, u64)) {
        let Some((bc, bp)) = self.gin_prune_baseline else {
            return;
        };
        if let Some(m) = &self.gin_prune {
            let pruned = now.1.saturating_sub(bp);
            let cand = now.0.saturating_sub(bc);
            m.add_pruned(pruned as usize);
            m.add_matched(cand.saturating_sub(pruned) as usize);
        }
    }

    /// C-2 深化：eager 路径立即回填（剪枝已完成于扫描调用内）。
    pub fn flush_gin_prune_now(&self) {
        self.flush_gin_prune(current_gin_prune_snapshot());
    }

    /// plan61 P0.3-③：声明输出按 PK 列升序（免 SortExec）。
    ///
    /// **前提由调用方保证**：chunk 序列全局按主键升序（块内 sorted +
    /// 块间不重叠——compaction / OPTIMIZE 后的布局）。声明进
    /// `EquivalenceProperties::add_orderings` 后，DataFusion 优化器对
    /// `ORDER BY <pk>` 的物理计划自动消掉 SortExec（enforce_distribution /
    /// enforce_sorting 阶段查排序等价类命中即跳过）。
    ///
    /// `pk_arrow_name` = PK 列在 Arrow schema 里的字段名（FieldDef.name 同源）。
    /// 列不在 schema（hidden/裁掉）时 no-op——宁可多排不可错序。
    pub fn with_pk_ordering(mut self, pk_arrow_name: &str) -> Self {
        let Ok(idx) = self.schema.index_of(pk_arrow_name) else {
            return self;
        };
        let sort_expr = datafusion::physical_expr::PhysicalSortExpr {
            expr: std::sync::Arc::new(
                datafusion::physical_expr::expressions::Column::new(pk_arrow_name, idx),
            ),
            options: datafusion::arrow::compute::SortOptions {
                descending: false,
                nulls_first: false,
            },
        };
        // properties 独占（构造点刚建、无克隆共享）——新建带序等价类的
        // properties 整替，绕开 PlanProperties 字段私有性。
        let mut eq = EquivalenceProperties::new(Arc::clone(&self.schema));
        eq.add_orderings([std::iter::once(sort_expr)]);
        self.properties = Arc::new(PlanProperties::new(
            eq,
            self.properties.partitioning.clone(),
            self.properties.emission_type,
            self.properties.boundedness,
        ));
        self
    }

    /// 分区数（两种源统一口径）
    pub(crate) fn partition_count(&self) -> usize {
        match &self.source {
            ScanSource::Chunks(v) => v.len().max(1),
            ScanSource::Streaming(_) => match self.properties.partitioning {
                Partitioning::UnknownPartitioning(n) => n.max(1),
                Partitioning::Hash(_, n) => n.max(1),
                Partitioning::RoundRobinBatch(n) => n.max(1),
                // DF55 新增（#22207 range join 分区）：PksScanExec 不产生 Range
                // 分区——properties 构造点只写 Unknown/Hash，此处防御性取 1。
                Partitioning::Range(_) => 1,
            },
        }
    }

    /// plan39 S8：动态过滤应用到 batch。空 filters 直通（零开销）；
    /// build 未完成时表达式求值为全 true（直通等价）；完成后按区间裁行。
    /// 求值失败保守放行（FilterExec 权威兜底，多扫不算错）。
    pub(crate) fn apply_dyn_filters(
        filters: &[Arc<dyn datafusion::physical_expr::PhysicalExpr>],
        batch: RecordBatch,
    ) -> RecordBatch {
        if filters.is_empty() || batch.num_rows() == 0 {
            return batch;
        }
        // S13 探针 v2：每次 evaluate 都检查 current()——dump 第一个非
        // Literal(true) 的真实表达式（membership/bounds 抵达实证）。v1 的
        // static 一次性 dump 恰逢 update 前首批，探针本身有时序缺陷。
        static S13_REAL_SEEN: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if std::env::var("PKS_S8_DEBUG").is_ok()
            && !S13_REAL_SEEN.swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            for f in filters.iter() {
                if let Some(df) = f
                    .downcast_ref::<
                        datafusion::physical_plan::expressions::DynamicFilterPhysicalExpr,
                    >()
                {
                    let cur = df.current();
                    let desc = cur
                        .as_ref()
                        .map(|e| format!("{:?}", e))
                        .unwrap_or_else(|e| format!("<err {e}>"));
                    let is_placeholder =
                        desc.contains("Boolean(true)");
                    if !is_placeholder {
                        // P2x：S13 诊断探针转 tracing::debug（原 eprintln 直刷 stderr）
                        tracing::debug!(filter = %desc, "S13: real (non-placeholder) dynamic filter arrived");
                    } else {
                        // 占位：不置位 S13_REAL_SEEN，继续等下一次
                        S13_REAL_SEEN.store(false, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            }
        }
        let mut combined: Option<datafusion::arrow::array::BooleanArray> = None;
        for f in filters {
            let Ok(col) = f.evaluate(&batch) else {
                return batch; // 保守放行
            };
            let Ok(pred) = col.into_array(batch.num_rows()) else {
                return batch;
            };
            let Some(bools) = pred
                .as_any()
                .downcast_ref::<datafusion::arrow::array::BooleanArray>()
            else {
                return batch;
            };
            combined = Some(match combined {
                None => bools.clone(),
                Some(prev) => {
                    // 多 filter 合取（AND）
                    prev.iter()
                        .zip(bools.iter())
                        .map(|(a, b)| match (a, b) {
                            (Some(a), Some(b)) => Some(a && b),
                            _ => None,
                        })
                        .collect()
                }
            });
        }
        match combined {
            Some(m) => datafusion::arrow::compute::filter_record_batch(&batch, &m)
                .unwrap_or(batch),
            None => batch,
        }
    }
}

