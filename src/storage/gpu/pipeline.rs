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
                    data: producer_data[start..end].to_vec(),
                };
                // send 失败表示 Consumer 已退出
                if tx.send(chunk).is_err() {
                    break;
                }
            }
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
        producer_handle.join().map_err(|_| "Producer 线程 panic".to_string())?;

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
    ctx: std::sync::Arc<GpuContext>,
    /// 每块最大向量数
    chunk_size: usize,
}

#[cfg(feature = "gpu")]
impl DualBufferPipeline {
    /// 创建双缓冲流水线
    pub fn new(ctx: std::sync::Arc<GpuContext>, chunk_size: usize) -> Self {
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
        Err("GPU feature 未启用".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PipelineCore：空数据返回空结果
    #[test]
    fn test_pipeline_empty_data() {
        let results = PipelineCore::run(&[], 1024, 64, |_chunk| Ok(vec![])).unwrap();
        assert!(results.is_empty());
    }

    /// PipelineCore：正确切分 chunk
    #[test]
    fn test_pipeline_chunks_correct_count() {
        // 10 个向量，dim=2，chunk_size=4 → 3 chunks (4+4+2)
        let data: Vec<f32> = (0..20).map(|i| i as f32).collect();
        let results = PipelineCore::run(&data, 4, 2, |chunk| {
            Ok(vec![chunk.len() as f32])
        })
        .unwrap();
        assert_eq!(results.len(), 3);
        // chunk 0: 4 vecs * 2 dim = 8 elements
        // chunk 1: 4 vecs * 2 dim = 8 elements
        // chunk 2: 2 vecs * 2 dim = 4 elements
        assert_eq!(results[0].distances, vec![8.0]);
        assert_eq!(results[1].distances, vec![8.0]);
        assert_eq!(results[2].distances, vec![4.0]);
    }

    /// PipelineCore：结果按序排列
    #[test]
    fn test_pipeline_results_ordered() {
        let data: Vec<f32> = (0..100).map(|i| i as f32).collect();
        let results = PipelineCore::run(&data, 5, 2, |chunk| {
            Ok(vec![chunk[0]]) // 返回每个 chunk 的第一个元素
        })
        .unwrap();
        assert_eq!(results.len(), 10);
        for (i, r) in results.iter().enumerate() {
            assert_eq!(r.index, i, "结果应按 chunk 序排序");
        }
    }

    /// PipelineCore：chunk_size=1 极端情况
    #[test]
    fn test_pipeline_chunk_size_1() {
        let data: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0]; // 2 vecs dim=2
        let results = PipelineCore::run(&data, 1, 2, |chunk| Ok(vec![chunk[0]])).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].distances, vec![1.0]);
        assert_eq!(results[1].distances, vec![3.0]);
    }

    /// PipelineCore：compute_fn 错误正确传播
    #[test]
    fn test_pipeline_error_propagation() {
        let data: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0];
        let result = PipelineCore::run(&data, 1, 2, |_chunk| Err("compute error".into()));
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("compute error"));
    }

    /// PipelineCore：大数据集正确处理（100 chunks）
    #[test]
    fn test_pipeline_large_dataset() {
        let total = 1000;
        let dim = 4;
        let data: Vec<f32> = (0..(total * dim)).map(|i| i as f32).collect();
        let results = PipelineCore::run(&data, 10, dim, move |chunk| {
            let count = chunk.len() / dim;
            Ok(vec![count as f32; count])
        })
        .unwrap();
        assert_eq!(results.len(), 100);
        let total_distances: usize = results.iter().map(|r| r.distances.len()).sum();
        assert_eq!(total_distances, total);
    }

    /// PipelineCore：不均匀尾部 chunk
    #[test]
    fn test_pipeline_uneven_tail() {
        // 25 vecs, dim=1, chunk_size=10 → 3 chunks (10+10+5)
        let data: Vec<f32> = (0..25).map(|i| i as f32).collect();
        let results = PipelineCore::run(&data, 10, 1, |chunk| {
            Ok(vec![chunk.len() as f32])
        })
        .unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].distances, vec![10.0]);
        assert_eq!(results[1].distances, vec![10.0]);
        assert_eq!(results[2].distances, vec![5.0]);
    }
}
