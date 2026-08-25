//! CrackIVF 自适应裂变向量索引集成测试（铁律 16 迁移自 src/storage/vector/crack_ivf/mod.rs）
//!
//! 覆盖：
//! - 查询驱动分区裂开（基础场景）
//! - 多次查询后分区数自适应增长
//! - Cosine 度量下近邻召回

use pks_db::storage::vector::{CrackIvfConfig, CrackIvfIndex, DistanceMetric};

#[test]
fn crack_ivf_splits_after_query() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig {
        dim: 3,
        metric: DistanceMetric::L2,
        max_partitions: 8,
        split_threshold: 5,
        nprobe: 2,
        crack_threshold: 0,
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
fn crack_ivf_adaptive_partitions_grow_with_queries() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig {
        dim: 2,
        metric: DistanceMetric::L2,
        max_partitions: 16,
        split_threshold: 3,
        nprobe: 4,
        crack_threshold: 0,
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
fn crack_ivf_recall_near_query_vector() {
    let mut idx = CrackIvfIndex::new(CrackIvfConfig {
        dim: 3,
        metric: DistanceMetric::Cosine,
        max_partitions: 16,
        split_threshold: 2,
        nprobe: 4,
        crack_threshold: 0,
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
