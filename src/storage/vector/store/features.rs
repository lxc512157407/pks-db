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
            tracing::info!(compression_ratio = ratio, "TurboQuant 量化已启用");
            self.turbo_quantizer = Some(tq);
            let num_partitions = 4;
            let gpu_batch_size = 256;
            self.gust_scheduler =
                super::super::turbo_quant::GustAnnScheduler::new(num_partitions, gpu_batch_size);

            // HPC-ColPali: 训练多向量压缩器码本
            let dim = self.dim();
            let snapshot = self.router.snapshot();
            let patches: Vec<Vec<f32>> = if snapshot.is_empty() {
                (0..8).map(|i| vec![i as f32 * 0.1; dim]).collect()
            } else {
                snapshot.into_iter().map(|(_, v)| v).collect()
            };
            self.gust_scheduler.train_multi_vector_compressor(&patches);
            // Q19 修复：压缩结果现在保存在调度器的 compression_stats 中，而非被丢弃
            let _compressed = self.gust_scheduler.compress_multi_vector(&patches);
            let stats = self.gust_scheduler.compression_stats();
            tracing::info!(
                original_patches = stats.original_patches,
                compressed_patches = stats.compressed_patches,
                ratio = %format!("{:.1}x", stats.ratio),
                "HPC-ColPali 多向量压缩器已训练（压缩比保存于 compression_stats）"
            );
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
                    "M40: 真实查询特征不足，跳过 bloom oracle 训练，等待样本累积后再触发"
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
                "A24/M40: 使用真实查询特征生成负样本（已过最低样本数门禁）"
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

    // ── 功能搜索方法 ──────────────────────────────────────────────

    /// 嵌入向量水印（版权保护）
    pub fn embed_watermark(&mut self, data: &[u8]) -> Result<usize, String> {
        if let Some(ref mut wm) = self.watermark {
            wm.embed(&mut self.router.hnsw, data)
        } else {
            Err("水印功能未启用，请先调用 enable_watermark()".into())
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
            gv.vector_search(query, k)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        } else {
            self.router
                .search(query, k)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        }
    }

    /// IVF² 属性融合搜索（ICML 2025）
    pub fn ivf2_search(&self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if let Some(ref ivf2) = self.ivf2 {
            ivf2.search(query, k, &[])
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        } else {
            self.router
                .search(query, k)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        }
    }

    /// SVFusion CPU-GPU 协同搜索（VLDB 2025）
    pub fn svfusion_search(&mut self, query: &[f32], k: usize) -> Vec<SearchResult> {
        if let Some(ref mut svf) = self.svfusion {
            let max_candidates = k * 10;
            svf.search(query, k, max_candidates)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        } else {
            self.router
                .search(query, k)
                .into_iter()
                .map(|(id, score)| SearchResult { id, score })
                .collect()
        }
    }
}
