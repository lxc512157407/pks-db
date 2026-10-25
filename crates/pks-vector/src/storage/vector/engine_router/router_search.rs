//! 实现成熟度: [Partial]
/// 多引擎向量搜索路由器 — 搜索操作
use super::super::hnsw::VectorId;
use super::super::quake_adaptive::IndexCandidate;
use super::adaptive::EngineType;
use super::router_core::VectorEngineRouter;

impl VectorEngineRouter {
    /// 搜索 top-K（自动选择引擎）
    ///
    /// 编排逻辑（满足铁律 3）：引擎选择、搜索执行、统计更新分别委托给
    /// `select_utune_engine` / `run_engine_search` / `finalize_search_stats`，
    /// 本函数只负责串联流程。
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let (effective_engine, utune_choice) = self.select_utune_engine();
        self.log_quake_stats_debug(effective_engine);
        let start = std::time::Instant::now();
        let results = self.run_engine_search(effective_engine, query, k);
        let latency_us = start.elapsed().as_micros() as u64;
        self.finalize_search_stats(effective_engine, utune_choice, &results, k, latency_us);
        results
    }

    /// 精简搜索（桥接热路径专用）：跳过 UTune 引擎选择写锁、Quake 分区统计写锁与
    /// 动态召回估计，直接用激活引擎执行核心遍历。自适应学习对「高频独立查询」无收益，
    /// 而 `search()` 每查询取两道写锁（`utune.write` / `quake.write`）+ 召回估计是纯热路径
    /// 开销。SQL KNN 桥接等每次查询相互独立、且不需要逐查询自适应的场景，直连此路径。
    ///
    /// 注意：与 `search()` 的 HNSW 执行路径逐位一致（`run_engine_search` 同一分支），
    /// 仅省略自适应簿记；召回由 HNSW 自身 ef（Ada-ef 默认）决定，不受影响。
    pub fn search_lean(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let effective = self.resolve_effective_engine(self.active_engine);
        self.run_engine_search(effective, query, k)
    }

    /// 通过 UTune 选择生效引擎与候选索引（partition-aware 或普通 select）
    fn select_utune_engine(&self) -> (EngineType, IndexCandidate) {
        // H43: select 需要 &mut self 更新 total_selections/epsilon，
        // 但临时 MutexGuard 在 select() 返回后立即释放，不持有锁做搜索。
        let (utune_choice, _is_explore) = if self.ivf_pq_trained {
            let quake_guard = self.quake.read();
            self.utune.write().select_partition_aware(&quake_guard)
        } else {
            self.utune.write().select()
        };
        let utune_engine = match utune_choice {
            IndexCandidate::Hnsw => EngineType::Hnsw,
            IndexCandidate::IvfPq => EngineType::IvfPq,
            IndexCandidate::Flat => EngineType::Hnsw,
        };
        let effective_engine = self.resolve_effective_engine(utune_engine);
        (effective_engine, utune_choice)
    }

    /// 根据 utune 引擎与 IVF-PQ 训练状态解析最终生效引擎
    fn resolve_effective_engine(&self, utune_engine: EngineType) -> EngineType {
        if utune_engine == EngineType::IvfPq && self.ivf_pq_trained {
            EngineType::IvfPq
        } else if utune_engine == EngineType::Hnsw {
            EngineType::Hnsw
        } else {
            self.active_engine
        }
    }

    /// Debug 模式下输出 quake 分区统计与引擎选择日志
    /// L24: quake_stats 仅用于 debug 日志，Release 模式下跳过计算避免热路径开销
    #[cfg(debug_assertions)]
    fn log_quake_stats_debug(&self, effective_engine: EngineType) {
        let quake_stats = self.quake.read().partition_stats();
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
            "quake partition statistics and engine selection"
        );
    }

    #[cfg(not(debug_assertions))]
    fn log_quake_stats_debug(&self, _effective_engine: EngineType) {}

    /// 执行指定引擎的 top-K 搜索（HNSW 自动 PQ 重排 / 预算控制；IVF-PQ 回退）
    fn run_engine_search(
        &self,
        effective_engine: EngineType,
        query: &[f32],
        k: usize,
    ) -> Vec<(VectorId, f32)> {
        match effective_engine {
            EngineType::Hnsw => {
                let total = self.hnsw.len();
                // P0-SAFETY (plan §8.10): env PKS_VECTOR_PQ_DISABLED=1 即时回退精确 HNSW，
                // 作为 PQ 导航召回塌陷（实测 3-6x）的运行时熔断开关，无需重编译。
                let env_disabled = std::env::var_os("PKS_VECTOR_PQ_DISABLED")
                    .map_or(false, |v| v == "1" || v == "on" || v == "true");
                if !env_disabled
                    && total >= self.config.auto_pq_threshold
                    && self.hnsw.is_pq_enabled()
                {
                    let r = self.hnsw.search_with_rerank(query, k);
                    self.pq_routed
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    r
                } else {
                    // OPT-6: 预算控制搜索，防止 ef 过大时单核满载
                    let r = self.hnsw.search_with_budget(query, k, None);
                    self.exact_routed
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    r
                }
            }
            EngineType::IvfPq => {
                if let Some(ref ivf) = self.ivf_pq {
                    ivf.search(query, k)
                } else {
                    // OPT-6: 预算控制搜索
                    self.hnsw.search_with_budget(query, k, None)
                }
            }
        }
    }

    /// 估算召回率并更新 UTune/Quake 统计（A28 动态召回率估计 + 分区路由统计）
    fn finalize_search_stats(
        &self,
        effective_engine: EngineType,
        utune_choice: IndexCandidate,
        results: &[(VectorId, f32)],
        k: usize,
        latency_us: u64,
    ) {
        // A28: 动态召回率估计 — 基础值随引擎类型、结果数、k 的关系调整
        // HNSW 通常召回更高 (base 0.92)，IVF-PQ 略低 (base 0.85)
        // A28: dynamic recall base from UTune sliding-window history (replaces hardcoded base)
        let utune_ro = self.utune.read();
        let cand_key = match effective_engine {
            EngineType::Hnsw => IndexCandidate::Hnsw,
            EngineType::IvfPq => IndexCandidate::IvfPq,
        };
        let fallback_base = match effective_engine {
            EngineType::Hnsw => 0.92,
            EngineType::IvfPq => 0.85,
        };
        let engine_base = utune_ro
            .observations
            .get(&cand_key)
            .and_then(|obs| {
                if obs.is_empty() {
                    None
                } else {
                    // VecDeque 不支持切片索引，用迭代器 skip 取最近 20 条计算平均召回率
                    let start_idx = obs.len().saturating_sub(20);
                    let count = obs.len() - start_idx;
                    let recall_sum: f32 = obs.iter().skip(start_idx).map(|o| o.recall).sum();
                    Some(recall_sum / count as f32)
                }
            })
            .unwrap_or(fallback_base);
        drop(utune_ro);
        let result_ratio = results.len() as f32 / k.max(1) as f32;
        let recall_est = if results.is_empty() {
            0.0
        } else if result_ratio >= 1.0 {
            // 返回了 >= k 个结果：基础值 + 超额奖励（最大 +0.08）
            (engine_base + (result_ratio - 1.0).min(0.2) * 0.4).min(1.0)
        } else {
            // 返回不足 k 个结果：按比例缩放
            engine_base * result_ratio
        };
        self.utune
            .write()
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
        self.quake.write().record_query(partition_id, time_tick);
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
    /// A4: runtime nprobe override (from lambda-Tune)
    pub fn set_runtime_nprobe(&mut self, nprobe: usize) {
        if nprobe > 0
            && let Some(ref mut ivf) = self.ivf_pq
        {
            ivf.set_nprobe(nprobe);
        }
    }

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
                    // OPT-6: 预算控制搜索
                    let candidates = self.hnsw.search_with_budget(query, k * 5, None);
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
        // A26: 使用 GustAnnScheduler 做负载均衡分区调度
        let scheduled_partition = {
            let Ok(mut sched) = self.gustann_scheduler.lock() else {
                return queries.iter().map(|q| self.search(q, k)).collect();
            };
            let partition = sched.schedule();
            let (gpu_batch, num_parts) = sched.gpu_batch_params();
            let (avg_load, total_scheduled) = sched.load_balance_stats();
            tracing::debug!(
                batch_size = queries.len(),
                scheduled_partition = partition,
                gpu_batch_size = gpu_batch,
                num_partitions = num_parts,
                avg_load,
                total_scheduled,
                "A26: GustANN scheduler partition selection"
            );
            partition
        };

        if queries.len() < self.config.gpu_batch_threshold {
            return queries.iter().map(|q| self.search(q, k)).collect();
        }
        let _ = scheduled_partition;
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
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::storage::vector::engine_router::RouterConfig;

    /// 构造最小 Router：dim=4 + 数轴 10 点，走 pub insert 路径
    fn build_router() -> VectorEngineRouter {
        let mut r = VectorEngineRouter::new(RouterConfig {
            dim: 4,
            metric: crate::storage::vector::distance::DistanceMetric::L2,
            ..Default::default()
        });
        for i in 0u64..10 {
            r.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
        }
        r
    }

    /// search：返回结果非空、k 截断
    #[test]
    fn router_search_returns_valid_results() {
        let r = build_router();
        let results = r.search(&[3.5, 0.0, 0.0, 0.0], 3);
        assert!(!results.is_empty());
        assert!(results.len() <= 3);
        for (id, dist) in &results {
            assert!(*id < 10);
            assert!(*dist >= 0.0);
        }
    }

    /// search_with_ef：Some(ef) 覆盖搜索
    #[test]
    fn router_search_with_ef_override() {
        let r = build_router();
        let results = r.search_with_ef(&[3.5, 0.0, 0.0, 0.0], 3, Some(50));
        assert!(!results.is_empty());
        // ef=50 > default ef_search，理论上召回更准
        assert!(results.len() <= 3);
    }

    /// search_with_ef：ef=0 或 None 回退到 search
    #[test]
    fn router_search_with_ef_fallback() {
        let r = build_router();
        let r1 = r.search_with_ef(&[3.5, 0.0, 0.0, 0.0], 3, None);
        let r2 = r.search_with_ef(&[3.5, 0.0, 0.0, 0.0], 3, Some(0));
        // 回退路径等价
        assert_eq!(r1.len(), r2.len());
    }

    /// search_filtered：filter 筛选返回子集
    #[test]
    fn router_search_filtered_odd_ids() {
        let r = build_router();
        // 只保留奇数 id
        let results = r.search_filtered(&[3.5, 0.0, 0.0, 0.0], 5, |id| id % 2 == 1);
        for (id, _) in &results {
            assert_eq!(*id % 2, 1, "结果应全为奇数 id");
        }
        assert!(results.len() <= 5);
    }

    /// search_filtered：空 filter 返回全部
    #[test]
    fn router_search_filtered_all_pass() {
        let r = build_router();
        let results = r.search_filtered(&[3.5, 0.0, 0.0, 0.0], 5, |_| true);
        assert!(!results.is_empty());
        assert!(results.len() <= 5);
    }

    /// batch_search：单查询返回结果向量
    #[test]
    fn router_batch_search_returns_queries() {
        let r = build_router();
        let queries = vec![
            vec![3.5, 0.0, 0.0, 0.0],
            vec![1.0, 0.0, 0.0, 0.0],
        ];
        let results = r.batch_search(&queries, 3);
        assert_eq!(results.len(), 2, "每个 query 一个结果集");
        for rs in &results {
            assert!(rs.len() <= 3);
        }
    }

    /// batch_search：空查询返回空向量
    #[test]
    fn router_batch_search_empty_input() {
        let r = build_router();
        let results: Vec<Vec<(VectorId, f32)>> = r.batch_search(&[], 3);
        assert!(results.is_empty());
    }

    /// batch_search：单查询也返回正确结构
    #[test]
    fn router_batch_search_single_query() {
        let r = build_router();
        let results = r.batch_search(&[vec![3.5, 0.0, 0.0, 0.0]], 3);
        assert_eq!(results.len(), 1);
        assert!(!results[0].is_empty());
    }

    /// 运行时 nprobe 更新（HNSW 引擎忽略，IVF-PQ 生效）
    #[test]
    fn router_set_runtime_nprobe_no_panic() {
        let mut r = build_router();
        r.set_runtime_nprobe(16);
        r.set_runtime_nprobe(0);
    }
}
