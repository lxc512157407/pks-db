//! ROUND-BugHunt-21：TurboQuant + HybridOptimizer + HNSW compact/batch 边界/异常 bug 猎杀

use pks_db::storage::vector::turbo_quant::{TurboQuantizer, compressor::MultiVectorCompressor};
use pks_db::storage::vector::hybrid_optimizer::{HybridSearchOptimizer, HybridStrategy, partition::BalancedPartition};
use pks_db::storage::vector::{HnswConfig, HnswIndex};

// ═══ TurboQuant ═══

#[test]
fn tq_quantize_zero_vector() {
    let q = TurboQuantizer::new(16);
    let (codes, norm) = q.quantize(&vec![0.0f32; 16]);
    assert_eq!(codes, vec![0; 16]);
    assert_eq!(norm, 0.0);
}

#[test]
fn tq_quantize_dequantize_roundtrip() {
    let q = TurboQuantizer::new(64);
    let v: Vec<f32> = (0..64).map(|i| (i as f32 - 32.0) / 32.0).collect();
    let (codes, norm) = q.quantize(&v);
    assert_eq!(codes.len(), 64);
    assert!(norm > 0.0);
    let reconstructed = q.dequantize(&codes, norm);
    assert_eq!(reconstructed.len(), 64);
}

#[test]
fn tq_dequantize_invalid_codes() {
    let q = TurboQuantizer::new(8);
    let result = q.dequantize(&[0xFFu8; 8], 1.0);
    assert_eq!(result.len(), 8);
}

#[test]
fn tq_asymmetric_distance_valid() {
    let q = TurboQuantizer::new(16);
    let v: Vec<f32> = (0..16).map(|i| (i as f32 - 8.0) / 8.0).collect();
    let (codes, norm) = q.quantize(&v);
    let dist = q.asymmetric_distance(&v, &codes, norm);
    assert!(dist >= 0.0);
}

#[test]
fn tq_asymmetric_distance_dim_mismatch() {
    let q = TurboQuantizer::new(16);
    let v: Vec<f32> = (0..16).map(|i| (i as f32 - 8.0) / 8.0).collect();
    let (codes, norm) = q.quantize(&v);
    let dist = q.asymmetric_distance(&vec![0.0f32; 8], &codes, norm);
    assert_eq!(dist, f32::MAX);
}

#[test]
fn tq_asymmetric_distance_invalid_codes() {
    let q = TurboQuantizer::new(16);
    let dist = q.asymmetric_distance(&vec![0.0f32; 16], &[0xFFu8; 16], 1.0);
    assert_eq!(dist, f32::MAX);
}

#[test]
fn tq_quantize_nan() {
    let q = TurboQuantizer::new(16);
    let mut v = vec![0.0f32; 16];
    v[0] = f32::NAN;
    let (codes, _) = q.quantize(&v);
    assert_eq!(codes.len(), 16);
}

#[test]
fn tq_quantize_inf() {
    let q = TurboQuantizer::new(16);
    let mut v = vec![0.0f32; 16];
    v[0] = f32::INFINITY;
    let (codes, _) = q.quantize(&v);
    assert_eq!(codes.len(), 16);
}

#[test]
fn tq_compression_ratio() {
    let q = TurboQuantizer::new(128);
    assert!(q.compression_ratio() > 5.0);
}

// ═══ MultiVectorCompressor ═══

#[test]
fn mvc_train_empty() {
    let mut mvc = MultiVectorCompressor::new();
    mvc.train(&[]);
    // 空训练后 compress 返回原始 patch
    let result = mvc.compress(&[vec![1.0; 8]]);
    assert_eq!(result.len(), 1);
}

#[test]
fn mvc_compress_before_train() {
    let mvc = MultiVectorCompressor::new();
    let patches: Vec<Vec<f32>> = (0..5).map(|i| vec![i as f32; 16]).collect();
    let result = mvc.compress(&patches);
    assert_eq!(result.len(), 5);
    for (i, (idx, score)) in result.iter().enumerate() {
        assert_eq!(*idx, i);
        assert!((score - 1.0).abs() < 1e-6);
    }
}

#[test]
fn mvc_train_then_compress() {
    let mut mvc = MultiVectorCompressor::new();
    let patches: Vec<Vec<f32>> = (0..100).map(|i| vec![i as f32; 16]).collect();
    mvc.train(&patches);
    // 训练后 compress 返回剪枝后的结果
    let result = mvc.compress(&patches);
    assert!(!result.is_empty());
}

#[test]
fn mvc_compress_empty() {
    let mut mvc = MultiVectorCompressor::new();
    mvc.train(&[vec![1.0; 8]]);
    assert!(mvc.compress(&[]).is_empty());
}

// ═══ HybridSearchOptimizer ═══

#[test]
fn hso_defaults() {
    let opt = HybridSearchOptimizer::new();
    let s = opt.stats();
    assert_eq!(s.total_optimizations, 0);
    assert_eq!(s.cached_filters, 0);
}

#[test]
fn hso_pre_filter() {
    let mut opt = HybridSearchOptimizer::new();
    assert_eq!(opt.choose_strategy(0x42, Some(0.9), 10000), HybridStrategy::PreFilter);
}

#[test]
fn hso_post_filter() {
    let mut opt = HybridSearchOptimizer::new();
    assert_eq!(opt.choose_strategy(0x42, Some(0.1), 10000), HybridStrategy::PostFilter);
}

#[test]
fn hso_mid_filter() {
    let mut opt = HybridSearchOptimizer::new();
    assert_eq!(opt.choose_strategy(0x42, Some(0.5), 10000), HybridStrategy::MidFilter);
}

