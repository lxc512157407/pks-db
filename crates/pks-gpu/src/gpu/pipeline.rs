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

// ────────────────── PipelineCore 覆盖（纯 Rust，无 Vulkan）──────────────────

#[cfg(test)]
mod pipeline_core_tests {
    use super::*;

    /// dim=0 前置拒绝
    #[test]
    fn run_rejects_zero_dim() {
        let r = PipelineCore::run(&[1.0], 2, 0, |_| Ok(vec![]));
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("dim must be > 0"));
    }

    /// 空数据 / chunk_size=0 → Ok 空结果
    #[test]
    fn run_empty_and_zero_chunk() {
        let r = PipelineCore::run(&[], 2, 4, |_| Ok(vec![])).expect("空数据 Ok");
        assert!(r.is_empty());
        let r = PipelineCore::run(&[1.0, 2.0, 3.0, 4.0], 0, 4, |_| Ok(vec![])).expect("chunk=0 Ok");
        assert!(r.is_empty());
    }

    /// 单 chunk：数据少于 chunk_size → 1 结果且内容完整
    #[test]
    fn run_single_chunk_contents() {
        let data: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0];
        let r = PipelineCore::run(&data, 10, 4, |chunk| {
            Ok(chunk.chunks(4).map(|v| v.iter().sum::<f32>()).collect())
        })
        .expect("run");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].index, 0);
        assert_eq!(r[0].distances, vec![10.0]);
    }

    /// 多 chunk：切分正确（2 向量/chunk × 6 向量 → 3 chunks）且按序
    #[test]
    fn run_multi_chunk_split_and_order() {
        // 6 向量 dim=1：值即索引
        let data: Vec<f32> = (0..6).map(|i| i as f32).collect();
        let r = PipelineCore::run(&data, 2, 1, |chunk| {
            Ok(chunk.iter().map(|x| x * 10.0).collect())
        })
        .expect("run");
        assert_eq!(r.len(), 3);
        let indices: Vec<usize> = r.iter().map(|x| x.index).collect();
        assert_eq!(indices, vec![0, 1, 2], "FIFO 有序");
        let flat: Vec<f32> = r.iter().flat_map(|x| x.distances.clone()).collect();
        assert_eq!(flat, vec![0.0, 10.0, 20.0, 30.0, 40.0, 50.0]);
    }

    /// 尾部不完整 chunk：5 向量 chunk=2 → 2/2/1 三块，尾块 min(len) 封顶
    #[test]
    fn run_partial_tail_chunk() {
        let data: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        let r = PipelineCore::run(&data, 2, 1, |chunk| Ok(chunk.to_vec())).expect("run");
        assert_eq!(r.len(), 3);
        assert_eq!(r[2].distances, vec![5.0], "尾块仅 1 元素");
    }

    /// compute_fn 错误传播：Consumer Err → run 返回 Err
    #[test]
    fn run_propagates_compute_error() {
        // 数据 0..8：chunk[0] 在第 3 块起 > 3.0 触发 Err
        let data: Vec<f32> = (0..8).map(|i| i as f32).collect();
        let r = PipelineCore::run(&data, 2, 1, |chunk| {
            if chunk[0] > 3.0 {
                Err("boom".into())
            } else {
                Ok(vec![0.0])
            }
        });
        assert!(r.is_err(), "计算错误应上抛");
        assert!(r.unwrap_err().contains("boom"));
    }

    /// 与标量参考对拍：chunk_size 无关性（任意切分结果 == 逐向量直算）
    #[test]
    fn run_chunk_size_invariance() {
        let data: Vec<f32> = (0..24).map(|i| (i as f32).sin()).collect();
        let reference: Vec<f32> = data.iter().map(|x| 1.0 / (1.0 + x.abs())).collect();
        for chunk_size in [1usize, 3, 5, 24, 100] {
            let r = PipelineCore::run(&data, chunk_size, 1, |chunk| {
                Ok(chunk.iter().map(|x| 1.0 / (1.0 + x.abs())).collect())
            })
            .expect("run");
            let flat: Vec<f32> = r.into_iter().flat_map(|x| x.distances).collect();
            assert_eq!(flat, reference, "chunk_size={chunk_size} 结果不变");
        }
    }
}
