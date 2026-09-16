//! SVFusion 异步预取模块（W12 实现）
//!
//! 实现成熟度: [Full]
//!
//! 提供真正的 tokio 异步预取框架：
//! - 预取窗口管理（提前读取下一批向量）
//! - 批量异步读取（真实 VectorStore Disk I/O）
//! - 预取缓存（避免重复读取）
//! - 已集成 SVFusionEngine Disk 路径

use super::super::hnsw::VectorId;
use super::vector_store::VectorStore;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// 异步预取器
///
/// 核心思想：
/// - 维护一个预取窗口（prefetch_window），提前读取下一批向量
/// - 使用 VectorStore 真实异步 Disk I/O
/// - 预取结果缓存（prefetch_cache），避免重复读取
#[derive(Clone)]
pub struct AsyncPrefetcher {
    /// 预取窗口大小（每次预取向量数）
    prefetch_window: usize,
    /// 预取缓存（VectorId → 向量数据）
    prefetch_cache: Arc<RwLock<HashMap<VectorId, Vec<f32>>>>,
    /// 预取统计
    stats: Arc<RwLock<PrefetchStats>>,
}

/// 预取统计
#[derive(Debug, Clone, Default)]
pub struct PrefetchStats {
    /// 预取次数
    pub prefetch_count: usize,
    /// 缓存命中次数
    pub cache_hit_count: usize,
    /// 缓存未命中次数
    pub cache_miss_count: usize,
    /// 总预取向量数
    pub total_prefetched_vectors: usize,
}

impl AsyncPrefetcher {
    /// 创建新的异步预取器
    ///
    /// 参数：
    /// - prefetch_window: 预取窗口大小（建议 32-256）
    pub fn new(prefetch_window: usize, _disk_io_latency_us: u64) -> Self {
        Self {
            prefetch_window,
            prefetch_cache: Arc::new(RwLock::new(HashMap::new())),
            stats: Arc::new(RwLock::new(PrefetchStats::default())),
        }
    }

    /// 异步预取向量批次（真实 VectorStore Disk I/O）
    ///
    /// 流程：
    /// 1. 检查缓存，已缓存的向量直接返回
    /// 2. 未缓存的向量从 VectorStore 异步读取
    /// 3. 更新预取统计
    ///
    /// 返回：成功预取向量数
    pub async fn prefetch_from_store(
        &self,
        store: &VectorStore,
        candidate_ids: &[VectorId],
    ) -> usize {
        let start = std::time::Instant::now();
        let cache = self.prefetch_cache.write().await;
        let mut stats = self.stats.write().await;

        let mut prefetched = 0;
        let window = self.prefetch_window.min(candidate_ids.len());

        // 收集需要预取的 ID（未在缓存中的）
        let ids_to_fetch: Vec<VectorId> = candidate_ids
            .iter()
            .take(window)
            .filter(|id| {
                if cache.contains_key(id) {
                    stats.cache_hit_count += 1;
                    false
                } else {
                    stats.cache_miss_count += 1;
                    true
                }
            })
            .copied()
            .collect();

        drop(cache);
        drop(stats);

        // 从 VectorStore 真实异步读取
        if !ids_to_fetch.is_empty() {
            match store.get_batch(&ids_to_fetch).await {
                Ok(vectors) => {
                    prefetched = vectors.len();
                    let mut cache = self.prefetch_cache.write().await;
                    cache.extend(vectors);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "AsyncPrefetcher: VectorStore read failed");
                }
            }
        }

        let mut stats = self.stats.write().await;
        stats.prefetch_count += 1;
        stats.total_prefetched_vectors += prefetched;

        let elapsed = start.elapsed();
        tracing::debug!(
            prefetch_count = prefetched,
            window,
            latency_us = elapsed.as_micros(),
            "async_prefetch_from_store completed"
        );

