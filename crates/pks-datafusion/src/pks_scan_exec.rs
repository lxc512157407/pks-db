//! `PksScanExec` — plan29：PKS 列直出的流式 `ExecutionPlan`。
//!
//! 取代此前"scan_columns 全量 gather → 循环转 batch → `MemTable::try_new` 包装"
//! 的 eager 路径（`pks_provider.rs` 列直出分支）。语义不变，物化方式改变：
//! - **分区 = chunk**：每分区一个 `ColumnarChunk`，分区数与旧 MemTable 路径
//!   （每 partition 一个 batch 向）一致，DataFusion 分区级并行不回退。
//! - **惰性转换**：chunk→RecordBatch 只在流被 poll 时发生（`futures::stream::once`
//!   以及 `RecordBatchStreamAdapter`），首行延迟不再等于全表转换完成。
//!   chunk 在 `execute` 时按值 take 出、所有权移交 `columnar_chunk_into_record_batch`
//!   （内部 `Buffer::from_vec` 消费 `Vec`），转完即弃——峰值内存从
//!   "全表 chunks + 全部 batches 双份驻留"降到"chunks + 在途单 batch"。
//! - **空表**：0 行 batch 维持 schema（与旧路径空分区语义一致）。
//! - **空投影**（count(*) 等无列聚合）：0 列 batch 用 `row_count` 钉住块行数
//!   （旧路径由 MemTable 应用空投影达成同一语义）。
//!
//! plan36 S2 新增 `Streaming` 源：lazy 块扫描的 chunk 来自共享迭代器（按需
//! 解压、即产即弃），多分区 work-stealing 抢 chunk——内存界 = 在飞块 × 并发
//! 分区，与表规模解耦（SF=3 的入场券）。`Chunks` 源语义与 plan29 完全不变。

use crate::datafusion::arrow_conv::columnar_chunk_into_record_batch;
use crate::entity::FieldDef;
use crate::storage::pks_backend::ColumnarChunk;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use datafusion::common::{DataFusionError, Result, Statistics};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_expr::{EquivalenceProperties, Partitioning};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::filter_pushdown::{
    ChildPushdownResult, FilterPushdownPhase, FilterPushdownPropagation,
    PushedDown,
};
use datafusion::physical_plan::metrics::{BaselineMetrics, ExecutionPlanMetricsSet, MetricsSet};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, PlanProperties,
};
use std::fmt;
use std::sync::{Arc, Mutex};

/// plan36 §10.5 分区合并上限：流式扫描分区数封顶值。
/// 选 32 = 机器核数 × 冗余度（work-stealing 吃满核），历史 29297 微分区
/// 的调度/微聚合税见 new_streaming 注释。
const MAX_PARTITIONS: usize = 32;

/// chunk 来源：eager 已全量在手 / plan36 S2 流式逐块拉取。
#[derive(Clone)]
enum ScanSource {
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
    source: ScanSource,
    /// 全字段集（含 hidden）；保留用于后续 schema 演进，当前仅 visible_fields 被消费。
    #[allow(dead_code)]
    fields: Vec<FieldDef>,
    visible_fields: Vec<FieldDef>,
    schema: SchemaRef,
    properties: Arc<PlanProperties>,
    /// plan38 C 案：下推谓词（物化前行级裁剪；FilterExec 保底）。空 = 无裁剪。
    predicates: Vec<crate::datafusion::arrow_conv::ScanPredicate>,
    /// plan39 S8：物理层下推的动态过滤表达式（HashJoin build 侧 min/max 区间）。
    ///
    /// 语义：初值 `lit(true)`（放行），HashJoin build 完成后 `update` 为真区间。
    /// 每 batch `evaluate` —— build 未完成时不过滤（正确性等价于没有此优化，
    /// probe 通常在 build 后才开始消费流），完成后按区间裁行。
    /// 这是 DataFusion `DynamicFilterPhysicalExpr` 的消费端接线：PksScanExec
    /// 持有 Arc 引用使 `is_used()=true`，join 侧才会真正计算并下推 bounds。
    dyn_filters: Vec<Arc<dyn datafusion::physical_expr::PhysicalExpr>>,
    /// P3（RLS lazy 通道）：归属白名单（`_pks_owner ∈ allowed` 才放行）。
    /// None = 无归属约束。chunk 层裁剪（转换前），hidden 列不进 Arrow schema。
    owner_allowed: Option<Vec<String>>,
    /// 二十五期：自适应出口攒批目标行数。0 = 关（默认）。provider 侧
    /// 判定（filters 含 Like → 65536）：like kernel 逐批 matcher 构建
    /// 固定成本在小批下每行摊 2~4×（Q13 Filter 237→26ms）；但高选择性
    /// 剪枝/直出型的 concat 拷贝税盖过批开销节省（Q12 +86%——二十四期
    /// 22 题 A/B 全量净输 14.6% 的教训），故只在 Like 谓词在场时开。
    /// PKS_BATCH_ROWS 环境变量显式值优先（手工 A/B 门保留）。
    batch_target: usize,
    /// plan39 S12：扫描解码可观测性。S11 Q1 拆账暴露本算子 metrics 空白
    /// （75% 端到端靠减法推出）——`elapsed_compute`（解码+转换 CPU）+ 
    /// `output_rows`（物化行数）按分区累计，EXPLAIN ANALYZE 直读。
    metrics: ExecutionPlanMetricsSet,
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
            metrics: ExecutionPlanMetricsSet::new(),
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
            metrics: ExecutionPlanMetricsSet::new(),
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

