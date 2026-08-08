use super::executor_helpers::{apply_column_filter, apply_column_filter_str};
use super::public_api::{batch_bm25_score_cpu, batch_distance_cpu};
use super::thresholds::*;
/// GpuExecutor 统一加速接口与 CPU 实现
///
/// 设计原则：自动检测 GPU 回退 CPU，动态阈值路由，接口统一
use super::types::*;

/// GPU 加速执行器 trait（统一 CPU/GPU 接口）
pub trait GpuExecutor: Send + Sync {
    /// 向量批量距离计算
    fn batch_distance(&self, query: &[f32], data: &[f32], dim: usize) -> Vec<f32>;

    /// BM25 批量评分
    fn batch_bm25_score(&self, input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32>;

    /// 列式全表扫描过滤（PAX 列存 + GPU 并行）
    fn scan_filter(&self, columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult;

    /// 批量插入序列化
    fn batch_insert_serialize(&self, input: &BatchInsertInput) -> BatchInsertResult;

    /// 批量聚合 reduce（SUM/MIN/MAX/COUNT）
    #[cfg(feature = "gpu")]
    fn batch_reduce(&self, data: &[f32], op: super::reduce_gpu::ReduceOp) -> f32;
}

/// CPU 实现的 GpuExecutor
pub struct CpuExecutor;

impl GpuExecutor for CpuExecutor {
    fn batch_distance(&self, query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
        batch_distance_cpu(query, data, dim)
    }

    fn batch_bm25_score(&self, input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
        batch_bm25_score_cpu(input, params)
    }

    fn scan_filter(&self, columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult {
        scan_filter_cpu(columns, row_count)
    }

    fn batch_insert_serialize(&self, input: &BatchInsertInput) -> BatchInsertResult {
        batch_insert_serialize_cpu(input)
    }

    #[cfg(feature = "gpu")]
    fn batch_reduce(&self, data: &[f32], op: super::reduce_gpu::ReduceOp) -> f32 {
        super::reduce_gpu::batch_reduce_cpu(data, op)
    }
}

/// GPU 实现的 GpuExecutor（需要 gpu feature）
#[cfg(feature = "gpu")]
pub struct GpuExecutorImpl {
    #[allow(dead_code)]
    ctx: std::sync::Mutex<super::types::GpuContext>,
}

#[cfg(feature = "gpu")]
impl GpuExecutor for GpuExecutorImpl {
    fn batch_distance(&self, query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
        let ctx = match self.ctx.lock() {
            Ok(ctx) => ctx,
            Err(poisoned) => {
                tracing::error!("GPU executor context mutex poisoned; recovering inner context");
                poisoned.into_inner()
            }
        };
        ctx.batch_distance_l2(query, data, dim)
            .unwrap_or_else(|_| batch_distance_cpu(query, data, dim))
    }

    fn batch_bm25_score(&self, input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
        batch_bm25_score_cpu(input, params)
    }

    fn scan_filter(&self, columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult {
        let ctx = match self.ctx.lock() {
            Ok(ctx) => ctx,
            Err(poisoned) => {
                tracing::error!("GPU executor context mutex poisoned; recovering inner context");
                poisoned.into_inner()
            }
        };
        super::scan_filter_gpu::scan_filter_gpu_or_fallback(&ctx, columns, row_count)
    }

    fn batch_insert_serialize(&self, input: &BatchInsertInput) -> BatchInsertResult {
        batch_insert_serialize_cpu(input)
    }

    fn batch_reduce(&self, data: &[f32], op: super::reduce_gpu::ReduceOp) -> f32 {
        let ctx = match self.ctx.lock() {
            Ok(ctx) => ctx,
            Err(poisoned) => {
                tracing::error!("GPU executor context mutex poisoned; recovering inner context");
                poisoned.into_inner()
            }
        };
        super::reduce_gpu::batch_reduce_gpu_or_fallback(&ctx, data, op)
    }
}

/// GPU 加速路由器 — 自动选择 CPU/GPU 路径
pub struct GpuExecutorRouter {
    cpu: CpuExecutor,
    #[cfg(feature = "gpu")]
    gpu: Option<GpuExecutorImpl>,
}

impl Default for GpuExecutorRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuExecutorRouter {
    /// 创建路由器（自动检测 GPU）
    pub fn new() -> Self {
        Self {
            cpu: CpuExecutor,
            #[cfg(feature = "gpu")]
            gpu: if is_gpu_available() {
                super::types::GpuContext::new()
                    .ok()
                    .map(|ctx| GpuExecutorImpl {
                        ctx: std::sync::Mutex::new(ctx),
                    })
            } else {
                None
            },
        }
    }

    /// 获取执行器（自动路由）
    pub fn executor(&self) -> &dyn GpuExecutor {
        #[cfg(feature = "gpu")]
        {
            if let Some(ref gpu) = self.gpu {
                return gpu;
            }
        }
        &self.cpu
    }

    /// 向量批量距离（带阈值路由）
    pub fn batch_distance_with_threshold(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Vec<f32> {
        use std::sync::atomic::Ordering;
        if dim == 0 {
            return Vec::new();
        }
        let count = data.len() / dim;
        let threshold = GPU_DISTANCE_THRESHOLD.load(Ordering::Relaxed);
        if count >= threshold && is_gpu_available() {
            self.executor().batch_distance(query, data, dim)
        } else {
            self.cpu.batch_distance(query, data, dim)
        }
    }

    /// 列式扫描过滤（带阈值路由）
    /// P0-A：接通 GPU scan_filter kernel
    ///
    /// 路由判据：传输总字节数 = row_count × field_count × 8（u64 保序编码）
    ///          + row_count × 4（结果 bitmap 下载）
    /// 当估算字节 ≥ GPU_SCAN_BYTES_THRESHOLD(40KB) 时走 GPU，否则走 CPU。
    /// 这比单纯看行数更可靠：500 行×10 列 与 5000 行×1 列 传输开销相当。
    pub fn scan_filter_with_threshold(
        &self,
        columns: &[ColumnFilterInput],
        row_count: usize,
    ) -> ScanFilterResult {
        use std::sync::atomic::Ordering;

        if !super::thresholds::is_gpu_available() {
            return self.cpu.scan_filter(columns, row_count);
        }

        let field_count = columns.len();
        // 估算传输字节：上传数据(row×field×8) + 下载结果(row×4)
        let estimated_bytes = row_count
            .saturating_mul(field_count)
            .saturating_mul(8)
            .saturating_add(row_count.saturating_mul(4));

        let byte_threshold = super::thresholds::GPU_SCAN_BYTES_THRESHOLD.load(Ordering::Relaxed);
        if estimated_bytes >= byte_threshold {
            self.executor().scan_filter(columns, row_count)
        } else {
            self.cpu.scan_filter(columns, row_count)
        }
    }

    /// 批量插入序列化（带阈值路由）
    /// GPU5 修复：batch_insert GPU 路径未实现，路由器直接调 CPU。
    pub fn batch_insert_with_threshold(&self, input: &BatchInsertInput) -> BatchInsertResult {
        self.cpu.batch_insert_serialize(input)
    }

    /// 批量聚合 reduce（带阈值路由）
    /// P4：>GPU_REDUCE_THRESHOLD 元素时走 GPU tree reduce
    #[cfg(feature = "gpu")]
    pub fn batch_reduce_with_threshold(
        &self,
        data: &[f32],
        op: super::reduce_gpu::ReduceOp,
    ) -> f32 {
        use std::sync::atomic::Ordering;

        if !super::thresholds::is_gpu_available() {
            return self.cpu.batch_reduce(data, op);
        }

        let threshold = GPU_REDUCE_THRESHOLD.load(Ordering::Relaxed);
        if data.len() >= threshold {
            self.executor().batch_reduce(data, op)
        } else {
            self.cpu.batch_reduce(data, op)
        }
    }
}

/// CPU 列式扫描过滤（chunk 批处理，缓存友好）
/// GPU8 修复：优先使用字符串比较（当 str_values 可用时）
pub(crate) fn scan_filter_cpu(columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult {
    if columns.is_empty() || row_count == 0 {
        return ScanFilterResult {
            row_indices: Vec::new(),
            count: 0,
        };
    }
    let mut bitmap = vec![true; row_count];
    for col in columns {
        // GPU8 修复：当 str_values 存在时优先使用字符串精确比较，
        // 否则回退到 f64 数值比较（字典序场景）
        if col.str_values.is_some() {
            apply_column_filter_str(&mut bitmap, col, row_count);
        } else {
            apply_column_filter(&mut bitmap, col, row_count);
        }
    }
    let row_indices: Vec<u32> = bitmap
        .iter()
        .enumerate()
        .filter(|&(_, &b)| b)
        .map(|(i, _)| i as u32)
        .collect();
    let count = row_indices.len();
    ScanFilterResult { row_indices, count }
}

/// CPU 批量插入序列化（二进制高效编码）
pub(crate) fn batch_insert_serialize_cpu(input: &BatchInsertInput) -> BatchInsertResult {
    let n = input.rows.len();
    let total_size: usize = input.rows.iter().map(|r| r.len() + 4).sum();
    let mut serialized = Vec::with_capacity(total_size + 64);
    write_insert_header(&mut serialized, input);
    serialized.extend_from_slice(&(n as u32).to_le_bytes());
    for row in &input.rows {
        serialized.extend_from_slice(&(row.len() as u32).to_le_bytes());
        serialized.extend_from_slice(row);
    }
    BatchInsertResult {
        inserted: n,
        serialized,
    }
}

/// 写入序列化 header（version + table + columns）
fn write_insert_header(buf: &mut Vec<u8>, input: &BatchInsertInput) {
    buf.extend_from_slice(&1u32.to_le_bytes());
    let table_bytes = input.table.as_bytes();
    buf.extend_from_slice(&(table_bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(table_bytes);
    buf.extend_from_slice(&(input.columns.len() as u32).to_le_bytes());
    for col in &input.columns {
        let col_bytes = col.as_bytes();
        buf.extend_from_slice(&(col_bytes.len() as u32).to_le_bytes());
        buf.extend_from_slice(col_bytes);
    }
}
