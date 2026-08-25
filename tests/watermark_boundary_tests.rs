//! ROUND-BugHunt-11: VectorWatermark 边界/异常测试
//!
//! 目标：
//! - 反序列化恢复的极端 query_frequency 不应让 record_query 溢出 panic
//! - bits_per_neighbor_list 极值不应让 embed 中容量计算溢出 panic
//! - 损坏/缺失状态文件、空 expected_data、无透明节点等边界不应破坏状态

use pks_db::storage::vector::{
    DistanceMetric, HnswConfig, HnswIndex, VectorWatermark, WatermarkConfig,
};
use std::panic::catch_unwind;
use tempfile::TempDir;

fn hnsw_config(dim: usize) -> HnswConfig {
    HnswConfig {
        dim,
        m: 16,
        m0: 32,
        ef_construction: 200,
        metric: DistanceMetric::Cosine,
        ..Default::default()
    }
}

fn deterministic_vector(id: u64, dim: usize) -> Vec<f32> {
    (0..dim)
        .map(|j| {
            let seed = id
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add((j as u64).wrapping_mul(0x1000_0003_19E6_EFB9));
            ((seed >> 40) & 0xFF) as f32 / 128.0 - 1.0
        })
        .collect()
}

fn build_index(num_vectors: u64) -> HnswIndex {
    let mut index = HnswIndex::new(hnsw_config(8));
    for id in 0..num_vectors {
        index.insert(id, deterministic_vector(id, 8));
    }
    index
}

#[test]
fn watermark_record_query_after_loaded_u64_max_does_not_panic() {
    let dir = TempDir::new().unwrap();
    let state_path = dir.path().join("wm_state_max_freq.json");
    std::fs::write(
        &state_path,
        r#"[{"0":[1,2]},[0],[170],{"0":18446744073709551615}]"#,
    )
    .unwrap();

    let mut wm = VectorWatermark::new(WatermarkConfig::default(), Some(state_path));
    let result = catch_unwind(std::panic::AssertUnwindSafe(|| {
        wm.record_query(0);
    }));

    assert!(
        result.is_ok(),
        "record_query 对 u64::MAX 计数应饱和而不是溢出 panic"
    );
}

#[test]
fn watermark_embed_bits_per_neighbor_list_usize_max_does_not_panic() {
    let mut index = build_index(25);
    let config = WatermarkConfig {
        secret_key: 0xA11CE,
        capacity: 8,
        transparency_threshold: u64::MAX,
        bits_per_neighbor_list: usize::MAX,
    };
    let mut wm = VectorWatermark::new(config, None);

    let result = catch_unwind(std::panic::AssertUnwindSafe(|| wm.embed(&mut index, b"x")));
    assert!(
        result.is_ok(),
        "bits_per_neighbor_list=usize::MAX 时 embed 不应乘法溢出 panic"
    );
    let embedded = result
        .unwrap()
        .expect("极值 bits_per_neighbor_list 下仍应嵌入有限水印");
    assert_eq!(embedded, 8, "capacity=8 时最多嵌入 8 bit");
}

#[test]
fn watermark_embed_capacity_zero_returns_zero_without_panic() {
    let mut index = build_index(25);
    let config = WatermarkConfig {
        capacity: 0,
        bits_per_neighbor_list: 1,
        ..Default::default()
    };
    let mut wm = VectorWatermark::new(config, None);

    let result = wm.embed(&mut index, b"x");
    assert_eq!(result, Ok(0));
    let stats = wm.stats();
    assert_eq!(stats.embedded_nodes, 0);
    assert_eq!(stats.watermark_size, 1);
}

#[test]
fn watermark_embed_empty_data_is_error() {
    let mut index = build_index(25);
    let mut wm = VectorWatermark::new(WatermarkConfig::default(), None);
    let result = wm.embed(&mut index, b"");
    assert!(result.is_err());
}

#[test]
fn watermark_embed_without_transparent_nodes_is_error() {
    let mut index = HnswIndex::new(hnsw_config(8));
    index.insert(1, deterministic_vector(1, 8));
    let mut wm = VectorWatermark::new(WatermarkConfig::default(), None);
    let result = wm.embed(&mut index, b"x");
    assert!(result.is_err());
}

#[test]
fn watermark_verify_empty_state_returns_zero_confidence() {
    let index = build_index(10);
    let wm = VectorWatermark::new(WatermarkConfig::default(), None);
    let result = wm.verify(&index, b"x");
    assert!(!result.detected);
    assert_eq!(result.matched_bits, 0);
    assert_eq!(result.total_bits, 0);
    assert_eq!(result.confidence, 0.0);
    assert!(result.extracted_data.is_empty());
}

#[test]
fn watermark_new_with_corrupt_state_file_falls_back_to_empty_state() {
    let dir = TempDir::new().unwrap();
    let state_path = dir.path().join("corrupt.json");
    std::fs::write(&state_path, "not valid json").unwrap();

    let wm = VectorWatermark::new(WatermarkConfig::default(), Some(state_path));
    let stats = wm.stats();
    assert_eq!(stats.embedded_nodes, 0);
    assert_eq!(stats.watermark_size, 0);
}

#[test]
fn watermark_loaded_invalid_node_ids_are_ignored_by_verify() {
    let dir = TempDir::new().unwrap();
    let state_path = dir.path().join("invalid_nodes.json");
    std::fs::write(
        &state_path,
        r#"[{"4294967295":[1,2]},[4294967295],[255],{}]"#,
    )
    .unwrap();

    let index = build_index(5);
    let wm = VectorWatermark::new(WatermarkConfig::default(), Some(state_path));
    let result = wm.verify(&index, &[255]);
    assert!(!result.detected);
    assert_eq!(result.total_bits, 0);
}

#[test]
fn watermark_query_frequency_threshold_boundary_stats() {
    let mut wm = VectorWatermark::new(
        WatermarkConfig {
            transparency_threshold: 2,
            ..Default::default()
        },
        None,
    );

    wm.record_query(1);
    wm.record_query(2);
    wm.record_query(2);
    wm.record_query(3);
    wm.record_query(3);
    wm.record_query(3);

    let stats = wm.stats();
    assert_eq!(
        stats.transparent_count, 2,
        "频率 <= threshold 的已记录节点应计入 transparent_count"
    );
}