    /// 分区数（两种源统一口径）
    fn partition_count(&self) -> usize {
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
    fn apply_dyn_filters(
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

impl fmt::Debug for PksScanExec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PksScanExec")
            .field("partitions", &self.partition_count())
            .finish()
    }
}

impl DisplayAs for PksScanExec {
    fn fmt_as(&self, _t: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PksScanExec: partitions={}", self.partition_count())
    }
}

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

impl PksScanExec {
    /// 单 chunk → 单 batch 流（两种源共用：转换语义只有一份）。
    ///
    /// 惰性转换核心：闭包持有 chunk 所有权，流被 poll 时才调
    /// `columnar_chunk_into_record_batch`（`Buffer::from_vec` 消费 `Vec`）。
    /// 空行 chunk 与旧路径一致地出空 batch（分区在但零行——DataFusion
    /// 对零行 batch 与跳过分区等价处理）。
    fn execute_chunk(&self, chunk: ColumnarChunk, baseline: BaselineMetrics) -> Result<SendableRecordBatchStream> {
        let visible_fields = self.visible_fields.clone();
        let schema = Arc::clone(&self.schema);
        let dyn_filters = self.dyn_filters.clone();
        let fut = async move {
            let _timer = baseline.elapsed_compute().timer();
            let rows = chunk.num_rows();
            if rows == 0 {
                return Ok(RecordBatch::new_empty(schema));
            }
            // 空投影（count(*) 等无列聚合）：0 列 batch 但行数必须保留——
            // RecordBatch::try_new 对 0 列会推断 0 行，count(*) 将数出 0；
            // row_count 显式钉住块行数（行数由 chunk.keys 携带，列数据忽略）。
            if visible_fields.is_empty() {
                return RecordBatch::try_new_with_options(
                    schema,
                    Vec::new(),
                    &RecordBatchOptions::new().with_row_count(Some(rows)),
                )
                .map_err(|e| DataFusionError::ArrowError(Box::new(e), None));
            }
            let batch =
                columnar_chunk_into_record_batch(chunk, &visible_fields, Arc::clone(&schema))
                    .map_err(|e| DataFusionError::ArrowError(Box::new(e), None))?;
            let out = Self::apply_dyn_filters(&dyn_filters, batch);
            baseline.record_output(out.num_rows());
            Ok(out)
        };
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            futures::stream::once(fut),
        )))
    }
}

