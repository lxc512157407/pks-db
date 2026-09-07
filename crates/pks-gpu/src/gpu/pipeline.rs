//! GPU 双缓冲流水线
//!
//! 成熟度: [Partial] — 分块计算 + Producer/Consumer 双线程流水线已实现，
//! GPU Vulkan 双 fence 重叠待 P1.5 路径
//!
//! 参考 FlashANNS (SIGMOD 2026) 的分块加载 + 流水线重叠思想：
//! - upload[i] 与 compute[i-1] 重叠执行
//! - 通过有界 channel 实现双缓冲 backpressure（深度 2）
//! - 预期吞吐提升：2x（流水线深度 2）
//!
//! 分层设计：
//! - `PipelineCore`：纯 Rust Producer/Consumer 双线程流水线（不依赖 Vulkan）
//! - `DualBufferPipeline`：GPU 集成层，接入 GpuContext 做 batch_distance_l2

use std::sync::mpsc;
use std::thread;

// ============================================================================
// 纯 Rust 流水线核心（不依赖 Vulkan，可测试）
// ============================================================================

/// 流水线 chunk 数据（Producer→Consumer 传递）
#[derive(Debug, Clone)]
pub struct PipelineChunk {
    /// chunk 序号
    pub index: usize,
    /// chunk 向量数据（平铺 f32）
    pub data: Vec<f32>,
}

/// 流水线结果（Consumer→调用方）
#[derive(Debug, Clone)]
pub struct PipelineResult {
    /// chunk 序号
    pub index: usize,
    /// 计算结果
    pub distances: Vec<f32>,
}

/// Producer/Consumer 双线程流水线核心
///
/// 工作原理：
/// 1. Producer 线程：将大数据切分为 chunk，通过有界 channel 发送给 Consumer
/// 2. Consumer 线程（主线程）：接收 chunk，逐个执行 compute_fn，收集结果
/// 3. channel 深度=2，实现双缓冲 backpressure（Producer 最多领先 2 个 chunk）
///
/// 这样 Producer 的数据准备（上传）与 Consumer 的计算**重叠执行**。
pub struct PipelineCore;

impl PipelineCore {
    /// 启动双线程流水线
    ///
    /// - `data`: 完整输入数据
    /// - `chunk_size`: 每个 chunk 的向量数
    /// - `dim`: 向量维度
    /// - `compute_fn`: 对每个 chunk 执行的计算函数
    ///
    /// 返回所有 chunk 的计算结果（按 chunk 序排序）。
    pub fn run<F>(
        data: &[f32],
        chunk_size: usize,
        dim: usize,
        compute_fn: F,
    ) -> Result<Vec<PipelineResult>, String>
    where
        F: Fn(&[f32]) -> Result<Vec<f32>, String> + Send + Sync + 'static,
    {
        if dim == 0 {
            return Err("PipelineCore::run: dim must be > 0".to_string());
        }
        let total_vecs = data.len() / dim;
        if total_vecs == 0 || chunk_size == 0 {
            return Ok(vec![]);
        }
        let num_chunks = total_vecs.div_ceil(chunk_size);

        // 有界 channel（深度 2 = 双缓冲 backpressure）
        let (tx, rx) = mpsc::sync_channel::<PipelineChunk>(2);

        // Producer 线程：切分数据并发送
        let producer_data = data.to_vec();
        let producer_handle = thread::spawn(move || {
            for chunk_idx in 0..num_chunks {
                let start = chunk_idx * chunk_size * dim;
                let end = ((chunk_idx + 1) * chunk_size * dim).min(producer_data.len());
                if start >= end {
                    break;
                }
                let chunk = PipelineChunk {
                    index: chunk_idx,
                    // get 切片防越界；end 已被 min(len) 封顶、start < end 已验，None 分支不可达
                    data: producer_data
                        .get(start..end)
                        .unwrap_or_default()
                        .to_vec(),
                };
                // BATCH4-🔴-8 修复：send 失败不再 break 丢弃后续 chunk。
                // Consumer 端如果出错会通过 rx 返回 Err，Producer 应发送完所有 chunk
                // 再让 channel 自然关闭（drop(tx) 在循环结束后自动发生）。
                if tx.send(chunk).is_err() {
                    return; // Consumer 已退出，无需继续发送
                }
            }
            // tx 在此 drop，channel 优雅关闭，Consumer 的 rx.recv() 会收到 Disconnected
        });

        // Consumer：主线程接收并计算（compute_fn 可能不 Send，所以用 &invoke）
        let compute = std::sync::Arc::new(compute_fn);
        let mut results: Vec<PipelineResult> = Vec::with_capacity(num_chunks);
        while let Ok(chunk) = rx.recv() {
            let distances = compute(&chunk.data)?;
            results.push(PipelineResult {
                index: chunk.index,
                distances,
            });
        }

        // 等待 Producer 线程结束
        producer_handle
            .join()
            .map_err(|_| "producer thread panicked".to_string())?;

        // 按序排序（channel 可能乱序，但 sync_channel 保证 FIFO，这里仍保险排序）
        results.sort_by_key(|r| r.index);
        Ok(results)
    }
}

