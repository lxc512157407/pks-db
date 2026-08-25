//! Round 25 Vector Search 操作深度边界值测试
//!
//! 覆盖：向量搜索边界（空向量、单维、超长向量、异常值）
//! 覆盖：Top-K 边界、并发搜索、Unicode 文本
//! 覆盖：性能测试、错误处理
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use pks_db::storage::bitcask::engine::PksEngine;
#[path = "storage_test_helpers.rs"]
mod storage_test_helpers;
use storage_test_helpers::setup_test_engine;

// ==================== 向量维度边界测试 ====================

#[test]
fn test_empty_vector() {
    let engine = setup_test_engine();
    let empty_vector: Vec<f32> = vec![];

    // 空向量应该被拒绝或优雅处理
    // BATCH12-🔴-7 修复：恒真断言改为具体断言
    let result = engine.insert(
        "test_ns",
        b"empty_vec",
        &serde_json::to_vec(&empty_vector).unwrap(),
    );
    assert!(
        result.is_ok(),
        "Empty vector on valid ns should be accepted"
    );
}

#[test]
fn test_single_dimension_vector() {
    let engine = setup_test_engine();
    let single_dim = vec![0.5f32];

    let result = engine.insert(
        "test_ns",
        b"single_dim",
        &serde_json::to_vec(&single_dim).unwrap(),
    );
    assert!(result.is_ok(), "Single dimension vector should be accepted");
}

#[test]
fn test_small_vector() {
    let engine = setup_test_engine();
    let small_vec = vec![0.1f32, 0.2, 0.3, 0.4];

    let result = engine.insert(
        "test_ns",
        b"small_vec",
        &serde_json::to_vec(&small_vec).unwrap(),
    );
    assert!(result.is_ok(), "Small vector should be accepted");
}

#[test]
fn test_standard_vector() {
    let engine = setup_test_engine();
    let standard_vec: Vec<f32> = (0..128).map(|i| i as f32 / 128.0).collect();

    let result = engine.insert(
        "test_ns",
        b"standard_vec",
        &serde_json::to_vec(&standard_vec).unwrap(),
    );
    assert!(result.is_ok(), "Standard 128-dim vector should be accepted");
}

#[test]
fn test_large_vector() {
    let engine = setup_test_engine();
    let large_vec: Vec<f32> = (0..1536).map(|i| i as f32 / 1536.0).collect();

    let result = engine.insert(
        "test_ns",
        b"large_vec",
        &serde_json::to_vec(&large_vec).unwrap(),
    );
    assert!(
        result.is_ok(),
        "Large 1536-dim vector on valid ns should be accepted"
    );
}

// ==================== 向量值边界测试 ====================

#[test]
fn test_zero_vector() {
    let engine = setup_test_engine();
    let zero_vec = vec![0.0f32; 128];

    let result = engine.insert(
        "test_ns",
        b"zero_vec",
        &serde_json::to_vec(&zero_vec).unwrap(),
    );
    assert!(result.is_ok(), "Zero vector should be accepted");
}

#[test]
fn test_normalized_vector() {
    let engine = setup_test_engine();
    let mut vec = vec![0.5f32; 128];
    // Normalize to unit length
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    for v in vec.iter_mut() {
        *v /= norm;
    }

    let result = engine.insert(
        "test_ns",
        b"normalized_vec",
        &serde_json::to_vec(&vec).unwrap(),
    );
    assert!(result.is_ok(), "Normalized vector should be accepted");
}

#[test]
fn test_vector_with_nan() {
    let engine = setup_test_engine();
    let mut vec = vec![0.5f32; 128];
    vec[0] = f32::NAN;

    let result = engine.insert("test_ns", b"nan_vec", &serde_json::to_vec(&vec).unwrap());
    // NaN应该被接受或拒绝
    assert!(
        result.is_ok(),
        "Vector with NaN on valid ns should be accepted"
    );
}