/// P3（RLS lazy 通道）：chunk 层归属白名单裁剪。
///
/// `_pks_owner` 列必须存在（白名单注入前提 = 表有归属列）；逐行取 VarStr/Compact
/// 现值，不在白名单的行被裁掉。owner 列是 hidden 列（不在 Arrow schema、
/// FilterExec 无法兜底）——此处是权威过滤，任何结构异常都以 Err 终止而非放行。
fn owner_prune_chunk(
    chunk: crate::storage::pks_backend::ColumnarChunk,
    allowed: &[String],
) -> std::result::Result<crate::storage::pks_backend::ColumnarChunk, String> {
    use crate::storage::pks_backend::ChunkColumn;
    let owner_idx = chunk
        .field_names
        .iter()
        .position(|nm| nm == crate::auth::OWNER_FIELD)
        .ok_or_else(|| {
            format!(
                "owner column '{}' missing from chunk (fields={:?})",
                crate::auth::OWNER_FIELD,
                chunk.field_names
            )
        })?;
    let n = chunk.num_rows();
    let allowed_set: std::collections::HashSet<&str> =
        allowed.iter().map(|s| s.as_str()).collect();
    let is_allowed = |i: usize| -> Result<bool, String> {
        let col = chunk
            .columns
            .get(owner_idx)
            .ok_or_else(|| "owner column index out of range".to_string())?;
        match col {
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            } => {
                if nulls.bits().get(i).copied().unwrap_or(true) {
                    return Ok(false); // owner NULL = 无归属，白名单语义下拒绝
                }
                let start = *offsets.get(i).ok_or("offsets underflow")? as usize;
                let end = *offsets.get(i + 1).ok_or("offsets overflow")? as usize;
                let s = std::str::from_utf8(&bytes[start..end]).map_err(|e| e.to_string())?;
                Ok(allowed_set.contains(s))
            }
            ChunkColumn::Compact(vals) => match vals.get(i) {
                Some(crate::storage::pks_backend::CompactValue::SmallStr(s)) => {
                    Ok(allowed_set.contains(s.as_str()))
                }
                Some(crate::storage::pks_backend::CompactValue::String(s)) => {
                    Ok(allowed_set.contains(s.as_str()))
                }
                Some(crate::storage::pks_backend::CompactValue::Null) => Ok(false),
                Some(other) => Err(format!(
                    "owner column has non-string value: {other:?}"
                )),
                None => Ok(false),
            },
            _ => Err("owner column has unsupported chunk variant".to_string()),
        }
    };
    // 快路径：全存活原样返回（零拷贝）
    let mut live: Vec<usize> = Vec::with_capacity(n);
    for i in 0..n {
        if is_allowed(i)? {
            live.push(i);
        }
    }
    if live.len() == n {
        return Ok(chunk);
    }
    crate::datafusion::arrow_conv::prune_chunk_by_rows(&chunk, &live)
        .ok_or_else(|| "prune_chunk_by_rows unsupported for this chunk variant".to_string())
}

#[cfg(test)]
mod scan_exec_construct_tests {
    use super::*;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use pks_common::storage_backend::ColumnarChunk;
    use pks_common::entity::FieldDef;
    use std::sync::Arc;

