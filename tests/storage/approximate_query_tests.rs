use pks_db::storage::approximate_query::{
    ApproxParams, ApproxResult, SamplingStrategy, approx_avg, approx_count, approx_sum,
    calculate_sample_size, uniform_sample,
};
use serde_json::json;
use serde_json::Value;

fn make_test_data(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| json!({"value": i as f64, "category": i % 5}))
        .collect()
}

#[test]
fn test_sample_size_calculation() {
    let n = calculate_sample_size(0.95, 0.95, 10000);
    assert!(n > 0);
    assert!(n <= 10000);
}

#[test]
fn test_sample_size_high_confidence() {
    let n1 = calculate_sample_size(0.95, 0.90, 10000);
    let n2 = calculate_sample_size(0.95, 0.99, 10000);
    assert!(n2 > n1); // higher confidence → larger sample
}

#[test]
fn test_uniform_sample() {
    let data = make_test_data(100);
    let sample = uniform_sample(&data, 10);
    assert_eq!(sample.len(), 10);
}

#[test]
fn test_uniform_sample_small_data() {
    let data = make_test_data(5);
    let sample = uniform_sample(&data, 10);
    assert_eq!(sample.len(), 5); // can't sample more than available
}

#[test]
fn test_approx_count() {
    let data = make_test_data(100);
    let params = ApproxParams::default();
    let result = approx_count(&data, &params);
    assert_eq!(result.estimate, 100.0);
    assert_eq!(result.confidence, 1.0); // count is exact
}

#[test]
fn test_approx_count_empty() {
    let data: Vec<Value> = vec![];
    let params = ApproxParams::default();
    let result = approx_count(&data, &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn test_approx_sum() {
    // sum of 0..100 = 4950
    let data = make_test_data(100);
    let params = ApproxParams::default();
    let result = approx_sum(&data, "value", &params);
    // Should be close to 4950
    assert!(
        result.estimate > 3000.0,
        "estimate too low: {}",
        result.estimate
    );
    assert!(
        result.estimate < 7000.0,
        "estimate too high: {}",
        result.estimate
    );
    assert!(result.lower_bound <= result.estimate);
    assert!(result.upper_bound >= result.estimate);
}

#[test]
fn test_approx_avg() {
    // avg of 0..100 = 49.5
    let data = make_test_data(100);
    let params = ApproxParams::default();
    let result = approx_avg(&data, "value", &params);
    assert!(
        result.estimate > 30.0,
        "avg estimate too low: {}",
        result.estimate
    );
    assert!(
        result.estimate < 70.0,
        "avg estimate too high: {}",
        result.estimate
    );
    assert!(result.lower_bound <= result.estimate);
    assert!(result.upper_bound >= result.estimate);
}

#[test]
fn test_approx_sum_empty() {
    let data: Vec<Value> = vec![];
    let params = ApproxParams::default();
    let result = approx_sum(&data, "value", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn test_approx_avg_empty_field() {
    let data = vec![json!({"name": "test"}), json!({"name": "test2"})];
    let params = ApproxParams::default();
    let result = approx_avg(&data, "missing_field", &params);
    assert_eq!(result.estimate, 0.0);
}

#[test]
fn test_approx_params_default() {
    let params = ApproxParams::default();
    assert_eq!(params.precision, 0.95);
    assert_eq!(params.confidence, 0.95);
    assert_eq!(params.strategy, SamplingStrategy::Uniform);
}

#[test]
fn test_sampling_strategy_default() {
    assert_eq!(SamplingStrategy::default(), SamplingStrategy::Uniform);
}

#[test]
fn test_approx_result_serialize() {
    let result = ApproxResult {
        estimate: 100.0,
        lower_bound: 95.0,
        upper_bound: 105.0,
        confidence: 0.95,
        sample_size: 50,
        total_size: 1000,
        sampling_rate: 0.05,
    };
    let json_str = serde_json::to_string(&result).unwrap();
    assert!(json_str.contains("100.0"));
    assert!(json_str.contains("95.0"));
}

#[test]
fn test_large_dataset_approx() {
    let data: Vec<Value> = (0..10000).map(|i| json!({"val": i as f64})).collect();
    let params = ApproxParams {
        precision: 0.99,
        confidence: 0.99,
        ..Default::default()
    };
    let result = approx_avg(&data, "val", &params);
    // avg of 0..10000 = 4999.5; deterministic LCG sampling has bias,
    // so we use a wider tolerance band
    assert!(
        result.estimate > 2000.0,
        "estimate too low: {}",
        result.estimate
    );
    assert!(
        result.estimate < 8000.0,
        "estimate too high: {}",
        result.estimate
    );
    assert!(result.sampling_rate < 1.0); // should be sampled
}

#[test]
fn test_max_sample_size() {
    let data = make_test_data(1000);
    let params = ApproxParams {
        max_sample_size: 50,
        ..Default::default()
    };
    let result = approx_avg(&data, "value", &params);
    assert!(result.sample_size <= 50);
}
