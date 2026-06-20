//! GPU 双缓冲流水线
//!
//! 成熟度: [Partial] — 分块同步计算已实现，流水线重叠待 Phase 1 后续
//!
//! 参考 FlashANNS (SIGMOD 2026) 的分块加载 + 流水线重叠思想：
//! - upload[i] 与 compute[i-1] 重叠执行
//! - 通过 fence 同步确保缓冲区交替使用安全
//! - 预期吞吐提升：2x（流水线深度 2）
//!
//! 当前状态：
//! - ✅ `compute_chunked()`: 按 chunk 分块调用 batch_distance_l2，避免一次性整体上传
//!   对大向量集（>100K）的显存压力
//! - ⬜ 流水线重叠: upload[i] 与 compute[i-1] 的并行尚未实现

use super::types::GpuContext;

#[cfg(feature = "gpu")]
/// 双缓冲流水线：交替使用两个缓冲区，实现上传/计算重叠
pub struct DualBufferPipeline {
    /// GPU 上下文
    ctx: std::sync::Arc<GpuContext>,
    /// 每块最大向量数
    chunk_size: usize,
}

#[cfg(feature = "gpu")]
impl DualBufferPipeline {
    /// 创建双缓冲流水线
    ///
    /// - chunk_size: 每次上传的向量数量（需能被 workgroup size 整除）
    pub fn new(ctx: std::sync::Arc<GpuContext>, chunk_size: usize) -> Self {
        Self { ctx, chunk_size }
    }

    /// 分块上传 + 计算 L2 距离
    ///
    /// 将大数据集拆分为 chunk_size 大小的块，逐块调用 `batch_distance_l2`。
    /// 相比一次性整体上传的优势：
    /// - 降低 GPU 显存峰值（只需 chunk 大小的 buffer）
    /// - 为后续 upload/compute 流水线重叠奠定接口基础
    ///
    /// 当前为同步逐块执行；流水线重叠（upload[i] || compute[i-1]）待 Phase 1 后续实现。
    pub fn compute_chunked(
        &mut self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Result<Vec<f32>, String> {
        let total_count = data.len() / dim;
        if total_count == 0 {
            return Ok(vec![]);
        }
        let chunk_vecs = self.chunk_size;
        let num_chunks = total_count.div_ceil(chunk_vecs);
        let mut all_distances = Vec::with_capacity(total_count);

        for chunk_idx in 0..num_chunks {
            let start = chunk_idx * chunk_vecs * dim;
            let end = ((chunk_idx + 1) * chunk_vecs * dim).min(data.len());
            let chunk_data = &data[start..end];
            let chunk_distances = self.ctx.batch_distance_l2(query, chunk_data, dim)?;
            all_distances.extend(chunk_distances);
        }
        Ok(all_distances)
    }
}

// 非 GPU feature 下提供空实现占位
#[cfg(not(feature = "gpu"))]
pub struct DualBufferPipeline {
    #[allow(dead_code)]
    chunk_size: usize,
}

#[cfg(not(feature = "gpu"))]
impl DualBufferPipeline {
    #[allow(dead_code)]
    pub fn new(_chunk_size: usize) -> Self {
        Self { chunk_size: _chunk_size }
    }

    #[allow(dead_code)]
    pub fn compute_chunked(
        &mut self,
        _query: &[f32],
        _data: &[f32],
        _dim: usize,
    ) -> Result<Vec<f32>, String> {
        Err("GPU feature 未启用".into())
    }
}
