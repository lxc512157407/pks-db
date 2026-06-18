//! 基础距离计算测试模块
//!
//! 测试 Cosine / L2 距离计算和向量归一化的正确性。

use super::{distance, normalize, DistanceMetric, HnswConfig, HnswIndex};

#[test]
fn test_distance_cosine() {
    let a = vec![1.0, 0.0, 0.0];
    let b = vec![0.0, 1.0, 0.0];
    let d = distance(&a, &b, DistanceMetric::Cosine);
    assert!(
        (d - 1.0).abs() < 0.001,
        "cosine dist of orthogonal = ~1.0, got {d}"
    );
    let d2 = distance(&a, &a, DistanceMetric::Cosine);
    assert!(
        d2.abs() < 0.001,
        "cosine dist of identical = ~0.0, got {d2}"
    );
}

#[test]
fn test_distance_l2() {
    let d = distance(&[0.0, 0.0], &[3.0, 4.0], DistanceMetric::L2);
    assert!((d - 5.0).abs() < 0.001, "L2 = 5.0, got {d}");
}

#[test]
fn test_normalize() {
    let mut v = vec![3.0, 4.0];
    normalize(&mut v);
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 0.001);
}

#[test]
fn test_l2_metric() {
    let mut idx = HnswIndex::new(HnswConfig {
        dim: 2,
        m: 4,
        m0: 8,
        ef_construction: 20,
        ef_search: 20,
        level_mult: 1.0 / (4.0f64).ln(),
        metric: DistanceMetric::L2,
        pq_m: 0,
        search_patience: 5,
    });
    idx.insert(1, vec![0.0, 0.0]);
    idx.insert(2, vec![1.0, 0.0]);
    idx.insert(3, vec![0.0, 1.0]);
    idx.insert(4, vec![10.0, 10.0]);
    let r = idx.search(&[0.1, 0.1], 2);
    assert!(!r.is_empty());
    assert_eq!(r[0].0, 1);
}