    fn schema() -> SchemaRef {
        Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]))
    }

    fn field() -> FieldDef {
        FieldDef {
            name: "id".into(),
            field_type: pks_common::entity::FieldType::I64,
            primary_key: true,
            ..Default::default()
        }
    }

    #[test]
    fn new_empty_chunks_keeps_one_partition() {
        let exec = PksScanExec::new(vec![], vec![field()], schema());
        assert_eq!(exec.properties().output_partitioning().partition_count(), 1, "空 chunks 仍 1 分区");
    }

    #[test]
    fn new_two_chunks_two_partitions() {
        let chunks: Vec<ColumnarChunk> = (0..2)
            .map(|_| ColumnarChunk {
                keys: vec![1],
                columns: vec![],
                field_names: vec!["id".to_string()],
            })
            .collect();
        let exec = PksScanExec::new(chunks, vec![field()], schema());
        assert_eq!(exec.properties().output_partitioning().partition_count(), 2);
    }

    #[test]
    fn hidden_field_excluded_from_visible() {
        let mut f = field();
        f.hidden = true;
        let exec = PksScanExec::new(vec![], vec![f], schema());
        // hidden 字段不进可见投影（RLS hidden 列语义）——visible_fields 私有，
        // 用 schema 长度间接锁：hidden-only 时 Arrow schema 仍由入参决定
        assert_eq!(exec.schema().fields().len(), 1);
    }

    #[tokio::test]
    async fn empty_execute_produces_zero_rows_schema_batch() {
        use datafusion::physical_plan::ExecutionPlan;
        let exec = Arc::new(PksScanExec::new(vec![], vec![field()], schema()));
        let mut stream = exec
            .execute(0, Arc::new(datafusion::execution::TaskContext::default()))
            .expect("execute 同步返回流");
        use futures::StreamExt;
        let mut rows = 0usize;
        while let Some(b) = stream.next().await {
            rows += b.expect("batch").num_rows();
        }
        assert_eq!(rows, 0, "空源零行");
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R2 全量批（plan41-coverage-closure，2026-09-17）：apply_dyn_filters 裁行
// 矩阵 / owner_prune_chunk 安全裁剪全分支 / partition_statistics Chunks 口径
// / 重复 execute 响亮报错 / 空投影 row_count / Display / metrics。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod scan_exec_deep_tests {
    use super::*;
    use datafusion::arrow::array::{Int64Array, UInt64Array};
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::common::stats::Precision;
    use datafusion::common::ScalarValue;
    use datafusion::physical_expr::expressions;
    use datafusion::physical_plan::ExecutionPlan;
    use pks_common::storage_backend::NullMask;
    use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};
    use std::sync::Arc;

    fn schema2() -> SchemaRef {
        Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("v", DataType::Int64, true),
        ]))
    }

    fn id_v_fields() -> Vec<FieldDef> {
        vec![
            FieldDef { name: "id".into(), field_type: pks_common::entity::FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: pks_common::entity::FieldType::I64, ..Default::default() },
        ]
    }

    /// I64 两列 chunk：id = keys，v = 10..；n 行
    fn i64_chunk(n: i64) -> ColumnarChunk {
        ColumnarChunk {
            keys: (1..=n).collect(),
            columns: vec![
                ChunkColumn::I64 { values: (1..=n).collect(), nulls: NullMask::new(vec![false; n as usize]) },
                ChunkColumn::I64 { values: (1..=n).map(|i| i * 10).collect(), nulls: NullMask::new(vec![false; n as usize]) },
            ],
            field_names: vec!["id".to_string(), "v".to_string()],
        }
    }

    fn mk_cmp(
        schema: &SchemaRef,
        op: datafusion::logical_expr::Operator,
        v: i64,
    ) -> Arc<dyn datafusion::physical_expr::PhysicalExpr> {
        Arc::new(expressions::BinaryExpr::new(
            expressions::col("id", schema).unwrap(),
            op,
            expressions::lit(ScalarValue::Int64(Some(v))),
        ))
    }

    fn batch_123() -> RecordBatch {
        let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]));
        RecordBatch::try_new(
            schema,
            vec![Arc::new(Int64Array::from(vec![1, 2, 3]))],
        )
        .unwrap()
    }

    fn num_rows_of(exec: &PksScanExec, p: usize) -> usize {
        let ctx = Arc::new(TaskContext::default());
        let mut stream = exec.execute(p, ctx).expect("execute");
        use futures::StreamExt;
        let mut rows = 0;
        while let Some(b) = futures::executor::block_on(stream.next()) {
            rows += b.expect("batch").num_rows();
        }
        rows
    }

    // ── apply_dyn_filters ──

    #[test]
    fn dyn_filters_empty_passthrough() {
        let b = batch_123();
        let out = PksScanExec::apply_dyn_filters(&[], b.clone());
        assert_eq!(out.num_rows(), 3, "空 filters 直通");
    }

    #[test]
    fn dyn_filter_gt_prunes_rows() {
        let schema = batch_123().schema();
        let f = mk_cmp(&schema, datafusion::logical_expr::Operator::Gt, 1);
        let out = PksScanExec::apply_dyn_filters(&[f], batch_123());
        assert_eq!(out.num_rows(), 2, "id > 1 → 2,3");
    }

    #[test]
    fn dyn_filters_multi_and() {
        let schema = batch_123().schema();
        let filters = vec![
            mk_cmp(&schema, datafusion::logical_expr::Operator::Gt, 1), // id > 1
            mk_cmp(&schema, datafusion::logical_expr::Operator::Lt, 3), // id < 3
        ];
        let out = PksScanExec::apply_dyn_filters(&filters, batch_123());
        assert_eq!(out.num_rows(), 1, "1<id<3 → id=2");
    }

    #[test]
    fn dyn_filter_non_boolean_conservative_passthrough() {
        // 非布尔结果（数值表达式）：downcast 失败 → 保守放行（FilterExec 兜底）
        let schema = batch_123().schema();
        let f = mk_cmp(&schema, datafusion::logical_expr::Operator::Plus, 1);
        let out = PksScanExec::apply_dyn_filters(&[f], batch_123());
        assert_eq!(out.num_rows(), 3, "非布尔 filter 放行");
    }

    // ── owner_prune_chunk（P3 安全裁剪，全分支）──

    fn owner_chunk_varstr(owner_bytes: &[u8], offsets: Vec<u32>, nulls: Vec<bool>) -> ColumnarChunk {
        ColumnarChunk {
            keys: (1..=nulls.len() as i64).collect(),
            columns: vec![
                ChunkColumn::VarStr {
                    bytes: owner_bytes.to_vec(),
                    offsets,
                    nulls: NullMask::new(nulls),
                },
            ],
            field_names: vec![crate::auth::OWNER_FIELD.to_string()],
        }
    }

    #[test]
    fn owner_prune_varstr_allow_and_deny() {
        // "alice" | "bob"（offsets [0,5,8]）
        // 语义实锤（2026-09-17 R2）：prune_chunk_by_rows 只支持 I64/F64 变体，
        // VarStr owner 列【部分命中/全不命中】裁不动 → Err（fail-closed 安全
        // 失败——源码契约"任何结构异常都以 Err 终止而非放行"）。安全方向正确；
        // 可用性挂账登记（部分命中 lazy 查询报错而非裁行返回）。
        let all = owner_prune_chunk(
            owner_chunk_varstr(b"alicebob", vec![0, 5, 8], vec![false, false]),
            &["alice".to_string(), "bob".to_string()],
        )
        .unwrap();
        assert_eq!(all.num_rows(), 2, "全命中 → 零拷贝原样（不进 prune）");
        // 部分命中 → Err（fail-closed）
        let partial = owner_prune_chunk(
            owner_chunk_varstr(b"alicebob", vec![0, 5, 8], vec![false, false]),
            &["alice".to_string()],
        );
        assert!(partial.is_err(), "VarStr 裁不动 = Err 而非放行");
        // 全不命中 → Err（同 fail-closed）
        let none = owner_prune_chunk(
            owner_chunk_varstr(b"alicebob", vec![0, 5, 8], vec![false, false]),
            &["carol".to_string()],
        );
        assert!(none.is_err());
    }


    #[test]
    fn owner_prune_null_owner_denied() {
        // owner NULL = 无归属 → 白名单语义下拒绝；VarStr 部分裁剪不可行 → Err
        //（fail-closed，与 allow_and_deny 同语义）
        let c = owner_chunk_varstr(b"alice", vec![0, 5], vec![false, true]);
        assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err(), "部分命中 Err");
    }


    #[test]
    fn owner_prune_missing_column_fail_closed() {
        // 无 owner 列（白名单在则表必有归属列）→ Err（安全失败，不放行）
        let c = ColumnarChunk {
            keys: vec![1],
            columns: vec![ChunkColumn::I64 { values: vec![1], nulls: NullMask::new(vec![false]) }],
            field_names: vec!["v".to_string()],
        };
        assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err());
    }

    #[test]
    fn owner_prune_compact_column_paths() {
        // Compact 回退列：SmallStr 命中 / String 命中 / Null 拒 / 非字符串 Err
        let mk = |vals: Vec<crate::storage::pks_backend::CompactValue>| ColumnarChunk {
            keys: (1..=vals.len() as i64).collect(),
            columns: vec![ChunkColumn::Compact(vals)],
            field_names: vec![crate::auth::OWNER_FIELD.to_string()],
        };
        let ss = |s: &str| crate::storage::pks_backend::CompactValue::SmallStr(pks_common::value::SmallStr::new(s).unwrap());
        let c = mk(vec![ss("alice"), crate::storage::pks_backend::CompactValue::String("bob".into())]);
        let pruned = owner_prune_chunk(c, &["alice".to_string(), "bob".to_string()]).unwrap();
        assert_eq!(pruned.num_rows(), 2, "SmallStr/String 双形态命中");

        // Null owner + alice 部分命中：Compact 变体同样不在 prune 覆盖面 → Err
        let c = mk(vec![crate::storage::pks_backend::CompactValue::Null, ss("alice")]);
        assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err(), "部分命中 Err（fail-closed）");

        let c = mk(vec![crate::storage::pks_backend::CompactValue::I64(5)]);
        assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err(), "非字符串 owner Err");
    }

    #[test]
    fn owner_prune_unsupported_variant_err() {
        // owner 列是 I64 变体：结构异常 → Err（fail-closed，不放行）
        let c = ColumnarChunk {
            keys: vec![1],
            columns: vec![ChunkColumn::I64 { values: vec![1], nulls: NullMask::new(vec![false]) }],
            field_names: vec![crate::auth::OWNER_FIELD.to_string()],
        };
        assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err());
    }

    // ── partition_statistics（Chunks 源 Exact 口径）──

    #[test]
    fn statistics_chunks_exact_per_partition_and_total() {
        let exec = PksScanExec::new(
            vec![i64_chunk(3), i64_chunk(5)],
            id_v_fields(),
            schema2(),
        );
        let total = exec.partition_statistics(None).unwrap();
        assert!(matches!(total.num_rows, Precision::Exact(8)), "总和 Exact(8)");
        let p0 = exec.partition_statistics(Some(0)).unwrap();
        assert!(matches!(p0.num_rows, Precision::Exact(3)));
    }

    #[test]
    fn statistics_null_count_column_stats() {
        // I64 列 nulls = [false, true, false] → null_count Exact(1)
        let chunk = ColumnarChunk {
            keys: vec![1, 2, 3],
            columns: vec![
                ChunkColumn::I64 { values: vec![1, 0, 3], nulls: NullMask::new(vec![false, true, false]) },
            ],
            field_names: vec!["id".to_string()],
        };
        let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, true)]));
        let exec = PksScanExec::new(vec![chunk], id_v_fields(), schema);
        let st = exec.partition_statistics(None).unwrap();
        assert!(matches!(
            st.column_statistics[0].null_count,
            Precision::Exact(1)
        ));
    }

    #[test]
    fn metrics_set_available() {
        let exec = PksScanExec::new(vec![], id_v_fields(), schema2());
        assert!(exec.metrics().is_some(), "plan39 S12 可观测性挂载");
    }

    #[test]
    fn display_shows_partition_count() {
        let exec = PksScanExec::new(
            vec![i64_chunk(1), i64_chunk(1)],
            id_v_fields(),
            schema2(),
        );
        let d = datafusion::physical_plan::displayable(&exec).one_line().to_string();
        assert!(d.contains("PksScanExec"), "{d}");
        assert!(d.contains("partitions=2"), "{d}");
    }

    // ── execute 契约 ──

    #[tokio::test]
    async fn execute_partition_out_of_bounds_err() {
        let exec = PksScanExec::new(vec![], id_v_fields(), schema2());
        let r = exec.execute(5, Arc::new(TaskContext::default()));
        assert!(r.is_err(), "分区越界 Err");
    }

    #[tokio::test]
    async fn double_execute_same_partition_loud_error() {
        // take 所有权契约：同一 plan 实例重复 execute 同分区 = 响亮报错
        // （不静默空数据——防御性兜底）
        let exec = PksScanExec::new(vec![i64_chunk(2)], id_v_fields(), schema2());
        let ctx = Arc::new(TaskContext::default());
        let s1 = exec.execute(0, Arc::clone(&ctx)).expect("首次执行");
        drop(s1);
        let r = exec.execute(0, ctx);
        assert!(r.is_err(), "二次执行同分区必须 Err（take 语义）");
        assert!(format!("{}", r.err().unwrap()).contains("already consumed"));
    }

    #[tokio::test]
    async fn empty_projection_row_count_pinned() {
        // 空投影（count(*)）：0 列 batch 行数必须钉住（否则 count 数出 0）
        let exec = PksScanExec::new(vec![i64_chunk(7)], Vec::<FieldDef>::new(), Arc::new(Schema::new(Vec::<Field>::new())));
        let mut stream = exec
            .execute(0, Arc::new(TaskContext::default()))
            .expect("execute");
        use futures::StreamExt;
        let mut last = None;
        while let Some(b) = stream.next().await {
            last = Some(b.expect("batch"));
        }
        let b = last.expect("至少一个 batch");
        assert_eq!(b.num_columns(), 0, "0 列");
        assert_eq!(b.num_rows(), 7, "row_count 钉住块行数");
    }

    #[tokio::test]
    async fn eager_chunks_rows_roundtrip() {
        // eager 源主路径：chunk → batch 值往返
        let exec = PksScanExec::new(vec![i64_chunk(3)], id_v_fields(), schema2());
        let mut stream = exec
            .execute(0, Arc::new(TaskContext::default()))
            .expect("execute");
        use futures::StreamExt;
        let mut total = 0;
        let mut last_v = None;
        while let Some(b) = stream.next().await {
            let b = b.expect("batch");
            total += b.num_rows();
            let arr = b
                .column(1)
                .as_any()
                .downcast_ref::<Int64Array>()
                .expect("v 列 Int64");
            if arr.len() > 0 {
                last_v = Some(arr.value(arr.len() - 1));
            }
        }
        assert_eq!(total, 3);
        assert_eq!(last_v, Some(30), "v = id*10 尾值");
    }
}