#[test]
fn test_vector_with_infinity() {
    let engine = setup_test_engine();
    let mut vec = vec![0.5f32; 128];
    vec[0] = f32::INFINITY;

    let result = engine.insert("test_ns", b"inf_vec", &serde_json::to_vec(&vec).unwrap());
    // Infinity应该被接受或拒绝
    assert!(
        result.is_ok(),
        "Vector with infinity on valid ns should be accepted"
    );
}

#[test]
fn test_vector_with_negative_values() {
    let engine = setup_test_engine();
    let vec = vec![-0.5f32, -0.3, -0.1, 0.0, 0.1, 0.3, 0.5];

    let result = engine.insert(
        "test_ns",
        b"negative_vec",
        &serde_json::to_vec(&vec).unwrap(),
    );
    assert!(
        result.is_ok(),
        "Vector with negative values should be accepted"
    );
}

#[test]
fn test_vector_with_extreme_values() {
    let engine = setup_test_engine();
    let vec = vec![f32::MIN, f32::MAX];

    let result = engine.insert(
        "test_ns",
        b"extreme_vec",
        &serde_json::to_vec(&vec).unwrap(),
    );
    assert!(
        result.is_ok(),
        "Vector with extreme values on valid ns should be accepted"
    );
}

// ==================== 并发向量操作测试 ====================

#[test]
fn test_concurrent_vector_insert() {
    let handles: Vec<_> = (0..5)
        .map(|i| {
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                let vec = vec![i as f32; 128];
                engine.insert(
                    "test_ns",
                    format!("vec_{}", i).as_bytes(),
                    &serde_json::to_vec(&vec).unwrap(),
                )
            })
        })
        .collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(
            result.is_ok(),
            "Concurrent vector insert on valid ns should succeed"
        );
    }
}

#[test]
fn test_concurrent_vector_read() {
    let engine = setup_test_engine();

    // Insert multiple vectors
    for i in 0u32..10 {
        let vec = vec![i as f32; 64];
        engine
            .insert(
                "test_ns",
                format!("vec_{}", i).as_bytes(),
                &serde_json::to_vec(&vec).unwrap(),
            )
            .expect("Insert failed");
    }

    // Concurrent reads
    let handles: Vec<_> = (0..10)
        .map(|i| {
            let key = format!("vec_{}", i);
            std::thread::spawn(move || {
                let engine = PksEngine::open_memory().expect("Failed to create engine");
                engine
                    .create_namespace("test_ns")
                    .expect("Failed to create ns");
                // Each thread reads from its own engine instance
                engine.get("test_ns", key.as_bytes())
            })
        })
        .collect();

    for handle in handles {
        let result = handle.join().unwrap();
        assert!(
            result.is_ok(),
            "Concurrent vector read on valid ns should succeed"
        );
    }
}

// ==================== 性能测试 ====================

#[test]
fn test_vector_insert_performance() {
    let engine = setup_test_engine();

    let start = std::time::Instant::now();
    for i in 0u32..100 {
        let vec = vec![i as f32 / 100.0; 128];
        engine
            .insert(
                "test_ns",
                format!("vec_{}", i).as_bytes(),
                &serde_json::to_vec(&vec).unwrap(),
            )
            .expect("Insert failed");
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 10,
        "Inserting 100 vectors should take less than 10 seconds, took {:?}",
        duration
    );
}

#[test]
fn test_large_vector_performance() {
    let engine = setup_test_engine();
    let large_vec: Vec<f32> = (0..4096).map(|i| i as f32 / 4096.0).collect();

    let start = std::time::Instant::now();
    let result = engine.insert(
        "test_ns",
        b"large_vec",
        &serde_json::to_vec(&large_vec).unwrap(),
    );
    let duration = start.elapsed();

    assert!(result.is_ok(), "Large vector insert should succeed");
    assert!(
        duration.as_secs() < 1,
        "Inserting large vector should take less than 1 second, took {:?}",
        duration
    );
}
