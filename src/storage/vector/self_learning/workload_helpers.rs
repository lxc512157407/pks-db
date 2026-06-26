//! λ-Tune 参数推荐辅助方法（从 workload.rs 拆分）
//!
//! 将推荐参数的具体计算逻辑独立存放，减少 workload.rs 主文件体积。

use super::workload::{WorkloadProfile, WorkloadTuner};

impl WorkloadTuner {
    /// 推荐 ef_search 参数
    pub(super) fn recommend_ef(&self, profile: &WorkloadProfile) -> usize {
        let base = 100;
        let qps_factor = if profile.qps > 100.0 {
            0.6
        } else if profile.qps > 10.0 {
            0.8
        } else {
            1.2
        };
        let k_factor = 1.0 + (profile.avg_k as f32 / 50.0).min(2.0);
        let filter_factor = 1.0 + profile.filter_ratio;
        ((base as f32 * qps_factor * k_factor * filter_factor) as usize).clamp(16, 512)
    }

    /// 推荐 nprobe 参数
    pub(super) fn recommend_nprobe(&self, profile: &WorkloadProfile) -> usize {
        let base = 20;
        let vector_factor = (profile.total_vectors as f32 / 100_000.0).ln().max(1.0);
        ((base as f32 * vector_factor) as usize).clamp(5, 100)
    }

    /// 推荐 batch_size 参数
    pub(super) fn recommend_batch(&self, profile: &WorkloadProfile) -> usize {
        if profile.qps > 50.0 {
            64
        } else if profile.qps > 10.0 {
            32
        } else {
            16
        }
    }

    /// 推荐 cache_size 参数
    pub(super) fn recommend_cache(&self, profile: &WorkloadProfile) -> usize {
        let base = 64;
        let factor = (profile.total_vectors as f32 / 100_000.0).max(1.0);
        ((base as f32 * factor) as usize).min(1024)
    }

    /// 根据工作负载特征推荐最优搜索算法
    ///
    /// 决策规则：
    /// - 高过滤率 (>50%) → navi_x（自适应过滤导航）
    /// - 高 QPS (>50) + 低 k (≤10) → adaptive（DABS 自适应深度）
    /// - 高维数据 (>512 dim) → adaptive（降维加速）
    /// - 其他 → search（标准 HNSW）
    pub(super) fn recommend_algorithm(&self, profile: &WorkloadProfile) -> String {
        // 高过滤率场景：navi_x 的自适应过滤导航最优
        if profile.filter_ratio > 0.5 {
            return "navi_x".to_string();
        }

        // 高 QPS + 低 k：adaptive 的 DABS 可以在保证 recall 的前提下加速
        if profile.qps > 50.0 && profile.avg_k <= 10 {
            return "adaptive".to_string();
        }

        // 高维数据：adaptive 的 Tribase 降维加速
        if profile.avg_dim > 512 {
            return "adaptive".to_string();
        }

        // 默认：标准 HNSW 搜索
        "search".to_string()
    }
}
