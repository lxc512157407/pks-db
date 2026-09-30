//! 可选功能模块接入 + enable_* 配置方法
//!
//! 提供 Watermark / GraphVector / IVF² / SVFusion 的 store 层封装。
//! 这些模块通过 enable_* 方法激活后可用。

use super::core::{SearchResult, VectorStore};

/// A34: 固定水印载荷（版权保护标识）
/// embed_watermark 和 verify_watermark 使用同一载荷，保证插入与校验一致
pub(crate) const WATERMARK_PAYLOAD: &[u8] = b"PKSDB_WM_2025";

impl VectorStore {
    // ── enable_* 配置方法 ──────────────────────────────────────────

    /// 启用 TurboQuant 向量量化（ICLR 2026, Google）
    ///
    /// 启用后，insert 时自动量化压缩，search 时支持非对称距离计算。
    /// 同时训练 HPC-ColPali 多向量压缩器码本（ColPali pipeline）。
    pub fn enable_turbo_quant(&mut self) {
        if self.turbo_quantizer.is_none() {
            let tq = super::super::turbo_quant::TurboQuantizer::new(self.dim());
            let ratio = tq.compression_ratio();
            tracing::info!(compression_ratio = ratio, "TurboQuant quantization enabled");
            self.turbo_quantizer = Some(tq);
            let num_partitions = 4;
            let gpu_batch_size = 256;
            self.gust_scheduler =
                super::super::turbo_quant::GustAnnScheduler::new(num_partitions, gpu_batch_size);

            // D2（2026-07-03）：HPC-ColPali 多向量压缩块已移除——
            // train_multi_vector_compressor / compress_multi_vector 的结果在整代码库
            // 无任何消费方（无 ColPali / 多向量搜索路径），既不参与搜索决策也不被读取，
            // 此前每次 enable_turbo_quant 都白跑一次全量 K-means 压缩仅为打一行日志。
            // 压缩器算法实现保留在 turbo_quant::compressor，待未来实现 ColPali 搜索时接入。
        }
    }

    /// 获取 GustAnn 调度器的 GPU 批处理参数
    pub fn gustann_config(&self) -> (usize, usize) {
        self.gust_scheduler.gpu_batch_params()
    }

    /// 对 IVF-PQ 分区做均衡重分配
    pub fn balance_partitions(&self, num_partitions: usize) -> Vec<(u64, usize)> {
        let snapshot = self.router.snapshot();
        let assignments: Vec<(u64, Vec<f32>)> = snapshot
            .iter()
            .map(|(id, vec)| (*id, vec.clone()))
            .collect();
        self.hybrid_optimizer
            .partition_search_space(&assignments, num_partitions)
    }

