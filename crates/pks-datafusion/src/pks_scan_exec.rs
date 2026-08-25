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
    /// plan36 S2：lazy 块迭代器（存储侧按需解压单块）。共享 `Mutex` 包箱——
    /// N 个 DataFusion 分区 execute 时各自 `next()` 抢 chunk（锁只在取下一块
    /// 的瞬间持有，不跨 chunk→batch 转换），自然 work-stealing。
    /// 迭代器耗尽后各分区收空流（分区数是并行度上限，不是数据切分承诺）。
    Streaming(Mutex<Box<dyn Iterator<Item = PksResult<ColumnarChunk>> + Send>>),
}

/// PKS 列直出数据源 plan（叶子节点，无 children）。
pub struct PksScanExec {
    source: ScanSource,
    fields: Vec<FieldDef>,
    schema: SchemaRef,
    properties: Arc<PlanProperties>,
}

impl PksScanExec {
    /// 构造：`chunks` 为空时仍保持 1 个空分区（0 行 batch 维持 schema）。
    pub fn new(chunks: Vec<ColumnarChunk>, fields: Vec<FieldDef>, schema: SchemaRef) -> Self {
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
            schema,
            properties,
        }
    }

    /// plan36 S2 流式构造：chunk 由 `iter` 逐块产出（lazy 按需解压），
    /// `partitions` 为并行度上限（与块总数解耦——DataFusion 按 target_partitions
    /// 拉流，迭代器侧 work-stealing）。
    pub fn new_streaming(
        iter: Box<dyn Iterator<Item = PksResult<ColumnarChunk>> + Send>,
        partitions: usize,
        fields: Vec<FieldDef>,
        schema: SchemaRef,
    ) -> Self {
        let partitions = partitions.max(1);
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(Arc::clone(&schema)),
            Partitioning::UnknownPartitioning(partitions),
            EmissionType::Final,
            Boundedness::Bounded,
        ));
        Self {
            source: ScanSource::Streaming(Mutex::new(iter)),
            fields,
            schema,
            properties,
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
            ScanSource::Streaming(iter_lock) => {
                // work-stealing：锁内只取下一块（不解码不转换——解码已在迭代器
                // next() 内完成，锁窗口 = 状态推进本身），空 = 本分区无事可做。
                let next = iter_lock
                    .lock()
                    .map_err(|_| {
                        DataFusionError::Execution("PksScanExec: stream lock poisoned".to_string())
                    })?
                    .next();
                match next {
                    None => {
                        // 迭代器耗尽：空流（分区存在但零数据——与其他分区共享
                        // 同一迭代器，数据不会丢，只会被别的分区消费）
                        Ok(Box::pin(RecordBatchStreamAdapter::new(
                            Arc::clone(&self.schema),
                            futures::stream::empty(),
                        )))
                    }
                    Some(Err(e)) => Err(DataFusionError::Execution(format!(
                        "PksScanExec: lazy scan failed: {e}"
                    ))),
                    Some(Ok(chunk)) => self.execute_chunk(chunk),
                }
            }
        }
    }

    fn partition_statistics(&self, partition: Option<usize>) -> Result<Arc<Statistics>> {
        // 行数在 take 前可精确报告（chunk 自带 num_rows）；take 后（执行中）
        // 统计已不再被 CBO 使用，缺省 Unknown 即可。
        // Streaming 源行数未知（块未解压）——报告 Unknown，DataFusion 容忍
        // 未知统计（与外部数据源同待遇）。
        let rows = match (&self.source, partition) {
            (ScanSource::Chunks(chunks), Some(p)) => chunks
                .get(p)
                .and_then(|m| m.lock().ok())
                .map(|g| g.as_ref().map(|c| c.num_rows()).unwrap_or(0))
                .unwrap_or(0),
            (ScanSource::Chunks(chunks), None) => chunks
                .iter()
                .map(|m| {
                    m.lock()
                        .map(|g| g.as_ref().map(|c| c.num_rows()).unwrap_or(0))
                        .unwrap_or(0)
                })
                .sum(),
            (ScanSource::Streaming(_), _) => 0,
        };
        let mut stats = Statistics::new_unknown(self.schema.as_ref());
        stats.num_rows = datafusion::common::stats::Precision::Exact(rows);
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
        let fields = self.fields.clone();
        let schema = Arc::clone(&self.schema);
        let fut = async move {
            let rows = chunk.num_rows();
            if rows == 0 {
                return Ok(RecordBatch::new_empty(schema));
            }
            // 空投影（count(*) 等无列聚合）：0 列 batch 但行数必须保留——
            // RecordBatch::try_new 对 0 列会推断 0 行，count(*) 将数出 0；
            // row_count 显式钉住块行数（行数由 chunk.keys 携带，列数据忽略）。
            if fields.is_empty() {
                return RecordBatch::try_new_with_options(
                    schema,
                    Vec::new(),
                    &RecordBatchOptions::new().with_row_count(Some(rows)),
                )
                .map_err(|e| DataFusionError::ArrowError(Box::new(e), None));
            }
            columnar_chunk_into_record_batch(chunk, &fields)
                .map_err(|e| DataFusionError::ArrowError(Box::new(e), None))
        };
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            futures::stream::once(fut),
        )))
    }
}
