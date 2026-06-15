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
            let quake_guard = self.quake.read().unwrap();
            self.utune
                .write()
                .unwrap()
                .select_partition_aware(&quake_guard)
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
        let quake_stats = self.quake.read().unwrap().partition_stats();
        // 读取所有 PartitionStats 字段用于分区热度汇总
        let total_queries: u64 = quake_stats.iter().map(|s| s.query_count).sum();
        let total_vectors: usize = quake_stats.iter().map(|s| s.vector_count).sum();
        let max_distance = quake_stats
            .iter()
            .map(|s| s.avg_distance)
            .fold(0.0f32, f32::max);
        let hot_pid = quake_stats
            .iter()
            .max_by_key(|s| s.query_count)
            .map(|s| s.partition_id)
            .unwrap_or(0);
        let latest_query = quake_stats
            .iter()
            .map(|s| s.last_query_time)
            .max()
            .unwrap_or(0);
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
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search(query, k)
                } else {
                    self.hnsw.search(query, k)
                }
            }
        };
        let latency_us = start.elapsed().as_micros() as u64;
        // A28: 动态召回率估计 — 基础值随引擎类型、结果数、k 的关系调整
        // HNSW 通常召回更高 (base 0.92)，IVF-PQ 略低 (base 0.85)
        let engine_base = match effective_engine {
            EngineType::Hnsw => 0.92,
            EngineType::IvfPq => 0.85,
        };
        let result_ratio = results.len() as f32 / k.max(1) as f32;
        let recall_est = if results.is_empty() {
            0.0
        } else if result_ratio >= 1.0 {
            // 返回了 >= k 个结果：基础值 + 超额奖励（最多 +0.08）
            (engine_base + (result_ratio - 1.0).min(0.2) * 0.4).min(1.0)
        } else {
            // 返回不足 k 个结果：按比例缩放
            engine_base * result_ratio
        };
        self.utune
            .write()
            .unwrap()
            .record_result(utune_choice, latency_us, recall_est);
        // Quake 分区统计：记录本次查询到路由分区
        // HNSW 搜索归入分区 0，IVF-PQ 搜索归入分区 1
        let partition_id = match effective_engine {
            EngineType::IvfPq => 1,
            _ => 0,
        };
        let time_tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.quake
            .write()
            .unwrap()
            .record_query(partition_id, time_tick);
        results
    }

    /// 搜索 top-K（支持 ef_search 覆盖，用于自学习参数回灌）
    ///
    /// 当 ef_search 为 Some 时，HNSW 引擎使用指定 ef 而非 Ada-ef 动态计算。
    /// IVF-PQ 引擎忽略 ef_search（已有 nprobe 机制）。
    pub fn search_with_ef(
        &self,
        query: &[f32],
        k: usize,
        ef_search: Option<usize>,
    ) -> Vec<(VectorId, f32)> {
        match ef_search {
            Some(ef) if ef > 0 => match self.active_engine {
                EngineType::Hnsw => self.hnsw.search_with_ef(query, k, ef),
                _ => self.search(query, k),
            },
            _ => self.search(query, k),
        }
    }

    /// 智能过滤搜索
    pub fn search_filtered<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let total = self.hnsw.len();
        let use_favor = total >= self.config.favor_threshold;
        match self.active_engine {
            EngineType::Hnsw => {
                if use_favor {
                    self.hnsw.search_filtered(query, k, filter)
                } else {
                    let candidates = self.hnsw.search(query, k * 5);
                    let mut result: Vec<(VectorId, f32)> = candidates
                        .into_iter()
                        .filter(|(id, _)| filter(*id))
                        .collect();
                    result.truncate(k);
                    result
                }
            }
            EngineType::IvfPq => {
                let candidates = self.search(query, k * 5);
                let mut result: Vec<(VectorId, f32)> = candidates
                    .into_iter()
                    .filter(|(id, _)| filter(*id))
                    .collect();
                result.truncate(k);
                result
            }
        }
    }

    /// 批量搜索
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        if queries.is_empty() {
            return vec![];
        }
        if queries.len() < self.config.gpu_batch_threshold {
            return queries.iter().map(|q| self.search(q, k)).collect();
        }
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.batch_search(queries, k),
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.batch_search(queries, k)
                } else {
                    self.hnsw.batch_search(queries, k)
                }
            }
        }
    }

    /// DABS 距离自适应搜索（NeurIPS 2025）
    pub fn search_adaptive(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs(query, k),
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search_tribase(query, k)
                } else {
                    self.hnsw.search_dabs(query, k)
                }
            }
        }
    }

    /// DABS 过滤搜索
    pub fn search_adaptive_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        match self.active_engine {
            EngineType::Hnsw => self.hnsw.search_dabs_filtered(query, k, filter),
            EngineType::IvfPq => {
                let candidates = self.search_adaptive(query, k * 5);
                let mut result: Vec<(VectorId, f32)> = candidates
                    .into_iter()
                    .filter(|(id, _)| filter(*id))
                    .collect();
                result.truncate(k);
                result
            }
        }
    }

    /// P18: NaviX 自适应过滤搜索（VLDB 2025）
    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        self.hnsw.search_navi_x(query, k, filter)
    }

    /// P19: Norm-Adaptive MIPS 搜索（SIGMOD 2026）
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_mips(query, k)
    }

    /// LEANN 低存储搜索（MLSys 2026）
    ///
    /// 轻量级 ANN 搜索，存储开销极低，适合嵌入式场景
    pub fn search_leann(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_leann(query, k)
    }

    /// SHG 层级快捷导航搜索（VLDB 2025）
    ///
    /// Shortcut-Hierarchy Graph，通过预建快捷路径加速图导航
    pub fn search_shg(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_shg(query, k)
    }

    /// CrackIVF 冷启动裂变搜索（VLDB 2025）
    ///
    /// 查询驱动的自适应分区搜索，零索引初始化时间。
    /// 每次搜索后自动"裂开"空间，逐步优化分区。
    pub fn search_crack_ivf(&mut self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if let Some(ref mut ci) = self.crack_ivf {
            ci.search(query, k)
        } else {
            self.search(query, k)
        }
    }
}
