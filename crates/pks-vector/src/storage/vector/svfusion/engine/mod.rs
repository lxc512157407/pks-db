//! 实现成熟度: [Full]
use super::super::distance::{DistanceMetric, distance};
use super::super::hnsw::VectorId;
use super::async_prefetch::AsyncPrefetcher;
use super::types::{Device, SVFusionConfig, SVFusionData, SVFusionStats};
use super::vector_store::VectorStore;
/// SVFusionEngine 核心实现
use std::collections::HashMap;
use std::path::PathBuf;

/// SVFusion 多设备距离计算策略引擎
///
/// 实现说明（W12 更新）：
/// - **GPU 路径**：已接入真实 Vulkan Compute Shader（`storage::gpu::public_api::batch_distance`），
///   在 `gpu_available=true` 且 `feature="gpu"` 编译时走真实 GPU dispatch；无 GPU 时自动回退 CPU。
/// - **CPU 路径**：标量 SIMD 友好循环，`distance()` 函数。
/// - **Disk 路径**：真实异步 Disk I/O（`VectorStore` + tokio），
///   当 `ssd_available=true` 时启用持久化存储，支持异步预取和批量读取。

pub struct SVFusionEngine {
    pub(crate) data: SVFusionData,
    /// 异步预取器（W12 新增，仅当 ssd_available=true 时初始化）
    prefetcher: Option<AsyncPrefetcher>,
    /// 向量持久化存储（W12 新增，当 store_path 存在时启用真实 Disk I/O）
    vector_store: Option<VectorStore>,
    /// 存储路径（用于延迟初始化 VectorStore）
    store_path: Option<PathBuf>,
}

mod search;

impl SVFusionEngine {
    pub fn new(config: SVFusionConfig) -> Self {
        // W12: 当 ssd_available 时初始化异步预取器
        let prefetcher = if config.ssd_available {
            Some(AsyncPrefetcher::new(
                64,  // 预取窗口大小
                100, // 预取延迟阈值（微秒）
            ))
        } else {
            None
        };

        Self {
            data: SVFusionData {
                config,
                vectors: HashMap::new(),
                stats: SVFusionStats::default(),
            },
            prefetcher,
            vector_store: None,
            store_path: None,
        }
    }

    /// 初始化持久化存储路径（W12 新增）
    ///
    /// 调用此方法后，Disk 路径将使用真实的异步 Disk I/O
    pub async fn init_store(&mut self, path: impl Into<PathBuf>) -> Result<(), std::io::Error> {
        let path = path.into();

        // 检查文件是否已存在
        if path.exists() {
            self.vector_store = Some(VectorStore::open(&path).await?);
        } else {
            self.vector_store = Some(VectorStore::create(&path, self.data.config.dim).await?);
        }

        self.store_path = Some(path);
        Ok(())
    }

    /// 持久化所有内存向量到磁盘
    pub async fn persist_all(&mut self) -> Result<(), std::io::Error> {
        if let Some(path) = &self.store_path {
            // 创建临时存储并写入所有向量
            let mut temp_store =
                VectorStore::create(path.with_extension("svf.tmp"), self.data.config.dim).await?;
            for (id, vector) in &self.data.vectors {
                temp_store.put(*id, vector).await?;
            }
            temp_store.close().await?;

            // 重命名为最终文件
            tokio::fs::rename(path.with_extension("svf.tmp"), path).await?;

            // 重新打开存储
            self.vector_store = Some(VectorStore::open(path).await?);
        }
        Ok(())
    }

    /// 插入向量
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        self.data.vectors.insert(id, vector);
    }

    /// 获取统计
    pub fn stats(&self) -> &SVFusionStats {
        &self.data.stats
    }
    /// 获取配置
    pub fn config(&self) -> &SVFusionConfig {
        &self.data.config
    }

    /// 获取 VectorStore 信息（维度和向量数量）
    pub fn store_info(&self) -> Option<(usize, u64)> {
        self.vector_store.as_ref().map(|s| s.info())
    }

    /// 批量读取向量（真实异步 Disk I/O）
    pub async fn get_batch_from_store(
        &self,
        ids: &[VectorId],
    ) -> Result<HashMap<VectorId, Vec<f32>>, std::io::Error> {
        if let Some(store) = &self.vector_store {
            store.get_batch(ids).await
        } else {
            Err(std::io::Error::other("VectorStore not initialized"))
        }
    }

    /// 清空预取缓存
    pub async fn clear_prefetch_cache(&self) {
        if let Some(prefetcher) = &self.prefetcher {
            prefetcher.clear_cache().await;
        }
    }

    /// 获取预取器统计
    pub async fn prefetch_stats(&self) -> Option<super::async_prefetch::PrefetchStats> {
        if let Some(prefetcher) = &self.prefetcher {
            Some(prefetcher.stats().await)
        } else {
            None
        }
    }

    /// 获取预取缓存大小
    pub async fn prefetch_cache_size(&self) -> usize {
        if let Some(prefetcher) = &self.prefetcher {
            prefetcher.cache_size().await
        } else {
            0
        }
    }
}

#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod gpu_topk_wiring_tests;

