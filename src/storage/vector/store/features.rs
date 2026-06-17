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
            let compressed = self.gust_scheduler.compress_multi_vector(&patches);
            tracing::debug!(
                original_patches = patches.len(),
                compressed_patches = compressed.len(),
                "HPC-ColPali 多向量压缩器已训练"
            );
        }
    }

    /// 获取 GustAnn 调度器的 GPU 批处理参数
    pub fn gustann_config(&self) -> (usize, usize) {
        self.gust_scheduler.gpu_batch_params()
    }

    /// 启用 PDX 维度垂直存储（SIGMOD 2025）
    pub fn enable_pdx(&mut self) {
        if self.pdx_store.is_none() {
            self.pdx_store = Some(super::super::pdx_layout::PdxStore::new(self.dim()));
        }
    }

    /// 启用 Ensemble Learned Bloom Filter（ICML 2025）
    pub fn enable_bloom_filter(&mut self) {
        if self.bloom_filter.is_none() {
            self.bloom_filter =
                Some(super::super::ensemble_bloom::EnsembleLearnedBloomFilter::new(4, 3, 1024));
        }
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
    pub fn train_bloom_oracles(&mut self) {
        let dim = self.dim() as f32;
        if let Some(ref mut bf) = self.bloom_filter {
            let negatives: Vec<Vec<f32>> = if self.recent_query_features.len() >= 5 {
                let mut negs: Vec<Vec<f32>> = self
                    .recent_query_features
                    .iter()
                    .take(10)
                    .map(|feat| feat.iter().map(|&x| x + 0.3 - x * 0.2).collect())
                    .collect();
                for i in 0..5 {
                    let base = (i as f32 + 1.0) / 6.0; // 0.17..0.83 均匀分布
                    negs.push(vec![
                        base * dim * 0.1,           // 低值区域
                        dim * 0.8,                  // 固定维度值
                        base * dim * 0.3 + 0.1,     // 中值区域
                        ((i % 3 + 1) as f32 * 0.3 + 0.1),
                    ]);
                }
                tracing::info!(
                    real_features = self.recent_query_features.len(),
                    generated_negatives = negs.len(),
                    "A24: 使用真实查询特征生成负样本"
                );
                negs
            } else {
                // A24: 查询特征不足时，使用基于维度的分布估计负样本（不再使用 sin/cos 合成）
                tracing::debug!("A24: 查询特征不足，使用维度分布估计负样本");
                (0..10)
                    .map(|i| {
                        let base = (i as f32 + 1.0) / 11.0; // 0.09..0.91 均匀分布
                        vec![
                            base * dim * 0.1,           // 低值区域
                            dim * (1.0 - base * 0.2),   // 高值区域
                            base * dim * 0.3 + 0.1,     // 中值区域
                            (1.0 - base) * dim * 0.05 + 1.0, // 反向分布
                        ]
                    })
                    .collect()
            };
            bf.train_oracles(&negatives);
        }
    }

    /// 启用向量级 RBAC 权限控制（HONEYBEE, SIGMOD 2025）
    pub fn enable_rbac(&mut self) {
        if self.rbac.is_none() {
            self.rbac = Some(super::super::rbac::VectorRbac::new());
        }
    }

    /// 启用 GPTuner 索引参数优化器（VLDB 2026）
    pub fn enable_gptuner(&mut self) {
        if self.gptuner.is_none() {
            self.gptuner = Some(super::super::gptuner::GPTuner::new(
                super::super::gptuner::GPTunerConfig::default(),
            ));
        }
    }

    /// 启用图+向量融合索引（TigerVector VLDB 2025）
    pub fn enable_graph_vector(&mut self) {
        if self.graph_vector.is_none() {
            self.graph_vector = Some(super::super::graph_vector::GraphVectorIndex::new(
                self.dim(),
                super::super::distance::DistanceMetric::L2,
            ));
        }
    }

    /// 启用 IVF² 属性融合索引（ICML 2025）
    pub fn enable_ivf2(&mut self) {
        if self.ivf2.is_none() {
            self.ivf2 = Some(super::super::ivf2::Ivf2Index::new(
                super::super::ivf2::Ivf2Config {
                    dim: self.dim(),
                    ..Default::default()
                },
            ));
        }
    }

    /// 启用 SVFusion CPU-GPU 协同引擎（VLDB 2025）
    pub fn enable_svfusion(&mut self) {
        if self.svfusion.is_none() {
            self.svfusion = Some(super::super::svfusion::SVFusionEngine::new(
                super::super::svfusion::SVFusionConfig::default(),
            ));
        }
    }

    /// 启用向量水印（版权保护）
    pub fn enable_watermark(&mut self) {
        if self.watermark.is_none() {
            self.watermark = Some(super::super::watermark::VectorWatermark::new(
                super::super::watermark::WatermarkConfig::default(),
            ));
        }
    }

    /// 带用户权限过滤的搜索（权限过滤推入搜索过程）
    pub fn search_with_rbac(&mut self, query: &[f32], k: usize, user_id: u64) -> Vec<SearchResult> {
        if let Some(ref rbac) = self.rbac {
            // A33: 使用 make_search_filter 生成权限过滤闭包，推入 HNSW 搜索过程
            let filter = rbac.make_search_filter(user_id);
            self.router
                .search_filtered(query, k, |id| filter(id))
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