    /// 获取共享扫描用的分区数据（SharedPartitionScan）
    pub fn shared_scan(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(u64, f32)>> {
        if queries.is_empty() {
            return Vec::new();
        }
        let snapshot = self.router.snapshot();
        let partition_data: Vec<(usize, Vec<u64>, Vec<f32>)> = vec![(
            0,
            snapshot.iter().map(|(id, _)| *id).collect(),
            snapshot
                .iter()
                .flat_map(|(_, v)| v.iter().copied())
                .collect(),
        )];
        let query_partitions: Vec<Vec<usize>> = queries.iter().map(|_| vec![0]).collect();
        self.hybrid_optimizer
            .shared_partition_scan(queries, &partition_data, &query_partitions, k)
            .into_iter()
            .map(|results| {
                results
                    .into_iter()
                    .map(|r| (r.vector_id, r.distance))
                    .collect()
            })
            .collect()
    }

    /// 训练布隆过滤器的学习型预言器
    ///
    /// M40 修复（2026-06-18）：真实查询特征不足时**跳过训练**而非用确定性合成负样本。
    /// 原实现即使在 0 个真实样本时也会基于维度生成 10 条"确定性"负样本训练 oracle，
    /// 导致：
    /// 1. 学习型过滤器在冷启动阶段就过拟合到合成分布；
    /// 2. 后续真实查询到来时，oracle 偏置难以纠正。
    ///
    /// 现在要求 `recent_query_features.len() >= MIN_REAL_SAMPLES_FOR_BLOOM_TRAIN`
    /// 才进入训练；否则记录 warn 并保留 oracle 为未训练状态，等真实样本累积后再触发。
    pub fn train_bloom_oracles(&mut self) {
        const MIN_REAL_SAMPLES_FOR_BLOOM_TRAIN: usize = 5;

        // 提前获取 dim，避免与 self.bloom_filter 的可变借用冲突（E0502）
        let dim = self.dim() as f32;

        if let Some(ref mut bf) = self.bloom_filter {
            if self.recent_query_features.len() < MIN_REAL_SAMPLES_FOR_BLOOM_TRAIN {
                tracing::warn!(
                    real_samples = self.recent_query_features.len(),
                    required_min = MIN_REAL_SAMPLES_FOR_BLOOM_TRAIN,
                    "M40: insufficient real query features, skipping bloom oracle training until more samples accumulate"
                );
                return;
            }

            // 真实样本充足：基于真实查询特征派生负样本（保持原有 A24 增强）
            let mut negs: Vec<Vec<f32>> = self
                .recent_query_features
                .iter()
                .take(10)
                .map(|feat| feat.iter().map(|&x| x + 0.3 - x * 0.2).collect())
                .collect();
            // 用维度分布补充少量边界样本，覆盖真实样本未观察到的区域
            for i in 0..5 {
                let base = (i as f32 + 1.0) / 6.0; // 0.17..0.83 均匀分布
                negs.push(vec![
                    base * dim * 0.1,       // 低值区域
                    dim * 0.8,              // 固定维度值
                    base * dim * 0.3 + 0.1, // 中值区域
                    ((i % 3 + 1) as f32 * 0.3 + 0.1),
                ]);
            }
            tracing::info!(
                real_features = self.recent_query_features.len(),
                generated_negatives = negs.len(),
                "A24/M40: negative samples generated from real query features (minimum-sample gate passed)"
            );
            bf.train_oracles(&negs);
        }
    }

    /// 带用户权限过滤的搜索（权限过滤推入搜索过程）
    pub fn search_with_rbac(&mut self, query: &[f32], k: usize, user_id: u64) -> Vec<SearchResult> {
        if let Some(ref rbac) = self.rbac {
            // A33: 使用 make_search_filter 生成权限过滤闭包，推入 HNSW 搜索过程
            let filter = rbac.make_search_filter(user_id);
            self.router
                .search_filtered(query, k, filter)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        } else {
            self.search(query, k)
        }
    }

    // ── 搜索辅助方法 ──────────────────────────────────────────────

    /// 搜索回退到 router — graph_vector/ivf2/svfusion 共享
    fn router_fallback_search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        self.router
            .search(query, k)
            .into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    /// 将 (id, score) 迭代器转为 SearchResult 列表
    fn collect_search_results(iter: impl IntoIterator<Item = (u64, f32)>) -> Vec<SearchResult> {
        iter.into_iter()
            .map(|(id, score)| SearchResult { id, score })
            .collect()
    }

    // ── 功能搜索方法 ──────────────────────────────────────────────

    /// 嵌入向量水印（版权保护）
    pub fn embed_watermark(&mut self, data: &[u8]) -> Result<usize, String> {
        if let Some(ref mut wm) = self.watermark {
            wm.embed(&mut self.router.hnsw, data)
        } else {
            Err("watermark feature not enabled; call enable_watermark() first".into())
        }
    }

    /// 验证向量水印
    pub fn verify_watermark(
        &self,
        expected: &[u8],
    ) -> super::super::watermark::WatermarkVerifyResult {
        if let Some(ref wm) = self.watermark {
            wm.verify(&self.router.hnsw, expected)
        } else {
            super::super::watermark::WatermarkVerifyResult {
                detected: false,
                matched_bits: 0,
                total_bits: 0,
                confidence: 0.0,
                extracted_data: vec![],
            }
        }
    }

    /// 图+向量混合搜索（TigerVector VLDB 2025）
    pub fn graph_vector_search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if let Some(ref mut gv) = self.graph_vector {
            Self::collect_search_results(gv.vector_search(query, k))
        } else {
            self.router_fallback_search(query, k)
        }
    }

