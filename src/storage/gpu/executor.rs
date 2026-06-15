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
}

/// GPU 实现的 GpuExecutor（需要 gpu feature）
#[cfg(feature = "gpu")]
pub struct GpuExecutorImpl {
    #[allow(dead_code)]
    ctx: super::types::GpuContext,
}

#[cfg(feature = "gpu")]
impl GpuExecutor for GpuExecutorImpl {
    fn batch_distance(&self, query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
        self.ctx
            .batch_distance_l2(query, data, dim)
            .unwrap_or_else(|_| batch_distance_cpu(query, data, dim))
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
                    .map(|ctx| GpuExecutorImpl { ctx })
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
        let count = data.len() / dim;
        let threshold = GPU_DISTANCE_THRESHOLD.load(Ordering::Relaxed);
        if count >= threshold && is_gpu_available() {
            self.executor().batch_distance(query, data, dim)
        } else {
            self.cpu.batch_distance(query, data, dim)
        }
    }

    /// 列式扫描过滤（带阈值路由）
    pub fn scan_filter_with_threshold(
        &self,
        columns: &[ColumnFilterInput],
        row_count: usize,
    ) -> ScanFilterResult {
        use std::sync::atomic::Ordering;
        let threshold = GPU_SCAN_THRESHOLD.load(Ordering::Relaxed);
        if row_count >= threshold && is_gpu_available() {
            self.executor().scan_filter(columns, row_count)
        } else {
            self.cpu.scan_filter(columns, row_count)
        }
    }

    /// 批量插入序列化（带阈值路由）
    pub fn batch_insert_with_threshold(&self, input: &BatchInsertInput) -> BatchInsertResult {
        use std::sync::atomic::Ordering;
        let threshold = GPU_INSERT_THRESHOLD.load(Ordering::Relaxed);
        if input.rows.len() >= threshold && is_gpu_available() {
            self.executor().batch_insert_serialize(input)
        } else {
            self.cpu.batch_insert_serialize(input)
        }
    }
}

/// CPU 列式扫描过滤（chunk 批处理，缓存友好）
pub(crate) fn scan_filter_cpu(columns: &[ColumnFilterInput], row_count: usize) -> ScanFilterResult {
    if columns.is_empty() || row_count == 0 {
        return ScanFilterResult {
            row_indices: Vec::new(),
            count: 0,
        };
    }
    let mut bitmap = vec![true; row_count];
    for col in columns {
        apply_column_filter(&mut bitmap, col, row_count);
    }
    let row_indices: Vec<u32> = bitmap
        .iter()
        .enumerate()
        .filter(|(_, &b)| b)
        .map(|(i, _)| i as u32)
        .collect();
    let count = row_indices.len();
    ScanFilterResult { row_indices, count }
}

/// 对单列应用过滤条件
fn apply_column_filter(bitmap: &mut [bool], col: &ColumnFilterInput, row_count: usize) {
    let values = &col.values;
    if values.len() != row_count {
        return;
    }
    match &col.op {
        FilterOp::Eq(t) => filter_eq(bitmap, values, t),
        FilterOp::Ne(t) => filter_ne(bitmap, values, t),
        FilterOp::Gt(t) => filter_gt(bitmap, values, t),
        FilterOp::Ge(t) => filter_ge(bitmap, values, t),
        FilterOp::Lt(t) => filter_lt(bitmap, values, t),
        FilterOp::Le(t) => filter_le(bitmap, values, t),
        FilterOp::Range(min, max) => filter_range(bitmap, values, min, max),
        FilterOp::In(targets) => filter_in(bitmap, values, targets),
    }
}

fn filter_eq(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (i, &v) in values.iter().enumerate() {
        if bitmap[i] && (v - t).abs() > f64::EPSILON {
            bitmap[i] = false;
        }
    }
}

fn filter_ne(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (i, &v) in values.iter().enumerate() {
        if bitmap[i] && (v - t).abs() <= f64::EPSILON {
            bitmap[i] = false;
        }
    }
}

fn filter_gt(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (i, &v) in values.iter().enumerate() {
        if bitmap[i] && v <= t {
            bitmap[i] = false;
        }
    }
}

fn filter_ge(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (i, &v) in values.iter().enumerate() {
        if bitmap[i] && v < t {
            bitmap[i] = false;
        }
    }
}

fn filter_lt(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (i, &v) in values.iter().enumerate() {
        if bitmap[i] && v >= t {
            bitmap[i] = false;
        }
    }
}

fn filter_le(bitmap: &mut [bool], values: &[f64], target: &FilterValue) {
    let t = filter_value_to_f64(target);
    for (i, &v) in values.iter().enumerate() {
        if bitmap[i] && v > t {
            bitmap[i] = false;
        }
    }
}

fn filter_range(bitmap: &mut [bool], values: &[f64], min: &FilterValue, max: &FilterValue) {
    let min_v = filter_value_to_f64(min);
    let max_v = filter_value_to_f64(max);
    for (i, &v) in values.iter().enumerate() {
        if bitmap[i] && (v < min_v || v > max_v) {
            bitmap[i] = false;
        }
    }
}

fn filter_in(bitmap: &mut [bool], values: &[f64], targets: &[FilterValue]) {
    let tv: Vec<f64> = targets.iter().map(filter_value_to_f64).collect();
    for (i, &v) in values.iter().enumerate() {
        if bitmap[i] && !tv.iter().any(|&t| (v - t).abs() <= f64::EPSILON) {
            bitmap[i] = false;
        }
    }
}

pub(crate) fn filter_value_to_f64(v: &FilterValue) -> f64 {
    match v {
        FilterValue::Int(i) => *i as f64,
        FilterValue::Float(f) => *f,
        FilterValue::Str(s) => {
            let mut hash: u64 = 0;
            for byte in s.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(byte as u64);
            }
            hash as f64
        }
    }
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
