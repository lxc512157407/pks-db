//! VectorStore enable_* 配置方法（从 features.rs 拆分）
//!
//! 将简单的 enable_* 开关方法独立存放，减少 features.rs 主文件体积。

use super::core::VectorStore;

impl VectorStore {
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
                None,
            ));
        }
    }
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：VectorStore 特性开关覆盖率测试
// ============================================================================

#[cfg(test)]
mod features_helpers_tests {
    use super::super::core::VectorStore;

    /// enable_pdx 不 panic
    #[test]
    fn enable_pdx_does_not_panic() {
        let mut store = VectorStore::new(128);
        store.enable_pdx();
    }

    /// enable_bloom_filter 不 panic
    #[test]
    fn enable_bloom_filter_does_not_panic() {
        let mut store = VectorStore::new(128);
        store.enable_bloom_filter();
    }

    /// enable_rbac 不 panic
    #[test]
    fn enable_rbac_does_not_panic() {
        let mut store = VectorStore::new(128);
        store.enable_rbac();
    }

    /// enable_gptuner 不 panic
    #[test]
    fn enable_gptuner_does_not_panic() {
        let mut store = VectorStore::new(128);
        store.enable_gptuner();
    }

    /// enable_graph_vector 不 panic
    #[test]
    fn enable_graph_vector_does_not_panic() {
        let mut store = VectorStore::new(128);
        store.enable_graph_vector();
    }

    /// enable_ivf2 不 panic
    #[test]
    fn enable_ivf2_does_not_panic() {
        let mut store = VectorStore::new(128);
        store.enable_ivf2();
    }

    /// enable_svfusion 不 panic
    #[test]
    fn enable_svfusion_does_not_panic() {
        let mut store = VectorStore::new(128);
        store.enable_svfusion();
    }

    /// enable_watermark 不 panic
    #[test]
    fn enable_watermark_does_not_panic() {
        let mut store = VectorStore::new(128);
        store.enable_watermark();
    }

    /// 多次启用同一特性应幂等
    #[test]
    fn enable_pdx_idempotent() {
        let mut store = VectorStore::new(128);
        store.enable_pdx();
        store.enable_pdx(); // 第二次应不重复创建
    }

    /// 多次启用 bloom_filter 应幂等
    #[test]
    fn enable_bloom_filter_idempotent() {
        let mut store = VectorStore::new(128);
        store.enable_bloom_filter();
        store.enable_bloom_filter();
    }

    /// 多次启用 rbac 应幂等
    #[test]
    fn enable_rbac_idempotent() {
        let mut store = VectorStore::new(128);
        store.enable_rbac();
        store.enable_rbac();
    }

    /// 多次启用 gptuner 应幂等
    #[test]
    fn enable_gptuner_idempotent() {
        let mut store = VectorStore::new(128);
        store.enable_gptuner();
        store.enable_gptuner();
    }

    /// 多次启用 graph_vector 应幂等
    #[test]
    fn enable_graph_vector_idempotent() {
        let mut store = VectorStore::new(128);
        store.enable_graph_vector();
        store.enable_graph_vector();
    }

    /// 多次启用 ivf2 应幂等
    #[test]
    fn enable_ivf2_idempotent() {
        let mut store = VectorStore::new(128);
        store.enable_ivf2();
        store.enable_ivf2();
    }

    /// 多次启用 svfusion 应幂等
    #[test]
    fn enable_svfusion_idempotent() {
        let mut store = VectorStore::new(128);
        store.enable_svfusion();
        store.enable_svfusion();
    }

    /// 多次启用 watermark 应幂等
    #[test]
    fn enable_watermark_idempotent() {
        let mut store = VectorStore::new(128);
        store.enable_watermark();
        store.enable_watermark();
    }

    /// 组合启用多个特性
    #[test]
    fn enable_multiple_features() {
        let mut store = VectorStore::new(128);
        store.enable_pdx();
        store.enable_bloom_filter();
        store.enable_rbac();
        store.enable_gptuner();
        store.enable_graph_vector();
        store.enable_ivf2();
        store.enable_svfusion();
        store.enable_watermark();
    }

    /// 不同维度的 VectorStore
    #[test]
    fn enable_features_different_dimensions() {
        for dim in [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 768, 1024] {
            let mut store = VectorStore::new(dim);
            store.enable_pdx();
            store.enable_bloom_filter();
        }
    }
}
