/// 多引擎向量搜索路由器 — 搜索操作
use super::super::hnsw::VectorId;
use super::super::quake_adaptive::IndexCandidate;
use super::adaptive::EngineType;
use super::router_core::VectorEngineRouter;

impl VectorEngineRouter {
    /// 搜索 top-K（自动选择引擎）
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let (utune_choice, _is_explore) = if self.ivf_pq_trained {
            // IVF-PQ 引擎可用时，使用分区感知选择（Quake）
            self.utune.write().unwrap().select_partition_aware(&self.quake)
        } else {
            self.utune.write().unwrap().select()
        };
        let utune_engine = match utune_choice {
            IndexCandidate::Hnsw => EngineType::Hnsw,
            IndexCandidate::IvfPq => EngineType::IvfPq,
            IndexCandidate::Flat => EngineType::Hnsw,
        };
        let effective_engine = if utune_engine == EngineType::IvfPq && self.ivf_pq_trained {
            EngineType::IvfPq
        } else if utune_engine == EngineType::Hnsw {
            EngineType::Hnsw
        } else {
            self.active_engine
        };
        // 输出 Quake 分区统计信息（调用 partition_stats 构造并读取 PartitionStats 各字段）
        let quake_stats = self.quake.partition_stats();
        // 读取所有 PartitionStats 字段用于分区热度汇总
        let total_queries: u64 = quake_stats.iter().map(|s| s.query_count).sum();
        let total_vectors: usize = quake_stats.iter().map(|s| s.vector_count).sum();
        let max_distance = quake_stats.iter().map(|s| s.avg_distance).fold(0.0f32, f32::max);
        let hot_pid = quake_stats.iter().max_by_key(|s| s.query_count).map(|s| s.partition_id).unwrap_or(0);
        let latest_query = quake_stats.iter().map(|s| s.last_query_time).max().unwrap_or(0);
        tracing::debug!(
            partition_count = quake_stats.len(),
            total_queries,
            total_vectors,
            max_distance,
            hot_partition_id = hot_pid,
            latest_query_time = latest_query,
            selected_engine = ?effective_engine,
            "quake 分区统计与引擎选择"
        );
        let start = std::time::Instant::now();
        let results = match effective_engine {
            EngineType::Hnsw => {
                let total = self.hnsw.len();
                if total >= self.config.auto_pq_threshold && self.hnsw.is_pq_enabled() {
                    self.hnsw.search_with_rerank(query, k)
                } else {
                    self.hnsw.search(query, k)
                }
            }
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq { ivf.search(query, k) } else { self.hnsw.search(query, k) }
            }
        };
        let latency_us = start.elapsed().as_micros() as u64;
        let recall_est = if results.len() >= k { 0.95 } else if results.is_empty() { 0.0 } else { results.len() as f32 / k as f32 };
        self.utune.write().unwrap().record_result(utune_choice, latency_us, recall_est);
        results
    }

    /// 智能过滤搜索
    pub fn search_filtered<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where F: Fn(VectorId) -> bool {
        let total = self.hnsw.len();
        let use_favor = total >= self.config.favor_threshold;
        match self.active_engine {
            EngineType::Hnsw => {
                if use_favor { self.hnsw.search_filtered(query, k, filter) }
                else { let candidates = self.hnsw.search(query, k * 5); let mut result: Vec<(VectorId, f32)> = candidates.into_iter().filter(|(id, _)| filter(*id)).collect(); result.truncate(k); result }
            }
            EngineType::IvfPq => { let candidates = self.search(query, k * 5); let mut result: Vec<(VectorId, f32)> = candidates.into_iter().filter(|(id, _)| filter(*id)).collect(); result.truncate(k); result }
        }
    }

    /// 批量搜索
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        if queries.is_empty() { return vec![]; }
        if queries.len() < self.config.gpu_batch_threshold { return queries.iter().map(|q| self.search(q, k)).collect(); }
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.batch_search(queries, k),
            EngineType::IvfPq => { if let Some(ref ivf) = self.ivf_pq { ivf.batch_search(queries, k) } else { self.hnsw.batch_search(queries, k) } }
        }
    }

    /// DABS 距离自适应搜索（NeurIPS 2025）
    pub fn search_adaptive(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs(query, k),
            EngineType::IvfPq => { if let Some(ref ivf) = self.ivf_pq { ivf.search_tribase(query, k) } else { self.hnsw.search_dabs(query, k) } }
        }
    }

    /// DABS 过滤搜索
    pub fn search_adaptive_filtered<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where F: Fn(VectorId) -> bool {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs_filtered(query, k, filter),
            EngineType::IvfPq => { let candidates = self.search_adaptive(query, k * 5); let mut result: Vec<(VectorId, f32)> = candidates.into_iter().filter(|(id, _)| filter(*id)).collect(); result.truncate(k); result }
        }
    }

    /// P18: NaviX 自适应过滤搜索（VLDB 2025）
    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where F: Fn(VectorId) -> bool {
        self.hnsw.search_navi_x(query, k, filter)
    }

    /// P19: Norm-Adaptive MIPS 搜索（SIGMOD 2026）
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_mips(query, k)
    }
}