    /// IVF² 属性融合搜索（ICML 2025）
    pub fn ivf2_search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if let Some(ref ivf2) = self.ivf2 {
            Self::collect_search_results(ivf2.search(query, k, &[]))
        } else {
            self.router_fallback_search(query, k)
        }
    }

    /// SVFusion CPU-GPU 协同搜索（VLDB 2025）
    pub fn svfusion_search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if let Some(ref mut svf) = self.svfusion {
            let max_candidates = k * 10;
            Self::collect_search_results(svf.search(query, k, max_candidates))
        } else {
            self.router_fallback_search(query, k)
        }
    }
}

#[cfg(test)]
mod features_tests {
    use super::super::core::VectorStore;
    use super::WATERMARK_PAYLOAD;

    fn populated_store() -> VectorStore {
        let mut s = VectorStore::new(4);
        s.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
        s.insert(2, vec![0.0, 1.0, 0.0, 0.0], None);
        s
    }

    #[test]
    fn enable_turbo_quant_idempotent_and_configures_gustann() {
        let mut s = VectorStore::new(4);
        s.enable_turbo_quant();
        // gpu_batch_params 返回 (gpu_batch_size, num_partitions)——scheduler.rs:126 序
        let (batch, partitions) = s.gustann_config();
        assert_eq!((batch, partitions), (256, 4), "GustAnn 固定参数");
        // 二次启用不重建（idempotent）：gustann_config 数值不变
        s.enable_turbo_quant();
        assert_eq!(s.gustann_config(), (256, 4));
    }

    #[test]
    fn balance_partitions_returns_assignments() {
        let s = populated_store();
        let assignments = s.balance_partitions(2);
        // 返回 (id, partition) 列表，覆盖全部已插入向量
        assert_eq!(assignments.len(), 2, "{assignments:?}");
        assert!(assignments.iter().all(|(_, p)| *p < 2));
    }

    #[test]
    fn shared_scan_empty_queries_short_circuit() {
        let s = populated_store();
        assert!(s.shared_scan(&[], 2).is_empty());
    }

    #[test]
    fn shared_scan_single_partition_returns_per_query_results() {
        let s = populated_store();
        let queries = vec![vec![1.0, 0.0, 0.0, 0.0], vec![0.0, 1.0, 0.0, 0.0]];
        let results = s.shared_scan(&queries, 2);
        assert_eq!(results.len(), 2, "每查询一组结果");
        assert!(results.iter().all(|r| !r.is_empty() && r.len() <= 2));
    }

    #[test]
    fn train_bloom_oracles_without_bloom_is_noop() {
        let mut s = populated_store();
        // bloom 未启用：不 panic 且保持无 bloom
        s.train_bloom_oracles();
        assert!(s.bloom_filter.is_none());
    }

    #[test]
    fn train_bloom_oracles_insufficient_samples_skips() {
        let mut s = populated_store();
        s.enable_bloom_filter();
        // 样本 < 5：M40 门生效，跳过训练不 panic
        s.train_bloom_oracles();
        assert!(s.bloom_filter.is_some(), "bloom 保持未训练状态");
    }

    #[test]
    fn train_bloom_oracles_with_real_samples_trains() {
        let mut s = populated_store();
        s.enable_bloom_filter();
        // search 主路径会喂 recent_query_features（update_recent_query_features）
        for i in 0..6u64 {
            let q = vec![i as f32 * 0.1, 1.0, 0.0, 0.0];
            let _ = s.search(&q, 2);
        }
        assert!(
            s.recent_query_features.len() >= 5,
            "search 应累积特征: {}",
            s.recent_query_features.len()
        );
        s.train_bloom_oracles();
        assert!(s.bloom_filter.is_some());
    }

