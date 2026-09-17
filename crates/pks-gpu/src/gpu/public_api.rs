/// GPU 加速公共 API 与 CPU 回退实现
///
/// 提供统一的公共接口，自动在 GPU/CPU 之间切换
/// 包含：向量距离、SM2/SM9 标量乘法、SM3 哈希、BM25 评分
use super::types::{Bm25BatchInput, Bm25BatchParams};

// ========================================================================
// GPU 上下文缓存
// ========================================================================

/// 静态 GPU 上下文缓存（全局单例，初始化一次）
#[cfg(feature = "gpu")]
// STATIC_OK: OnceLock GPU上下文初始化后只读
static GPU_CTX: std::sync::OnceLock<Result<std::sync::Mutex<super::types::GpuContext>, String>> =
    std::sync::OnceLock::new();

/// 获取全局 GPU 上下文
#[cfg(feature = "gpu")]
fn get_gpu_ctx() -> Option<&'static std::sync::Mutex<super::types::GpuContext>> {
    GPU_CTX
        .get_or_init(|| super::types::GpuContext::new().map(std::sync::Mutex::new))
        .as_ref()
        .ok()
}

/// 在 GPU 上下文锁保护下执行操作（防止并发 Vulkan 调用）
///
/// 锁中毒时恢复 inner 继续串行执行，避免绕过统一锁边界。
#[cfg(feature = "gpu")]
pub fn with_gpu_lock<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&super::types::GpuContext) -> R,
{
    let ctx = get_gpu_ctx()?;
    let guard = match ctx.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            tracing::error!("GPU context mutex poisoned; recovering inner context");
            poisoned.into_inner()
        }
    };
    Some(f(&guard))
}

// ========================================================================
// 向量距离计算
// ========================================================================

/// GPU 批量距离计算（静态缓存 GPU 上下文，无重复创建开销）
pub fn batch_distance(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
    // 边界检查：dim=0 时返回空向量（防止 GPU 除零 panic）
    if dim == 0 || data.is_empty() {
        return vec![];
    }
    #[cfg(feature = "gpu")]
    {
        if let Some(result) = with_gpu_lock(|ctx| ctx.batch_distance_l2(query, data, dim))
            && let Ok(distances) = result
        {
            return distances;
        }
    }
    batch_distance_cpu(query, data, dim)
}

/// CPU 回退：标量 L2 距离计算
pub(crate) fn batch_distance_cpu(query: &[f32], data: &[f32], dim: usize) -> Vec<f32> {
    // BugHunt-R2 FIX (BUG-15): dim=0 或 data 未对齐时返回空向量
    if dim == 0 || data.is_empty() {
        return vec![];
    }
    // BUG-15: data.len() 必须是 dim 的倍数，否则切片越界
    if !data.len().is_multiple_of(dim) {
        return vec![];
    }
    let count = data.len() / dim;
    let mut distances = Vec::with_capacity(count);
    for i in 0..count {
        let start = i * dim;
        let end = start + dim;
        // is_multiple_of(dim) 已保证 [start, end) 不越界；get 防御性访问，越界时跳过该行
        let Some(window) = data.get(start..end) else {
            continue;
        };
        let dist: f32 = query
            .iter()
            .zip(window)
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            .sqrt();
        distances.push(dist);
    }
    distances
}

// ========================================================================
// BM25 批量评分
// ========================================================================

/// 批量 BM25 评分（GPU/CPU 自动切换）
pub fn batch_bm25_score(input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
    // BM25 计算天然适合 SIMD（纯 f32 数组运算），当前使用 CPU 批量计算
    batch_bm25_score_cpu(input, params)
}

/// CPU 批量 BM25 评分（chunk 批处理，缓存友好）
pub(crate) fn batch_bm25_score_cpu(input: &Bm25BatchInput, params: &Bm25BatchParams) -> Vec<f32> {
    let n = input.tf.len();
    let mut scores = Vec::with_capacity(n);
    let k1 = params.k1;
    let b = params.b;
    let avgdl = params.avgdl.max(0.001);
    let idf = params.idf;
    let k1_plus_1 = k1 + 1.0;
    let one_minus_b = 1.0 - b;
    const CHUNK: usize = 64;
    for chunk_start in (0..n).step_by(CHUNK) {
        let chunk_end = (chunk_start + CHUNK).min(n);
        for i in chunk_start..chunk_end {
            // tf 访问：i < n 由外部循环保证；get 防御性访问，None 时跳过该行
            let Some(&tf) = input.tf.get(i) else {
                continue;
            };
            // doc_len 访问：i < doc_len_n 时读取，否则使用 avgdl 兜底
            let dl = input.doc_len.get(i).copied().unwrap_or(params.avgdl);
            let norm = one_minus_b + b * (dl / avgdl);
            let score = idf * (tf * k1_plus_1) / (tf + k1 * norm);
            scores.push(score);
        }
    }
    scores
}

/// BM25 批量评分（GPU Compute Shader，需要 gpu feature）
#[cfg(feature = "gpu")]
pub fn batch_bm25_score_gpu(
    _ctx: &super::types::GpuContext,
    input: &Bm25BatchInput,
    params: &Bm25BatchParams,
) -> Result<Vec<f32>, String> {
    if input.tf.is_empty() {
        return Ok(vec![]);
    }
    // GPU BM25 pipeline 留作后续优化，当前回退 CPU
    Ok(batch_bm25_score_cpu(input, params))
}

// ========================================================================
// TOP-K 选择（§11.58 接线）
// ========================================================================

/// GPU TOP-K 阈值：低于此元素量的选择走调用方 CPU 路径（dispatch 开销不划算）
pub const TOPK_GPU_MIN_ELEMENTS: usize = 4096;

/// GPU 最小 k 选择（smallest-k by value，升序返回 (原始下标, 值)）。
///
/// GPU 可用且 `values.len()` 达 [`TOPK_GPU_MIN_ELEMENTS`] 时返回 `Some`；
/// GPU 不可用 / 低于阈值 / kernel 失败 / k>256（双调排序容量）返回 `None`，
/// 调用方回退自身 CPU 排序路径。
///
/// 值-索引配对由 kernel 保证（topk.comp 双调排序携带索引）；NaN 值的序
/// 在双调网络中不定——调用方须保证输入有限（svfusion 接线点有 finite 预检）。
#[cfg(feature = "gpu")]
pub fn topk_min_k(values: &[f32], k: usize) -> Option<(Vec<usize>, Vec<f32>)> {
    if values.len() < TOPK_GPU_MIN_ELEMENTS || k == 0 {
        return None;
    }
    with_gpu_lock(|ctx| ctx.topk(values, k).ok()).flatten()
}