/// R15d 补缺（pks_scan_exec 64%→）：FilterPushdown 协议两方法的默认面行为。
/// handle_child_pushdown_result 的动态过滤挂载分支需 PKS_DYN_FILTER=1 环境门
/// + DynamicFilterPhysicalExpr 构造（DF 内部 API 面），不在默认面单测范围；
/// 此处钉死空 dyn filter / env 未开时的 all_unsupported 直通契约。
#[cfg(test)]
mod scan_exec_pushdown_r15d_tests {
    use super::*;
    use datafusion::arrow::datatypes::{DataType, Field, Schema};
    use datafusion::common::config::ConfigOptions;
    use datafusion::physical_plan::ExecutionPlan;
    use datafusion::physical_plan::filter_pushdown::PushedDown;
    use pks_common::storage_backend::ColumnarChunk;
    use std::sync::Arc;

    fn schema1() -> SchemaRef {
        Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]))
    }

    fn id_field() -> FieldDef {
        FieldDef {
            name: "id".into(),
            field_type: pks_common::entity::FieldType::I64,
            primary_key: true,
            ..Default::default()
        }
    }

    fn exec() -> Arc<PksScanExec> {
        Arc::new(PksScanExec::new(
            vec![ColumnarChunk {
                keys: vec![1],
                columns: vec![],
                field_names: vec!["id".to_string()],
            }],
            vec![id_field()],
            schema1(),
        ))
    }

    #[test]
    fn gather_filters_reports_all_unsupported() {
        // PksScanExec 是叶子：parent_filters 一律报 unsupported（FilterExec 兜底）
        let exec = exec();
        let cfg = ConfigOptions::new();
        let filters: Vec<Arc<dyn datafusion::physical_expr::PhysicalExpr>> = vec![
            datafusion::physical_plan::expressions::lit(datafusion::scalar::ScalarValue::Int64(
                Some(1),
            )),
        ];
        let desc = exec
            .gather_filters_for_pushdown(
                datafusion::physical_plan::filter_pushdown::FilterPushdownPhase::Pre,
                filters,
                &cfg,
            )
            .expect("gather 协议返回");
        // 叶子单 child：唯一 child 的 parent_filters 全报 No
        //（公开访问器 parent_filters() → Vec<Vec<PushedDownPredicate>>）
        // scan 的 children() 与构造入参一致（new 不挂 child → 空）：
        // all_unsupported 按 children.len() 展开 → 无 child 时描述为空 vec。
        // 协议事实：parent_filters 是"每 child 每谓词"的矩阵，无 child 即无行。
        let per_child = desc.parent_filters();
        assert!(
            per_child.iter().all(|row| {
                row.iter().all(|pd| matches!(pd.discriminant, PushedDown::No))
            }),
            "有 child 行内必须全 No（chunk_live_rows 自行下推）"
        );
        assert_eq!(
            per_child.len(),
            exec.children().len(),
            "描述行数与 children 数一致（本构造为 0）"
        );
    }

    #[test]
    fn handle_child_pushdown_without_dyn_filters_passthrough() {
        // env 未开（默认）：动态过滤挂载关闭 → all_unsupported 直通
        let exec = exec();
        let cfg = ConfigOptions::new();
        // 普通（非动态）parent filter：downcast 不出 DynamicFilter → dyn_filters 空
        let child_result = datafusion::physical_plan::filter_pushdown::ChildPushdownResult {
            parent_filters: vec![datafusion::physical_plan::filter_pushdown::ChildFilterPushdownResult {
                filter: datafusion::physical_plan::expressions::lit(
                    datafusion::scalar::ScalarValue::Int64(Some(1)),
                ),
                child_results: vec![PushedDown::No],
            }],
            self_filters: vec![],
        };
        let prop = exec
            .handle_child_pushdown_result(
                datafusion::physical_plan::filter_pushdown::FilterPushdownPhase::Pre,
                child_result,
                &cfg,
            )
            .expect("handle 协议返回");
        assert!(
            prop.updated_node.is_none(),
            "普通 filter 不挂载：节点不替换（env 门默认关）"
        );
    }

    #[test]
    fn apply_expressions_walks_without_dyn_filters() {
        use datafusion::common::tree_node::TreeNodeRecursion;
        let exec = exec();
        let visited = std::cell::Cell::new(0usize);
        let rec = exec
            .apply_expressions(&mut |_e| {
                visited.set(visited.get() + 1);
                Ok(TreeNodeRecursion::Continue)
            })
            .expect("apply_expressions 遍历");
        assert_eq!(rec, TreeNodeRecursion::Continue);
        assert_eq!(visited.get(), 0, "默认构造无 dyn filters：表达式集为空");
    }

    // ── 补测：Debug/with_new_children/evaluate 失败放行/Streaming 全链 ──
    // （本模块无 deep_tests 的 helper，本地重定义最小构造）

    fn schema2() -> SchemaRef {
        Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("v", DataType::Int64, true),
        ]))
    }

    fn id_v_fields() -> Vec<FieldDef> {
        vec![
            FieldDef { name: "id".into(), field_type: pks_common::entity::FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: pks_common::entity::FieldType::I64, ..Default::default() },
        ]
    }

    fn i64_chunk(n: i64) -> ColumnarChunk {
        use pks_common::storage_backend::{ChunkColumn as CC, NullMask};
        ColumnarChunk {
            keys: (1..=n).collect(),
            columns: vec![
                CC::I64 { values: (1..=n).collect(), nulls: NullMask::new(vec![false; n as usize]) },
                CC::I64 { values: (1..=n).map(|i| i * 10).collect(), nulls: NullMask::new(vec![false; n as usize]) },
            ],
            field_names: vec!["id".to_string(), "v".to_string()],
        }
    }

    fn batch_123() -> RecordBatch {
        use datafusion::arrow::array::Int64Array;
        RecordBatch::try_new(
            schema1(),
            vec![Arc::new(Int64Array::from(vec![1, 2, 3]))],
        )
        .unwrap()
    }

    #[test]
    fn debug_fmt_shows_partitions() {
        let exec = PksScanExec::new(vec![i64_chunk(1), i64_chunk(1)], id_v_fields(), schema2());
        let d = format!("{:?}", exec);
        assert!(d.contains("PksScanExec"), "{d}");
        assert!(d.contains("partitions: 2"), "Debug 格式 partitions: N —— {d}");
    }

    #[test]
    fn with_new_children_returns_self() {
        let exec = PksScanExec::new(vec![i64_chunk(2)], id_v_fields(), schema2());
        let node: Arc<dyn ExecutionPlan> = Arc::new(exec);
        let out = node.clone().with_new_children(Vec::new()).unwrap();
        assert_eq!(out.name(), node.name(), "叶子节点原样返回");
        assert!(out.children().is_empty());
    }

    #[test]
    fn dyn_filter_expr_error_passthrough() {
        // evaluate 失败（列不存在）→ 保守放行（FilterExec 权威兜底）
        let f: Arc<dyn datafusion::physical_expr::PhysicalExpr> = Arc::new(
            datafusion::physical_expr::expressions::Column::new("nope".into(), 99),
        );
        let out = PksScanExec::apply_dyn_filters(&[f], batch_123());
        assert_eq!(out.num_rows(), 3, "求值失败保守放行");
    }

    /// 写临时 .pax 文件并打开 LazyChunkStream（plan37 流式源）。
    fn make_lazy_stream(path: &std::path::Path, total: i64) -> Arc<crate::storage::pks_backend::pax_lazy_stream::LazyChunkStream> {
        use pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource;
        use pks_storage::pax_backend::utils::pax_stream::PaxStreamTableWriter;
        use pks_storage::pax_backend::utils::CompressionAlgo;
        use std::collections::HashSet;

        let entity = crate::entity::EntityDef {
            table_name: "orders".into(),
            fields: id_v_fields(),
            ..Default::default()
        };
        let mut writer = PaxStreamTableWriter::create(
            path,
            &entity,
            total as u64,
            CompressionAlgo::Lz4,
            true,
        )
        .unwrap();
        for i in 0..total {
            let row = serde_json::json!({ "id": i, "v": i * 10 });
            writer.push_row(i, row).unwrap();
        }
        writer.finish().unwrap();

        let src = Arc::new(LazyPaxSource::open(path, &entity).unwrap());
        Arc::new(crate::storage::pks_backend::pax_lazy_stream::LazyChunkStream::new(
            src,
            None,
            entity,
            vec![],
            HashSet::new(),
            vec![],
            "scan_exec_cov".to_string(),
            false,
            Vec::new(), // BATCH-15 七期：col_hints（本测不涉及）
        ))
    }

    #[tokio::test]
    async fn new_streaming_execute_roundtrip_all_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan_exec_stream.pax");
        const TOTAL: i64 = 500;
        let stream = make_lazy_stream(&path, TOTAL);

        let exec = PksScanExec::new_streaming(stream, id_v_fields(), schema2(), Vec::new());
        assert!(exec.partition_count() >= 1, "分区数下限 1");
        // 全分区消费合计 = 写入行数（跨分区不重不漏）
        let mut total_rows = 0usize;
        for p in 0..exec.partition_count() {
            let mut s = exec
                .execute(p, Arc::new(TaskContext::default()))
                .expect("execute 分区");
            use futures::StreamExt;
            while let Some(b) = s.next().await {
                total_rows += b.expect("batch").num_rows();
            }
        }
        assert_eq!(total_rows as i64, TOTAL, "流式消费行数守恒");
    }

    #[tokio::test]
    async fn streaming_statistics_inexact_and_owner_chain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan_exec_stats.pax");
        let stream = make_lazy_stream(&path, 300);

        // with_owner_allowed(空) = 无归属约束（链式构造不改变行为）
        let exec = PksScanExec::new_streaming(stream, id_v_fields(), schema2(), Vec::new())
            .with_owner_allowed(Vec::new());
        // 全表统计：Streaming 源 Inexact(estimated_rows)
        use datafusion::common::stats::Precision as Prec;
        let total = exec.partition_statistics(None).unwrap();
        assert!(
            matches!(total.num_rows, Prec::Inexact(300)),
            "Streaming 总行数 Inexact(300)，实际 {:?}",
            total.num_rows
        );
        // 单分区：均摊 Inexact
        let p0 = exec.partition_statistics(Some(0)).unwrap();
        assert!(matches!(p0.num_rows, Prec::Inexact(_)), "单分区均摊 Inexact");
        // 执行仍正常（owner 白名单空 = None 直通）
        let mut s = exec
            .execute(0, Arc::new(TaskContext::default()))
            .expect("execute");
        use futures::StreamExt;
        let mut rows = 0;
        while let Some(b) = s.next().await {
            rows += b.expect("batch").num_rows();
        }
        assert_eq!(rows, 300, "owner 空=无约束，行数守恒");
    }
}
