//! `PksScanExec` — plan29：PKS 列直出的流式 `ExecutionPlan`。
//!
//! 取代此前"scan_columns 全量 gather → 循环转 batch → `MemTable::try_new` 包装"
//! 的 eager 路径（`pks_provider.rs` 列直出分支）。语义不变，物化方式改变：
//! - **分区 = chunk**：每分区一个 `ColumnarChunk`，分区数与旧 MemTable 路径
//!   （每 partition 一个 batch 向）一致，DataFusion 分区级并行不回退。
//! - **惰性转换**：chunk→RecordBatch 只在流被 poll 时发生（`futures::stream::once`
//!   + `RecordBatchStreamAdapter`），首行延迟不再等于全表转换完成。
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
use crate::error::PksResult;
use crate::storage::pks_backend::ColumnarChunk;
use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use datafusion::common::{DataFusionError, Result, Statistics};
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::physical_expr::{EquivalenceProperties, Partitioning};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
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
enum ScanSource {
    /// eager：chunks 按 provider `scan_columns` 调用序原样持有（多块表 = 块序，
    /// 与旧 MemTable 路径分区序一致——对拍等价性的锚点之一）。
    ///
    /// 每分区 `Mutex<Option<ColumnarChunk>>`：`execute(&self)` 只能借出共享引用，
    /// 而消费型转换需要 chunk 所有权——execute 时 `take()` 一次性移交。
    /// DataFusion 对同一 plan 的多次执行会重新调 `scan()`（新 plan 新 chunks），
    /// 但防御性兜底：同一 plan 实例重复 execute 同一分区 = 响亮报错，不静默空数据。
    Chunks(Vec<Mutex<Option<ColumnarChunk>>>),
    /// plan37：lazy 无锁并行流。旧版把迭代器包 `Mutex`，`next()` 内的解压+解码
    /// 被串行化（N 分区 work-stealing 退化为单线程解码，实测 29K 块 × 0.75ms
    /// ≈ 22s/查询）。`LazyChunkStream::next_chunk` 以 AtomicUsize 游标推进，
    /// 各分区并行解码同一只读 mmap——锁零持有，解码墙钟 ÷ 分区数。
    Streaming(Arc<crate::storage::pks_backend::pax_lazy_stream::LazyChunkStream>),
}

/// PKS 列直出数据源 plan（叶子节点，无 children）。
pub struct PksScanExec {
    source: ScanSource,
    fields: Vec<FieldDef>,
    visible_fields: Vec<FieldDef>,
    schema: SchemaRef,
    properties: Arc<PlanProperties>,
    /// plan38 C 案：下推谓词（物化前行级裁剪；FilterExec 保底）。空 = 无裁剪。
    predicates: Vec<crate::datafusion::arrow_conv::ScanPredicate>,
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
            source: ScanSource::Chunks(
                chunks
                    .into_iter()
                    .map(|c| Mutex::new(Some(c)))
                    .collect(),
            ),
            fields,
            visible_fields,
            schema,
            properties,
            predicates: Vec::new(),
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
        let partitions = stream.partitions().max(1).min(MAX_PARTITIONS);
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
        }
    }

    /// 分区数（两种源统一口径）
    fn partition_count(&self) -> usize {
        match &self.source {
            ScanSource::Chunks(v) => v.len().max(1),
            ScanSource::Streaming(_) => match self.properties.partitioning {
                Partitioning::UnknownPartitioning(n) => n.max(1),
                Partitioning::Hash(_, n) => n.max(1),
                Partitioning::RoundRobinBatch(n) => n.max(1),
            },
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
                let slot = &chunks[partition];
                // take 所有权（重复执行同分区 = 上一次已消费 → 此处 None → 响亮报错）
                let chunk = slot
                    .lock()
                    .map_err(|_| {
                        DataFusionError::Execution("PksScanExec: partition lock poisoned".to_string())
                    })?
                    .take()
                    .ok_or_else(|| {
                        DataFusionError::Execution(format!(
                            "PksScanExec: partition {partition} already consumed (same plan instance cannot execute twice; re-scan required)"
                        ))
                    })?;
                self.execute_chunk(chunk)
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
                use futures::StreamExt as _;
                let schema = Arc::clone(&self.schema);
                // plan38 C 案：物化前行级裁剪（谓词空 = 零开销直通；裁剪
                // 失败变体保守放行，FilterExec 保底）
                let predicates = self.predicates.clone();
                // unfold 状态 = Option<ColumnarChunk>：Some = 缓存待转换，None = 需从流取
                let unfold = futures::stream::unfold(
                    None,
                    move |mut stash_opt| {
                        let visible_fields = visible_fields.clone();
                        let stream = Arc::clone(&stream);
                        let schema = Arc::clone(&schema);
                        let predicates = predicates.clone();
                        async move {
                            let chunk = match stash_opt.take() {
                                Some(c) => c,
                                None => match stream.next_chunk() {
                                    Some(Ok(c)) => c,
                                    Some(Err(e)) => {
                                        return Some((
                                            Err(DataFusionError::Execution(format!(
                                                "PksScanExec: lazy scan failed: {e}"
                                            ))),
                                            None,
                                        ))
                                    }
                                    None => return None,
                                },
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
                            };
                            Some((result, stash_opt))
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

    fn partition_statistics(&self, partition: Option<usize>) -> Result<Arc<Statistics>> {
        // 行数在 take 前可精确报告（chunk 自带 num_rows）；take 后（执行中）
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
        Ok(Arc::new(stats))
    }
}

impl PksScanExec {
    /// 单 chunk → 单 batch 流（两种源共用：转换语义只有一份）。
    ///
    /// 惰性转换核心：闭包持有 chunk 所有权，流被 poll 时才调
    /// `columnar_chunk_into_record_batch`（`Buffer::from_vec` 消费 `Vec`）。
    /// 空行 chunk 与旧路径一致地出空 batch（分区在但零行——DataFusion
    /// 对零行 batch 与跳过分区等价处理）。
    fn execute_chunk(&self, chunk: ColumnarChunk) -> Result<SendableRecordBatchStream> {
        let visible_fields = self.visible_fields.clone();
        let schema = Arc::clone(&self.schema);
        let fut = async move {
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
            columnar_chunk_into_record_batch(chunk, &visible_fields, Arc::clone(&schema))
                .map_err(|e| DataFusionError::ArrowError(Box::new(e), None))
        };
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            futures::stream::once(fut),
        )))
    }
}