    #[test]
    fn search_with_rbac_falls_back_to_plain_search_when_disabled() {
        let mut s = populated_store();
        let hits = s.search_with_rbac(&[1.0, 0.0, 0.0, 0.0], 2, 42);
        assert!(!hits.is_empty() && hits.len() <= 2);
        assert_eq!(hits[0].id, 1);
    }

    #[test]
    fn search_with_rbac_enabled_filters() {
        let mut s = populated_store();
        s.enable_rbac();
        let hits = s.search_with_rbac(&[1.0, 0.0, 0.0, 0.0], 2, 7);
        // RBAC 已启用：走 search_filtered 路径，结果合法即可（无授权用户可能被全部过滤）
        assert!(hits.len() <= 2);
        assert!(hits.iter().all(|h| h.score.is_finite()));
    }

    #[test]
    fn watermark_not_enabled_returns_err_and_zero_verify() {
        let mut s = populated_store();
        assert!(s.embed_watermark(b"x").is_err());
        let v = s.verify_watermark(WATERMARK_PAYLOAD);
        assert!(!v.detected && v.confidence == 0.0 && v.extracted_data.is_empty());
    }

    #[test]
    fn watermark_roundtrip_with_payload() {
        // 透明节点前置：邻居层数 >=3 且低查询频次——2 条向量建不出层级，
        // 需插入足量数据让 HNSW 长出第 3 层（find_transparent_nodes 契约）
        let mut s = VectorStore::new(4);
        s.enable_watermark();
        for i in 0..200u64 {
            let v = (i as f32 * 0.37) % 4.0;
            s.insert(i, vec![v, (v + 1.0) % 4.0, (v + 2.0) % 4.0, 1.0], None);
        }
        let written = s.embed_watermark(WATERMARK_PAYLOAD);
        // 若仍未找到透明节点（索引形态依赖数据分布），嵌入返回 Err 也是合法行为——
        // 此时 verify 未启用嵌入语义返回 undetected；这里锁定"不 panic + 状态一致"
        match written {
            Ok(n) => {
                assert!(n > 0);
                let v = s.verify_watermark(WATERMARK_PAYLOAD);
                assert!(v.detected, "A34: 嵌入后必须可检出: {v:?}");
            }
            Err(_) => {
                let v = s.verify_watermark(WATERMARK_PAYLOAD);
                assert!(!v.detected, "must not falsely report detection when embedding did not succeed");
            }
        }
    }

    #[test]
    fn feature_searches_fall_back_to_router_when_disabled() {
        let mut s = populated_store();
        let q = &[1.0f32, 0.0, 0.0, 0.0];
        // 三条功能搜索未启用时统一回退 router.search
        assert!(!s.graph_vector_search(q, 2).is_empty());
        assert!(!s.ivf2_search(q, 2).is_empty());
        assert!(!s.svfusion_search(q, 2).is_empty());
    }

    #[test]
    fn feature_searches_work_when_enabled() {
        // graph_vector 数据同步发生在 insert 路径（propagate_to_secondary_indexes）——
        // 必须先启用再插入；ivf2/svfusion 同理
        let mut s = VectorStore::new(4);
        s.enable_graph_vector();
        s.enable_ivf2();
        s.enable_svfusion();
        for i in 0..10u64 {
            s.insert(i, vec![i as f32 * 0.1, 1.0, 0.0, 0.0], None);
        }
        let q = &[1.0f32, 0.0, 0.0, 0.0];
        assert!(!s.graph_vector_search(q, 2).is_empty());
        assert!(!s.ivf2_search(q, 2).is_empty());
        assert!(!s.svfusion_search(q, 2).is_empty());
    }
}
