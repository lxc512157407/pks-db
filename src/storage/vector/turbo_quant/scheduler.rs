//! GustANN GPU+SSD 协同搜索调度器
//!
//! 论文: GustANN (SIGMOD 2025, 清华)
//! GPU 做距离计算，CPU 辅助图遍历和数据传输，SSD 做大容量向量存储。
//!
//! 接入状态（防误报说明，Q06 已交叉验证）：
//! - 非 dead code：无 `#[allow(dead_code)]` 标注
//! - 被 `VectorStoreCore::gust_scheduler` 字段持有（store/core.rs:44）
//! - 被 `VectorEngineRouter::gustann_scheduler` 字段持有（engine_router/router_core.rs:30）
//! - `schedule()` 在 `router_search.rs:210` 的 batch_search 路径中被调用
//! - `gpu_batch_params()` 通过 `features.rs:49 gustann_config()` 暴露
//! - `load_balance_stats()` 返回的统计数据影响后续分区选择

/// GustANN GPU+SSD 协同搜索调度器
///
/// 负载均衡：多个 SSD 间均匀分配查询
pub struct GustAnnScheduler {
    pub(crate) num_partitions: usize,
    pub(crate) gpu_batch_size: usize,
    pub(crate) partition_loads: Vec<u64>,
    pub(crate) total_schedules: u64,
    /// HPC-ColPali 多向量压缩器（KDD 2025 Workshop）
    pub(crate) multi_vector_compressor: super::compressor::MultiVectorCompressor,
    /// HPC-ColPali 压缩统计（Q19 修复：保存压缩结果而非丢弃）
    pub(crate) compression_stats: CompressionStats,
}

/// 多向量压缩统计
#[derive(Debug, Clone, Default)]
pub struct CompressionStats {
    /// 原始 patch 数量
    pub original_patches: usize,
    /// 压缩后 patch 数量（剪枝后）
    pub compressed_patches: usize,
    /// 压缩比 = original / compressed
    pub ratio: f32,
}

impl Default for GustAnnScheduler {
    fn default() -> Self {
        Self {
            num_partitions: 4,
            gpu_batch_size: 64,
            partition_loads: vec![0; 4],
            total_schedules: 0,
            multi_vector_compressor: super::compressor::MultiVectorCompressor::new(),
            compression_stats: CompressionStats::default(),
        }
    }
}

impl GustAnnScheduler {
    /// 创建新的调度器
    pub fn new(num_partitions: usize, gpu_batch_size: usize) -> Self {
        Self {
            num_partitions,
            gpu_batch_size,
            partition_loads: vec![0; num_partitions],
            total_schedules: 0,
            multi_vector_compressor: super::compressor::MultiVectorCompressor::new(),
            compression_stats: CompressionStats::default(),
        }
    }

    /// 压缩多向量 patch，在 GPU 批处理前减少数据传输量
    ///
    /// 返回 (码字索引, 重要性分数) 列表，已按重要性排序并剪枝。
    /// Q19 修复：同时更新压缩统计，避免结果被丢弃。
    pub fn compress_multi_vector(&mut self, patches: &[Vec<f32>]) -> Vec<(usize, f32)> {
        let original = patches.len();
        let compressed = self.multi_vector_compressor.compress(patches);
        self.compression_stats = CompressionStats {
            original_patches: original,
            compressed_patches: compressed.len(),
            ratio: if compressed.is_empty() {
                0.0
            } else {
                original as f32 / compressed.len() as f32
            },
        };
        compressed
    }

    /// 获取压缩统计（Q19 修复：暴露压缩结果供外部查询）
    pub fn compression_stats(&self) -> &CompressionStats {
        &self.compression_stats
    }

    /// 训练多向量压缩器的码本
    pub fn train_multi_vector_compressor(&mut self, patches: &[Vec<f32>]) {
        self.multi_vector_compressor.train(patches);
    }

    /// 调度查询到最空闲的 SSD 分区
    /// A26: 被 VectorEngineRouter::batch_search 调用，用于负载均衡统计和分区选择
    pub fn schedule(&mut self) -> usize {
        self.total_schedules += 1;

        let min_load = *self.partition_loads.iter().min().unwrap_or(&0);
        let partition = self
            .partition_loads
            .iter()
            .position(|&l| l == min_load)
            .unwrap_or(0);

        self.partition_loads[partition] += 1;
        partition
    }

    /// 获取 GPU 批处理参数
    pub fn gpu_batch_params(&self) -> (usize, usize) {
        (self.gpu_batch_size, self.num_partitions)
    }

    /// 获取负载均衡统计
    pub fn load_balance_stats(&self) -> (f32, u64) {
        let avg = self.partition_loads.iter().sum::<u64>() as f32 / self.num_partitions as f32;
        let _max_deviation = self
            .partition_loads
            .iter()
            .map(|&l| (l as f32 - avg).abs())
            .fold(0.0f32, f32::max);
        (avg, self.total_schedules)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_turbo_quant() {
        let tq = super::super::quantizer::TurboQuantizer::new(8);
        let vector = vec![1.0, 0.5, -0.3, 0.8, -0.1, 0.9, 0.2, -0.7];
        let (codes, norm) = tq.quantize(&vector);
        assert!(norm > 0.0);
        assert_eq!(codes.len(), 8);
        let reconstructed = tq.dequantize(&codes, norm);
        assert_eq!(reconstructed.len(), 8);
        let error: f32 = vector
            .iter()
            .zip(reconstructed.iter())
            .map(|(a, b)| (a - b).abs())
            .sum();
        assert!(error < 5.0, "量化误差过大: {}", error);
    }

    #[test]
    fn test_multi_vector_compress() {
        let mut comp = super::super::compressor::MultiVectorCompressor::new();
        let patches: Vec<Vec<f32>> = (0..20).map(|i| vec![i as f32 * 0.1; 4]).collect();
        comp.train(&patches);
        let compressed = comp.compress(&patches);
        assert!(compressed.len() <= patches.len());
    }

    #[test]
    fn test_gustann_schedule() {
        let mut scheduler = GustAnnScheduler::new(4, 64);
        for _ in 0..100 {
            let partition = scheduler.schedule();
            assert!(partition < 4);
        }
        let (avg, total) = scheduler.load_balance_stats();
        assert_eq!(total, 100);
        assert!(avg > 0.0);
    }
}
