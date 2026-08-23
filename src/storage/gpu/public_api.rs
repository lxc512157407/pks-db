/// GPU 加速公共 API 与 CPU 回退实现
///
/// 提供统一的公共接口，自动在 GPU/CPU 之间切换
/// 包含：向量距离、SM2/SM9 标量乘法、SM3 哈希、BM25 评分
use super::types::{Bm25BatchInput, Bm25BatchParams};
#[cfg(feature = "crypto-gm")]
use super::types::{Sm2MulResult, Sm9MulResult};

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
fn with_gpu_lock<F, R>(f: F) -> Option<R>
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
        let dist: f32 = query
            .iter()
            .zip(&data[start..end])
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            .sqrt();
        distances.push(dist);
    }
    distances
}

// ========================================================================
// SM2 标量乘法
// ========================================================================

/// SM2 批量标量乘法（当前固定走 CPU）
///
/// GPU 路径已禁用。实测结论（2026-06 release build）：
/// GPU 着色器用逐位 mod_mul，有严格串行依赖链，GPU 并行优势无法发挥。
/// 所有 batch 大小下 GPU 均比 CPU 慢 2-50 倍。
/// 瓶颈在 GPU 着色器算法本身（submit 占 99.9%），非调度开销。
///
/// GPU 实现代码保留在 sm_gpu.rs，未来着色器算法改进后
/// （Montgomery/Barrett 约简 + 预计算窗口法）可恢复调用：
///   `with_gpu_lock(|ctx| ctx.batch_sm2_scalar_mul(scalars, base_x, base_y))`
#[cfg(feature = "crypto-gm")]
pub fn batch_sm2_scalar_mul(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm2MulResult {
    batch_sm2_scalar_mul_cpu(scalars, base_x, base_y)
}

/// CPU 回退：SM2 逐个标量乘法
#[cfg(feature = "crypto-gm")]
fn batch_sm2_scalar_mul_cpu(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm2MulResult {
    // BugHunt-R2 FIX (BUG-16): SM2 私钥为 256 位 = 8 u32，未对齐时返回零。
    // BATCH4-🟠-12 加固：未对齐输入不再静默，添加 warn 日志便于诊断。
    // 返回类型保持不变（Sm2MulResult），因改 Result 会 break 公共 API。
    if !scalars.len().is_multiple_of(8) {
        tracing::warn!(
            scalar_len = scalars.len(),
            "batch_sm2_scalar_mul_cpu: scalars length not a multiple of 8, returning empty result"
        );
        return Sm2MulResult {
            result_x: vec![],
            result_y: vec![],
            result_inf: vec![],
        };
    }
    let count = scalars.len() / 8;
    let mut result_x = vec![0u32; count * 8];
    let mut result_y = vec![0u32; count * 8];
    let mut result_inf = vec![0u32; count];
    use crate::crypto::big_int::U256;
    use crate::crypto::ec::Sm2Curve;
    use crate::crypto::field::Fp;
    let curve = Sm2Curve::params();
    let gx = U256::from_u32_slice(base_x).unwrap_or(U256::ZERO);
    let gy = U256::from_u32_slice(base_y).unwrap_or(U256::ZERO);
    let base_point = crate::crypto::ec::EcPoint::new(Fp::new(gx, curve.p), Fp::new(gy, curve.p));
    for i in 0..count {
        let k = U256::from_u32_slice(&scalars[i * 8..(i + 1) * 8]).unwrap_or(U256::ZERO);
        if k.is_zero() {
            result_inf[i] = 1;
            continue;
        }
        let result_point = curve.scalar_mul(&k, &base_point);
        if result_point.is_infinity() {
            result_inf[i] = 1;
        } else {
            let mut rx = [0u32; 8];
            let mut ry = [0u32; 8];
            let _ = result_point.x.v.to_u32_slice(&mut rx);
            let _ = result_point.y.v.to_u32_slice(&mut ry);
            result_x[i * 8..(i + 1) * 8].copy_from_slice(&rx);
            result_y[i * 8..(i + 1) * 8].copy_from_slice(&ry);
        }
    }
    Sm2MulResult {
        result_x,
        result_y,
        result_inf,
    }
}

// ========================================================================
// SM9 标量乘法
// ========================================================================

/// SM9 批量标量乘法（当前固定走 CPU）
///
/// 与 SM2 同理，GPU 标量乘法实测无效（逐位 mod_mul 串行依赖）。
/// GPU 实现代码保留在 sm_gpu.rs，算法改进后可恢复调用。
#[cfg(feature = "crypto-gm")]
pub fn batch_sm9_scalar_mul(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm9MulResult {
    batch_sm9_scalar_mul_cpu(scalars, base_x, base_y)
}

/// CPU 回退：SM9 逐个标量乘法
#[cfg(feature = "crypto-gm")]
fn batch_sm9_scalar_mul_cpu(scalars: &[u32], base_x: &[u32], base_y: &[u32]) -> Sm9MulResult {
    let count = scalars.len() / 8;
    let mut result_x = vec![0u32; count * 8];
    let mut result_y = vec![0u32; count * 8];
    let mut result_inf = vec![0u32; count];
    use crate::crypto::big_int::U256;
    use crate::crypto::ec::Sm9Curve;
    use crate::crypto::field::Fp;
    let curve = Sm9Curve::params();
    let gx = U256::from_u32_slice(base_x).unwrap_or(U256::ZERO);
    let gy = U256::from_u32_slice(base_y).unwrap_or(U256::ZERO);
    let base_point = crate::crypto::ec::EcPoint::new(Fp::new(gx, curve.p), Fp::new(gy, curve.p));
    for i in 0..count {
        let k = U256::from_u32_slice(&scalars[i * 8..(i + 1) * 8]).unwrap_or(U256::ZERO);
        if k.is_zero() {
            result_inf[i] = 1;
            continue;
        }
        let result_point = crate::crypto::sm9::scalar_mul_ec_public(&k, &base_point);
        if result_point.is_infinity() {
            result_inf[i] = 1;
        } else {
            let mut rx = [0u32; 8];
            let mut ry = [0u32; 8];
            let _ = result_point.x.v.to_u32_slice(&mut rx);
            let _ = result_point.y.v.to_u32_slice(&mut ry);
            result_x[i * 8..(i + 1) * 8].copy_from_slice(&rx);
            result_y[i * 8..(i + 1) * 8].copy_from_slice(&ry);
        }
    }
    Sm9MulResult {
        result_x,
        result_y,
        result_inf,
    }
}

// ========================================================================
// SM3 哈希
// ========================================================================

/// GPU 批量 SM3 哈希（静态缓存，自动回退 CPU）
#[cfg(feature = "crypto-gm")]
pub fn batch_sm3_hash(messages: &[u32]) -> Vec<u32> {
    #[cfg(feature = "gpu")]
    {
        if let Some(result) = with_gpu_lock(|ctx| ctx.batch_sm3_hash(messages))
            && let Ok(hashes) = result
        {
            return hashes;
        }
    }
    batch_sm3_hash_cpu(messages)
}

/// CPU 回退：逐个 SM3 哈希计算
#[cfg(feature = "crypto-gm")]
fn batch_sm3_hash_cpu(messages: &[u32]) -> Vec<u32> {
    // BugHunt-R2 FIX (BUG-17): SM3 512 位块 = 16 u32，未对齐时返回零
    if !messages.len().is_multiple_of(16) {
        return vec![];
    }
    let count = messages.len() / 16;
    let mut result = vec![0u32; count * 8];
    for i in 0..count {
        let block = &messages[i * 16..(i + 1) * 16];
        let mut bytes = [0u8; 64];
        for j in 0..16 {
            let word = block[j].to_be_bytes();
            bytes[j * 4..(j + 1) * 4].copy_from_slice(&word);
        }
        let hash = crate::crypto::sm3::Sm3Hash::hash(&bytes);
        for j in 0..8 {
            let offset = j * 4;
            result[i * 8 + j] = u32::from_be_bytes([
                hash[offset],
                hash[offset + 1],
                hash[offset + 2],
                hash[offset + 3],
            ]);
        }
    }
    result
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
    let doc_len_n = input.doc_len.len();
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
            let tf = input.tf[i];
            // 边界检查：doc_len 长度不足时使用默认值
            let dl = if i < doc_len_n {
                input.doc_len[i]
            } else {
                params.avgdl
            };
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
