/// 澶氬紩鎿庡悜閲忔悳绱㈣矾鐢卞櫒 鈥?鎼滅储鎿嶄綔
use super::super::hnsw::VectorId;
use super::super::quake_adaptive::IndexCandidate;
use super::adaptive::EngineType;
use super::router_core::VectorEngineRouter;

impl VectorEngineRouter {
    /// 鎼滅储 top-K锛堣嚜鍔ㄩ€夋嫨寮曟搸锛?
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let (utune_choice, _is_explore) = if self.ivf_pq_trained {
            // IVF-PQ 寮曟搸鍙敤鏃讹紝浣跨敤鍒嗗尯鎰熺煡閫夋嫨锛圦uake锛?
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
        // 杈撳嚭 Quake 鍒嗗尯缁熻淇℃伅锛堣皟鐢?partition_stats 鏋勯€犲苟璇诲彇 PartitionStats 鍚勫瓧娈碉級
        let quake_stats = self.quake.read().unwrap().partition_stats();
        // 璇诲彇鎵€鏈?PartitionStats 瀛楁鐢ㄤ簬鍒嗗尯鐑害姹囨€?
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
            "quake 鍒嗗尯缁熻涓庡紩鎿庨€夋嫨"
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
        // A28: 鍔ㄦ€佸彫鍥炵巼浼拌 鈥?鍩虹鍊奸殢寮曟搸绫诲瀷銆佺粨鏋滄暟銆乲 鐨勫叧绯昏皟鏁?
        // HNSW 閫氬父鍙洖鏇撮珮 (base 0.92)锛孖VF-PQ 鐣ヤ綆 (base 0.85)
        // A28: dynamic recall base from UTune sliding-window history (replaces hardcoded base)
        let utune_ro = self.utune.read().unwrap();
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
                    let start_idx = obs.len().saturating_sub(20);
                    let window = &obs[start_idx..];
                    let avg = window.iter().map(|o| o.recall).sum::<f32>() / window.len() as f32;
                    Some(avg)
                }
            })
            .unwrap_or(fallback_base);
        drop(utune_ro);
        let result_ratio = results.len() as f32 / k.max(1) as f32;
        let recall_est = if results.is_empty() {
            0.0
        } else if result_ratio >= 1.0 {
            // 杩斿洖浜?>= k 涓粨鏋滐細鍩虹鍊?+ 瓒呴濂栧姳锛堟渶澶?+0.08锛?
            (engine_base + (result_ratio - 1.0).min(0.2) * 0.4).min(1.0)
        } else {
            // 杩斿洖涓嶈冻 k 涓粨鏋滐細鎸夋瘮渚嬬缉鏀?
            engine_base * result_ratio
        };
        self.utune
            .write()
            .unwrap()
            .record_result(utune_choice, latency_us, recall_est);
        // Quake 鍒嗗尯缁熻锛氳褰曟湰娆℃煡璇㈠埌璺敱鍒嗗尯
        // HNSW 鎼滅储褰掑叆鍒嗗尯 0锛孖VF-PQ 鎼滅储褰掑叆鍒嗗尯 1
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

    /// 鎼滅储 top-K锛堟敮鎸?ef_search 瑕嗙洊锛岀敤浜庤嚜瀛︿範鍙傛暟鍥炵亴锛?
    ///
    /// 褰?ef_search 涓?Some 鏃讹紝HNSW 寮曟搸浣跨敤鎸囧畾 ef 鑰岄潪 Ada-ef 鍔ㄦ€佽绠椼€?
    /// IVF-PQ 寮曟搸蹇界暐 ef_search锛堝凡鏈?nprobe 鏈哄埗锛夈€?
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

    /// 鏅鸿兘杩囨护鎼滅储
    /// A4: runtime nprobe override (from lambda-Tune)
    pub fn set_runtime_nprobe(&mut self, nprobe: usize) {
        if nprobe > 0 {
            if let Some(ref mut ivf) = self.ivf_pq {
                ivf.set_nprobe(nprobe);
            }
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

    /// 鎵归噺鎼滅储
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        if queries.is_empty() {
            return vec![];
        }
        // A26: 使用 GustAnnScheduler 做负载均衡分区调度
        let scheduled_partition = {
            let mut sched = self.gustann_scheduler.lock().unwrap();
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
                "A26: GustANN 调度器分区选择"
            );
            partition
        };

        if queries.len() < self.config.gpu_batch_threshold {
            return queries.iter().map(|q| self.search(q, k)).collect();
        }
        let _ = scheduled_partition; // 分区号已记录在日志中，影响后续负载均衡决策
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

    /// DABS 璺濈鑷€傚簲鎼滅储锛圢eurIPS 2025锛?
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

    /// DABS 杩囨护鎼滅储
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

    /// P18: NaviX 鑷€傚簲杩囨护鎼滅储锛圴LDB 2025锛?
    pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        self.hnsw.search_navi_x(query, k, filter)
    }

    /// P19: Norm-Adaptive MIPS 鎼滅储锛圫IGMOD 2026锛?
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_mips(query, k)
    }

    /// LEANN 浣庡瓨鍌ㄦ悳绱紙MLSys 2026锛?
    ///
    /// 杞婚噺绾?ANN 鎼滅储锛屽瓨鍌ㄥ紑閿€鏋佷綆锛岄€傚悎宓屽叆寮忓満鏅?
    pub fn search_leann(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_leann(query, k)
    }

    /// SHG 灞傜骇蹇嵎瀵艰埅鎼滅储锛圴LDB 2025锛?
    ///
    /// Shortcut-Hierarchy Graph锛岄€氳繃棰勫缓蹇嵎璺緞鍔犻€熷浘瀵艰埅
    pub fn search_shg(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        self.hnsw.search_shg(query, k)
    }

    /// CrackIVF 鍐峰惎鍔ㄨ鍙樻悳绱紙VLDB 2025锛?
    ///
    /// 鏌ヨ椹卞姩鐨勮嚜閫傚簲鍒嗗尯鎼滅储锛岄浂绱㈠紩鍒濆鍖栨椂闂淬€?
    /// 姣忔鎼滅储鍚庤嚜鍔?瑁傚紑"绌洪棿锛岄€愭浼樺寲鍒嗗尯銆?
    pub fn search_crack_ivf(&mut self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if let Some(ref mut ci) = self.crack_ivf {
            ci.search(query, k)
        } else {
            self.search(query, k)
        }
    }
}