        prefetched
    }

    /// 从预取缓存获取向量（同步接口）
    ///
    /// 返回：向量数据（如果存在）
    pub fn get_cached(&self, id: VectorId) -> Option<Vec<f32>> {
        if let Ok(cache) = self.prefetch_cache.try_read() {
            cache.get(&id).cloned()
        } else {
            None
        }
    }

    /// 清空预取缓存（切换查询时调用）
    pub async fn clear_cache(&self) {
        let mut cache = self.prefetch_cache.write().await;
        cache.clear();
    }

    /// 获取预取统计（快照）
    pub async fn stats(&self) -> PrefetchStats {
        let stats = self.stats.read().await;
        stats.clone()
    }

    /// 缓存大小（当前缓存向量数）
    pub async fn cache_size(&self) -> usize {
        let cache = self.prefetch_cache.read().await;
        cache.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    #[tokio::test]
    async fn test_prefetcher_creation() {
        let prefetcher = AsyncPrefetcher::new(64, 100);
        assert_eq!(prefetcher.prefetch_window, 64);
        assert_eq!(prefetcher.cache_size().await, 0);
    }

    #[tokio::test]
    async fn test_prefetch_from_store() {
        let tempfile = NamedTempFile::new().unwrap();
        let path = tempfile.path().with_extension("svf");
        let dim = 3;

        // 创建 VectorStore 并写入测试数据
        let mut store = VectorStore::create(&path, dim).await.unwrap();
        store.put(1, &[0.1, 0.2, 0.3]).await.unwrap();
        store.put(2, &[0.4, 0.5, 0.6]).await.unwrap();
        store.put(3, &[0.7, 0.8, 0.9]).await.unwrap();
        store.close().await.unwrap();

        // 重新打开 VectorStore
        let store = VectorStore::open(&path).await.unwrap();

        // 测试预取
        let prefetcher = AsyncPrefetcher::new(4, 50);
        let candidates = vec![1, 2, 3];
        let prefetched = prefetcher.prefetch_from_store(&store, &candidates).await;

        assert_eq!(prefetched, 3);
        assert_eq!(prefetcher.cache_size().await, 3);

        // 验证缓存数据
        let cached = prefetcher.get_cached(1);
        assert_eq!(cached, Some(vec![0.1, 0.2, 0.3]));
    }

    #[tokio::test]
    async fn test_cache_hit() {
        let tempfile = NamedTempFile::new().unwrap();
        let path = tempfile.path().with_extension("svf");
        let dim = 3;

        let mut store = VectorStore::create(&path, dim).await.unwrap();
        store.put(1, &[0.1, 0.2, 0.3]).await.unwrap();
        store.close().await.unwrap();

        let store = VectorStore::open(&path).await.unwrap();
        let prefetcher = AsyncPrefetcher::new(4, 50);
        let candidates = vec![1];

        // 第一次预取
        prefetcher.prefetch_from_store(&store, &candidates).await;

        // 第二次预取应该命中缓存
        let stats_before = prefetcher.stats().await;
        prefetcher.prefetch_from_store(&store, &candidates).await;
        let stats_after = prefetcher.stats().await;

        assert_eq!(
            stats_after.cache_hit_count,
            stats_before.cache_hit_count + 1
        );
    }

    #[tokio::test]
    async fn test_clear_cache() {
        let tempfile = NamedTempFile::new().unwrap();
        let path = tempfile.path().with_extension("svf");
        let dim = 3;

        let mut store = VectorStore::create(&path, dim).await.unwrap();
        store.put(1, &[0.1, 0.2, 0.3]).await.unwrap();
        store.close().await.unwrap();

        let store = VectorStore::open(&path).await.unwrap();
        let prefetcher = AsyncPrefetcher::new(4, 50);
        let candidates = vec![1];

        prefetcher.prefetch_from_store(&store, &candidates).await;
        assert_eq!(prefetcher.cache_size().await, 1);

        prefetcher.clear_cache().await;
        assert_eq!(prefetcher.cache_size().await, 0);
    }

    #[tokio::test]
    async fn test_stats_aggregation() {
        let tempfile = NamedTempFile::new().unwrap();
        let path = tempfile.path().with_extension("svf");
        let dim = 1;

        let mut store = VectorStore::create(&path, dim).await.unwrap();
        store.put(1, &[0.1]).await.unwrap();
        store.put(2, &[0.2]).await.unwrap();
        store.close().await.unwrap();

        let store = VectorStore::open(&path).await.unwrap();
        let prefetcher = AsyncPrefetcher::new(4, 50);
        let candidates = vec![1, 2];

        prefetcher.prefetch_from_store(&store, &candidates).await;

        let stats = prefetcher.stats().await;
        assert_eq!(stats.prefetch_count, 1);
        assert_eq!(stats.total_prefetched_vectors, 2);
        assert_eq!(stats.cache_miss_count, 2);
        assert_eq!(stats.cache_hit_count, 0);
    }
}

