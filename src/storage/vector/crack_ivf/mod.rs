//! CrackIVF: 自适应分区索引（Cracking Vector Index — VLDB 2025）
//!
//! 核心思想：传统 IVF 需要预先训练聚类中心，冷启动时无法搜索。
//! CrackIVF 将"数据库 cracking"思想引入向量索引：
//! 1. 初始状态：不训练，直接暴力搜索（零索引延迟）
//! 2. 每次搜索后，根据查询位置"裂开"（crack）空间，形成自适应分区
//! 3. 随着查询量增加，分区越来越精细，搜索越来越快
//! 4. 最终收敛到接近预训练 IVF 的性能
//!
//! 效果：
//! - 零索引初始化时间（vs IVF 的 k-means 训练时间）
//! - 10-1000x 加速冷启动查询
//! - 最终查询性能接近预训练 IVF
//!
//! 适用场景：
//! - 冷启动 / 即时查询（数据刚加载就需搜索）
//! - 查询分布不均匀（热点区域自动优化）
//! - 与 LAI 自适应索引理念完美契合

mod core;
mod partitioning;
mod search;

pub use core::{CrackIvfConfig, CrackIvfIndex};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::vector::distance::DistanceMetric;

    #[test]
    fn test_crack_ivf_basic() {
        let mut idx = CrackIvfIndex::new(CrackIvfConfig {
            dim: 3,
            metric: DistanceMetric::L2,
            max_partitions: 8,
            split_threshold: 5,
            nprobe: 2,
        });

        for i in 0..30u64 {
            let x = (i % 3) as f32;
            let y = (i / 3) as f32 * 0.1;
            idx.insert(i, vec![x, y, 0.0]);
        }

        let r = idx.search(&[0.0, 0.0, 0.0], 5);
        assert!(!r.is_empty());
        assert_eq!(r[0].0, 0);

        assert!(idx.num_partitions() > 1, "查询后应裂开分区");
    }

    #[test]
    fn test_crack_ivf_adaptive() {
        let mut idx = CrackIvfIndex::new(CrackIvfConfig {
            dim: 2,
            metric: DistanceMetric::L2,
            max_partitions: 16,
            split_threshold: 3,
            nprobe: 4,
        });

        for i in 0..20u64 {
            idx.insert(i, vec![0.0 + (i as f32) * 0.01, 0.0]);
        }
        for i in 20..40u64 {
            idx.insert(i, vec![10.0 + ((i - 20) as f32) * 0.01, 0.0]);
        }

        let r1 = idx.search(&[0.0, 0.0], 5);
        assert!(!r1.is_empty());

        for _ in 0..5 {
            idx.search(&[0.0, 0.0], 3);
            idx.search(&[10.0, 0.0], 3);
        }

        assert!(idx.num_partitions() >= 2, "多次查询后应有多个分区");
    }

    #[test]
    fn test_crack_ivf_recall() {
        let mut idx = CrackIvfIndex::new(CrackIvfConfig {
            dim: 3,
            metric: DistanceMetric::Cosine,
            max_partitions: 16,
            split_threshold: 2,
            nprobe: 4,
        });

        for i in 0..100u64 {
            let angle = (i as f32 / 100.0) * std::f32::consts::PI * 2.0;
            idx.insert(i, vec![angle.cos(), angle.sin(), 0.0]);
        }

        for _ in 0..10 {
            idx.search(&[1.0, 0.0, 0.0], 5);
        }

        let r = idx.search(&[1.0, 0.0, 0.0], 5);
        assert!(!r.is_empty());
        let found_top = r[0].0;
        assert!(
            found_top == 0 || found_top == 100 - 1,
            "应该找到接近 (1,0,0) 的向量"
        );
    }
}
