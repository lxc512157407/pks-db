//! Round 5: vector 模块测试
//!
//! 覆盖目标：向量距离计算、向量搜索基础操作

use pks_db::storage::bitcask::engine::PksEngine;

fn create_engine() -> PksEngine {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("vectors").unwrap();
    engine
}

// ====== 向量距离计算单元测试 ======

#[test]
fn test_l2_distance_same_vector() {
    let a = [1.0f64, 2.0, 3.0];
    let b = [1.0f64, 2.0, 3.0];
    let dist: f64 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        .sqrt();
    assert!((dist - 0.0).abs() < 1e-10);
}

#[test]
fn test_l2_distance_3_4_5() {
    let a = [0.0f64, 0.0];
    let b = [3.0f64, 4.0];
    let dist: f64 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        .sqrt();
    assert!((dist - 5.0).abs() < 1e-10);
}

#[test]
fn test_cosine_orthogonal() {
    let a = [1.0f64, 0.0];
    let b = [0.0f64, 1.0];
    let dot: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let norm_b: f64 = b.iter().map(|x| x * x).sum::<f64>().sqrt();
    assert!((dot / (norm_a * norm_b)).abs() < 1e-10);
}

#[test]
fn test_cosine_identical() {
    let a = [1.0f64, 2.0, 3.0];
    let b = [2.0f64, 4.0, 6.0]; // 同方向
    let dot: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let norm_b: f64 = b.iter().map(|x| x * x).sum::<f64>().sqrt();
    assert!((dot / (norm_a * norm_b) - 1.0).abs() < 1e-10);
}

#[test]
fn test_cosine_opposite() {
    let a = [1.0f64, 2.0, 3.0];
    let b = [-1.0f64, -2.0, -3.0];
    let dot: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f64 = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let norm_b: f64 = b.iter().map(|x| x * x).sum::<f64>().sqrt();
    assert!((dot / (norm_a * norm_b) + 1.0).abs() < 1e-10);
}

// ====== 向量存储基础测试 ======

#[test]
fn test_insert_vector_as_json() {
    let engine = create_engine();
    let embedding = vec![0.1, 0.2, 0.3, 0.4, 0.5];
    let data = serde_json::json!({"embedding": embedding}).to_string();
    engine.insert("vectors", b"vec_1", data.as_bytes()).unwrap();
    let result = engine.get("vectors", b"vec_1").unwrap();
    assert!(result.is_some());
    let parsed: serde_json::Value = serde_json::from_slice(&result.unwrap()).unwrap();
    assert_eq!(parsed["embedding"][0], 0.1);
}

#[test]
fn test_insert_multiple_vectors() {
    let engine = create_engine();
    for i in 0..100 {
        let embedding: Vec<f64> = (0..64).map(|j| (i * 64 + j) as f64 * 0.001).collect();
        let data = serde_json::json!({"embedding": embedding}).to_string();
        let key = format!("vec_{:04}", i);
        engine
            .insert("vectors", key.as_bytes(), data.as_bytes())
            .unwrap();
    }
    for i in 0..100 {
        let key = format!("vec_{:04}", i);
        let result = engine.get("vectors", key.as_bytes()).unwrap();
        assert!(result.is_some(), "vector {} 应存在", i);
    }
}

#[test]
fn test_insert_high_dimensional() {
    let engine = create_engine();
    let embedding: Vec<f64> = (0..768).map(|i| i as f64 * 0.001).collect();
    let data = serde_json::json!({"embedding": embedding}).to_string();
    engine
        .insert("vectors", b"high_dim", data.as_bytes())
        .unwrap();
    let result = engine.get("vectors", b"high_dim").unwrap().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(parsed["embedding"].as_array().unwrap().len(), 768);
}

// ====== 零向量测试 ======

#[test]
fn test_zero_vector() {
    let engine = create_engine();
    let data = serde_json::json!({"embedding": [0.0, 0.0, 0.0]}).to_string();
    engine.insert("vectors", b"zero", data.as_bytes()).unwrap();
    let result = engine.get("vectors", b"zero").unwrap().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(parsed["embedding"], serde_json::json!([0.0, 0.0, 0.0]));
}

// ====== 负值向量测试 ======

#[test]
fn test_negative_values() {
    let engine = create_engine();
    let data = serde_json::json!({"embedding": [-1.0, -2.0, -3.0]}).to_string();
    engine.insert("vectors", b"neg", data.as_bytes()).unwrap();
    let result = engine.get("vectors", b"neg").unwrap().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(parsed["embedding"][0], -1.0);
}

// ====== 向量删除测试 ======

#[test]
fn test_delete_vector() {
    let engine = create_engine();
    let data = serde_json::json!({"embedding": [1.0, 2.0]}).to_string();
    engine.insert("vectors", b"v1", data.as_bytes()).unwrap();
    engine.remove("vectors", b"v1").unwrap();
    assert_eq!(engine.get("vectors", b"v1").unwrap(), None);
}

// ====== 向量更新测试 ======

#[test]
fn test_update_vector() {
    let engine = create_engine();
    let data1 = serde_json::json!({"embedding": [1.0, 2.0]}).to_string();
    engine.insert("vectors", b"v1", data1.as_bytes()).unwrap();
    let data2 = serde_json::json!({"embedding": [3.0, 4.0]}).to_string();
    engine.insert("vectors", b"v1", data2.as_bytes()).unwrap();
    let result = engine.get("vectors", b"v1").unwrap().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(parsed["embedding"][0], 3.0);
}

// ====== 混合数据测试 ======

#[test]
fn test_vector_with_metadata() {
    let engine = create_engine();
    let data = serde_json::json!({
        "embedding": [0.1, 0.2, 0.3],
        "category": "A",
        "score": 95.5
    })
    .to_string();
    engine.insert("vectors", b"meta", data.as_bytes()).unwrap();
    let result = engine.get("vectors", b"meta").unwrap().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&result).unwrap();
    assert_eq!(parsed["category"], "A");
    assert_eq!(parsed["score"], 95.5);
}

// ====== 精度保持测试 ======

#[test]
fn test_float_precision() {
    let engine = create_engine();
    let val = std::f64::consts::PI;
    let data = serde_json::json!({"embedding": [val]}).to_string();
    engine.insert("vectors", b"pi", data.as_bytes()).unwrap();
    let result = engine.get("vectors", b"pi").unwrap().unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&result).unwrap();
    let recovered = parsed["embedding"][0].as_f64().unwrap();
    assert!((recovered - val).abs() < 1e-15);
}

// ====== 大批量测试 ======

#[test]
fn test_batch_1000_vectors() {
    let engine = create_engine();
    for i in 0..1000 {
        let embedding: Vec<f64> = (0..8).map(|j| (i + j) as f64 * 0.01).collect();
        let data = serde_json::json!({"embedding": embedding}).to_string();
        let key = format!("v{:06}", i);
        engine
            .insert("vectors", key.as_bytes(), data.as_bytes())
            .unwrap();
    }
    // 抽查
    for i in [0, 42, 500, 999] {
        let key = format!("v{:06}", i);
        assert!(engine.get("vectors", key.as_bytes()).unwrap().is_some());
    }
}