#[test]
fn hso_small_total_always_post() {
    let mut opt = HybridSearchOptimizer::new();
    assert_eq!(opt.choose_strategy(0x42, Some(0.9), 500), HybridStrategy::PostFilter);
}

#[test]
fn hso_no_estimate_no_cache() {
    let mut opt = HybridSearchOptimizer::new();
    assert_eq!(opt.choose_strategy(0x42, None, 10000), HybridStrategy::MidFilter);
}

#[test]
fn hso_cached_selectivity() {
    let mut opt = HybridSearchOptimizer::new();
    opt.record_filter_result(0x42, 100, 30);
    assert_eq!(opt.choose_strategy(0x42, None, 10000), HybridStrategy::PostFilter);
}

#[test]
fn hso_record_zero_total() {
    let mut opt = HybridSearchOptimizer::new();
    opt.record_filter_result(0x42, 0, 0);
    assert_eq!(opt.stats().cached_filters, 0);
}

#[test]
fn hso_fingerprint_deterministic() {
    let a = HybridSearchOptimizer::fingerprint_filter(&[("f", b"v")]);
    let b = HybridSearchOptimizer::fingerprint_filter(&[("f", b"v")]);
    assert_eq!(a, b);
}

#[test]
fn hso_fingerprint_empty() {
    let fp = HybridSearchOptimizer::fingerprint_filter(&[]);
    assert_eq!(fp, 14695981039346656037);
}

#[test]
fn hso_partition_empty() {
    let opt = HybridSearchOptimizer::new();
    assert!(opt.partition_search_space(&[], 4).is_empty());
}

#[test]
fn hso_partition_zero_partitions() {
    let opt = HybridSearchOptimizer::new();
    assert!(opt.partition_search_space(&[(1, vec![0.5])], 0).is_empty());
}

#[test]
fn hso_stats_tracking() {
    let mut opt = HybridSearchOptimizer::new();
    opt.choose_strategy(1, Some(0.9), 10000);
    opt.choose_strategy(2, Some(0.1), 10000);
    opt.choose_strategy(3, Some(0.5), 10000);
    opt.record_filter_result(1, 100, 90);
    let s = opt.stats();
    assert_eq!(s.total_optimizations, 3);
    assert_eq!(s.pre_filter_count, 1);
    assert_eq!(s.post_filter_count, 1);
    assert_eq!(s.mid_filter_count, 1);
    assert_eq!(s.cached_filters, 1);
}

// ═══ BalancedPartition ═══

#[test]
fn bp_assign_basic() {
    let assignments = vec![
        (1u64, vec![0.1f32, 0.5]),
        (2u64, vec![0.3, 0.2]),
        (3u64, vec![0.8, 0.1]),
        (4u64, vec![0.2, 0.9]),
    ];
    let result = BalancedPartition::assign(&assignments, 2, 3);
    assert_eq!(result.len(), 4);
}

#[test]
fn bp_assign_zero_zero() {
    let result = BalancedPartition::assign(&[(1, vec![0.5])], 0, 0);
    assert!(result.is_empty());
}

#[test]
fn bp_assign_empty() {
    let result = BalancedPartition::assign(&[], 4, 0);
    assert!(result.is_empty());
}

// ═══ HNSW compact + batch_search ═══

#[test]
fn hnsw_compact_empty() {
    let mut idx = HnswIndex::new(HnswConfig { dim: 4, ..Default::default() });
    assert_eq!(idx.compact(), 0.0);
}

#[test]
fn hnsw_compact_with_data() {
    let mut idx = HnswIndex::new(HnswConfig { dim: 4, m: 8, ..Default::default() });
    for i in 0..20u64 {
        idx.insert(i, vec![i as f32; 4]);
    }
    let before = idx.len();
    let rate = idx.compact();
    assert!(rate >= 0.0 && rate <= 1.0);
    assert_eq!(idx.len(), before);
}

#[test]
fn hnsw_batch_search_empty_queries() {
    let idx = HnswIndex::new(HnswConfig { dim: 4, ..Default::default() });
    assert!(idx.batch_search(&[], 5).is_empty());
}

#[test]
fn hnsw_batch_search_empty_index() {
    let idx = HnswIndex::new(HnswConfig { dim: 4, ..Default::default() });
    let results = idx.batch_search(&[vec![1.0; 4]], 5);
    assert_eq!(results.len(), 1);
    assert!(results[0].is_empty());
}

#[test]
fn hnsw_batch_search_small() {
    let mut idx = HnswIndex::new(HnswConfig { dim: 4, m: 8, ..Default::default() });
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32; 4]);
    }
    let queries: Vec<Vec<f32>> = (0..5).map(|i| vec![i as f32; 4]).collect();
    let results = idx.batch_search(&queries, 3);
    assert_eq!(results.len(), 5);
}

#[test]
fn hnsw_batch_search_large() {
    let mut idx = HnswIndex::new(HnswConfig { dim: 4, m: 8, ..Default::default() });
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32; 4]);
    }
    let queries: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 4]).collect();
    let results = idx.batch_search(&queries, 3);
    assert_eq!(results.len(), 50);
}

#[test]
fn hnsw_compact_preserves_search() {
    let mut idx = HnswIndex::new(HnswConfig { dim: 4, m: 8, ..Default::default() });
    for i in 0..20u64 {
        idx.insert(i, vec![i as f32; 4]);
    }
    let _rate = idx.compact();
    let results = idx.search(&vec![5.0; 4], 3);
    assert!(!results.is_empty());
    assert!(results.len() <= 3);
}
