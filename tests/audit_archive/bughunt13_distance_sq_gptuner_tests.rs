//! ROUND-BugHunt-13：Distance + SqCodec + GPTuner 边界/异常 bug 猎杀

use pks_db::storage::vector::distance::{DistanceMetric, distance, normalize};
use pks_db::storage::vector::gptuner::{DatasetProfile, GPTuner, GPTunerConfig};
use pks_db::storage::vector::litune::{QueryObservation, TunableParam};
use pks_db::storage::vector::sq::{SqCodec, SqConfig};

#[test]
fn distance_l2_length_mismatch_consistent() {
    let a = vec![1.0f32, 2.0, 3.0, 4.0];
    let b = vec![1.0f32, 2.0];
    let d1 = distance(&a, &b, DistanceMetric::L2);
    let d2 = distance(&b, &a, DistanceMetric::L2);
    assert!((d1 - d2).abs() < 0.001, "d1={}, d2={}", d1, d2);
}

#[test]
fn distance_l2_same_zero() {
    let d = distance(&[1.0, 2.0, 3.0], &[1.0, 2.0, 3.0], DistanceMetric::L2);
    assert!((d - 0.0).abs() < 0.001);
}

#[test]
fn distance_l2_empty() {
    let d = distance(&[] as &[f32], &[] as &[f32], DistanceMetric::L2);
    assert_eq!(d, 0.0);
}

#[test]
fn distance_cosine_identical() {
    let d = distance(&[1.0, 2.0, 3.0], &[1.0, 2.0, 3.0], DistanceMetric::Cosine);
    assert!((d - 0.0).abs() < 0.001);
}

#[test]
fn distance_cosine_zero_vector() {
    let d = distance(&[0.0, 0.0, 0.0], &[1.0, 2.0, 3.0], DistanceMetric::Cosine);
    assert!((d - 1.0).abs() < 0.001);
}

#[test]
fn distance_ip_negative() {
    let d = distance(
        &[1.0, 2.0, 3.0],
        &[1.0, 2.0, 3.0],
        DistanceMetric::InnerProduct,
    );
    assert!(d < 0.0);
}

#[test]
fn normalize_inf_no_nan() {
    let mut v = vec![1.0f32, f32::INFINITY, 1.0f32];
    normalize(&mut v);
    for &x in &v {
        assert!(!x.is_nan(), "normalize produced NaN: {:?}", v);
    }
}

#[test]
fn normalize_zero_unchanged() {
    let mut v = vec![0.0f32, 0.0, 0.0];
    normalize(&mut v);
    for &x in &v {
        assert!((x - 0.0).abs() < 0.001);
    }
}

#[test]
fn normalize_unit() {
    let mut v = vec![3.0f32, 4.0f32];
    normalize(&mut v);
    assert!((v[0] - 0.6).abs() < 0.001);
    assert!((v[1] - 0.8).abs() < 0.001);
}

#[test]
fn sq_roundtrip() {
    let mut codec = SqCodec::new(SqConfig::new(4, DistanceMetric::L2));
    codec.train(&[vec![0.0, 1.0, 2.0, 3.0], vec![10.0, 20.0, 30.0, 40.0]]);
    let orig = vec![5.0, 10.0, 15.0, 20.0];
    let code = codec.encode(&orig).unwrap();
    let dec = codec.decode(&code).unwrap();
    let errs = codec.max_error();
    for i in 0..4 {
        assert!(
            (orig[i] - dec[i]).abs() <= errs[i] + 0.5,
            "dim {} err too large",
            i
        );
    }
}

#[test]
fn sq_constant_dim() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    codec.train(&[vec![5.0, 5.0], vec![5.0, 5.0]]);
    let code = codec.encode(&[5.0, 5.0]).unwrap();
    assert_eq!(code[0], 127);
    let dec = codec.decode(&code).unwrap();
    assert!((dec[0] - 5.0).abs() < 0.1);
}

#[test]
fn sq_untrained_err() {
    let codec = SqCodec::new(SqConfig::new(4, DistanceMetric::L2));
    assert!(codec.encode(&[1.0, 2.0, 3.0, 4.0]).is_err());
    assert!(codec.decode(&[0, 0, 0, 0]).is_err());
}

#[test]
fn sq_out_of_range_clamps() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    codec.train(&[vec![0.0, 10.0], vec![100.0, 20.0]]);
    assert_eq!(codec.encode(&[999.0, 999.0]).unwrap(), vec![255, 255]);
    assert_eq!(codec.encode(&[-999.0, -999.0]).unwrap(), vec![0, 0]);
}

#[test]
fn gptuner_small_dataset() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let rec = t.recommend(&DatasetProfile {
        vector_count: 100,
        dimensions: 64,
        avg_query_latency_us: 10.0,
        target_recall: 0.9,
        filter_selectivity: 1.0,
        growth_rate: 10,
        has_ssd: false,
        memory_mb: 1024,
    });
    assert_eq!(rec.params[&TunableParam::EfSearch], 50);
    assert_eq!(rec.params[&TunableParam::M], 8);
}

#[test]
fn gptuner_large_dataset() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    let rec = t.recommend(&DatasetProfile {
        vector_count: 10_000_000,
        dimensions: 256,
        avg_query_latency_us: 100.0,
        target_recall: 0.99,
        filter_selectivity: 0.05,
        growth_rate: 10000,
        has_ssd: true,
        memory_mb: 8192,
    });
    assert_eq!(rec.params[&TunableParam::EfSearch], 600);
    assert_eq!(rec.params[&TunableParam::M], 48);
    assert_eq!(rec.params[&TunableParam::Nprobe], 64);
}

#[test]
fn gptuner_feedback_retune() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    t.recommend(&DatasetProfile {
        vector_count: 10000,
        dimensions: 128,
        avg_query_latency_us: 100.0,
        target_recall: 0.9,
        filter_selectivity: 0.5,
        growth_rate: 0,
        has_ssd: false,
        memory_mb: 1024,
    });
    let ret = t.feedback(QueryObservation {
        latency_us: 80.0,
        recall: 0.5,
        query_count: 10,
    });
    assert!(ret.is_some());
}

#[test]
fn gptuner_feedback_normal_none() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    t.recommend(&DatasetProfile {
        vector_count: 10000,
        dimensions: 128,
        avg_query_latency_us: 100.0,
        target_recall: 0.9,
        filter_selectivity: 0.5,
        growth_rate: 0,
        has_ssd: false,
        memory_mb: 1024,
    });
    let ret = t.feedback(QueryObservation {
        latency_us: 80.0,
        recall: 0.88,
        query_count: 10,
    });
    assert!(ret.is_none());
}

#[test]
fn gptuner_stats() {
    let mut t = GPTuner::new(GPTunerConfig::default());
    t.recommend(&DatasetProfile {
        vector_count: 5000,
        dimensions: 64,
        avg_query_latency_us: 20.0,
        target_recall: 0.85,
        filter_selectivity: 1.0,
        growth_rate: 0,
        has_ssd: false,
        memory_mb: 512,
    });
    let s = t.stats();
    assert!(s.initialized);
    assert_eq!(s.recommendation_count, 1);
}