// ============================================================================
// GPU 集成层
// ============================================================================

#[cfg(feature = "gpu")]
use super::types::GpuContext;

/// 双缓冲流水线：交替使用两个缓冲区，实现上传/计算重叠
///
/// 成熟度：[Partial] — compute_pipelined 使用 PipelineCore 双线程；
/// 真正 Vulkan 双 fence 重叠在 P1.5 batch_distance_l2_pipelined 中实现。
#[cfg(feature = "gpu")]
pub struct DualBufferPipeline {
    /// GPU 上下文
    ctx: std::sync::Arc<std::sync::Mutex<GpuContext>>,
    /// 每块最大向量数
    chunk_size: usize,
}

#[cfg(feature = "gpu")]
impl DualBufferPipeline {
    /// 创建双缓冲流水线
    pub fn new(ctx: std::sync::Arc<std::sync::Mutex<GpuContext>>, chunk_size: usize) -> Self {
        Self { ctx, chunk_size }
    }

    /// 分块同步计算 L2 距离（CPU 路径 fallback）
    ///
    /// 将大数据集拆分为 chunk_size 大小的块，逐块调用 `batch_distance_l2`。
    pub fn compute_chunked(
        &mut self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Result<Vec<f32>, String> {
        if dim == 0 {
            return Err("DualBufferPipeline::compute_chunked: dim must be > 0".to_string());
        }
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
            let ctx = self
                .ctx
                .lock()
                .map_err(|e| format!("GPU context mutex poisoned: {}", e))?;
            let chunk_distances = ctx.batch_distance_l2(query, chunk_data, dim)?;
            drop(ctx);
            all_distances.extend(chunk_distances);
        }
        Ok(all_distances)
    }

    /// 双线程流水线计算 L2 距离（Producer/Consumer 重叠）
    ///
    /// 使用 PipelineCore 双线程：Producer 切分数据，Consumer 批量计算。
    /// 相比 compute_chunked，数据切分与计算重叠。
    pub fn compute_pipelined(
        &self,
        query: &[f32],
        data: &[f32],
        dim: usize,
    ) -> Result<Vec<f32>, String> {
        let ctx = self.ctx.clone();
        let query_owned = query.to_vec();
        let results = PipelineCore::run(data, self.chunk_size, dim, move |chunk_data| {
            let ctx = ctx
                .lock()
                .map_err(|e| format!("GPU context mutex poisoned: {}", e))?;
            ctx.batch_distance_l2(&query_owned, chunk_data, dim)
        })?;
        // 展平结果
        let total = results.iter().map(|r| r.distances.len()).sum();
        let mut all = Vec::with_capacity(total);
        for r in results {
            all.extend(r.distances);
        }
        Ok(all)
    }
}

// 非 GPU feature 下提供纯算法占位（PipelineCore 仍可用）
#[cfg(not(feature = "gpu"))]
pub struct DualBufferPipeline {
    #[allow(dead_code)]
    chunk_size: usize,
}

#[cfg(not(feature = "gpu"))]
impl DualBufferPipeline {
    #[allow(dead_code)]
    pub fn new(chunk_size: usize) -> Self {
        Self { chunk_size }
    }

    #[allow(dead_code)]
    pub fn compute_chunked(
        &mut self,
        _query: &[f32],
        _data: &[f32],
        _dim: usize,
    ) -> Result<Vec<f32>, String> {
        Err("GPU feature not enabled".into())
    }
}
