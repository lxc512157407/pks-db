//! 向量水印持久化往返集成测试（铁律 16：集成测试位于 tests/ 目录）。
//!
//! 验证 `VectorWatermark` 的 M54 持久化机制闭环：
//! - `embed` → `save_state`（写 JSON）→ 模拟进程重启（`new` + `load_state`）→ `verify`
//! - `state_path = None` 时跳过持久化
//! - `state_path` 指向不存在文件时 `new()` 不 panic、不报错
//!
//! 仅使用 `pks_db` 的公开 API，不访问任何私有字段。

use std::path::PathBuf;

use pks_db::storage::vector::{
    DistanceMetric, HnswConfig, HnswIndex, VectorWatermark, WatermarkConfig,
};
use tempfile::TempDir;

/// 构造 dim=8 的 HNSW 索引并插入 `num_vectors` 个确定性"随机"向量。
///
/// 数量选择 25：默认 m0=32 / ef_construction=200 下，绝大多数 level=0 节点的
/// 底层邻居数 ≥ 3，满足 `find_transparent_nodes` 的透明节点判据。
fn build_index_with_vectors(num_vectors: u64) -> HnswIndex {
    let config = HnswConfig {
        dim: 8,
        m: 16,
        m0: 32,
        ef_construction: 200,
        metric: DistanceMetric::Cosine,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    for id in 0..num_vectors {
        index.insert(id, deterministic_vector(id, 8));
    }
    index
}

/// 基于 `id` 生成确定性 8 维向量，避免测试依赖外部 RNG 或工作目录。
///
/// 用 wrapping 散列让向量在 [-1, 1)^8 空间中分散，保证 HNSW 邻居多样性。
fn deterministic_vector(id: u64, dim: usize) -> Vec<f32> {
    (0..dim)
        .map(|j| {
            let seed = id
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .wrapping_add((j as u64).wrapping_mul(0x1000_0003_19E6_EFB9));
            // 取高 8 位映射到 [-1.0, 1.0)，覆盖单位超球面常见分布
            let q = (seed >> 40) & 0xFF;
            (q as f32 / 128.0) - 1.0
        })
        .collect()
}

/// 测试 1：embed → save → 模拟重启 → new+load → verify 完整往返。
///
/// 验证点：
/// - `embed` 后 `state_path` 文件被创建且非空
/// - 全新 `VectorWatermark` 实例（drop 原实例后）通过 `new` 自动 `load_state`
/// - 恢复后的实例 `verify` 同一索引能得到 confidence > 0
/// - 恢复后验证的 total_bits 与嵌入时返回的 bit 数一致
#[test]
fn test_watermark_save_load_roundtrip() {
    // Arrange — 构造临时 state_path + 含足够透明节点的索引
    let dir = TempDir::new().expect("创建临时目录失败");
    let state_path: PathBuf = dir.path().join("wm_state.json");

    let mut index = build_index_with_vectors(25);
    assert!(!index.is_empty(), "索引应包含向量");

    let config = WatermarkConfig {
        secret_key: 0xCAFE_BABE,
        capacity: 128,
        transparency_threshold: 10,
        bits_per_neighbor_list: 2,
    };
    let data = b"test";

    // Act 1 — 第一次嵌入并自动 save_state
    let embedded_bits = {
        let mut wm = VectorWatermark::new(config.clone(), Some(state_path.clone()));
        let n = wm.embed(&mut index, data).expect("嵌入水印失败");
        assert!(n > 0, "至少应嵌入 1 bit，否则后续 verify 无意义");
        // wm 离开作用域被 drop，模拟进程结束
        n
    };

    // Assert 1 — 状态文件已生成且非空（持久化真实发生）
    let metadata = std::fs::metadata(&state_path).expect("state_path 文件应已创建");
    assert!(metadata.len() > 0, "状态文件不应为空");

    // Act 2 — 模拟进程重启：全新实例从磁盘 load_state 恢复 internal state
    let restored_wm = VectorWatermark::new(config, Some(state_path.clone()));

    // Assert 2 — 恢复后 verify 仍能识别水印（同一索引未改动）
    let result = restored_wm.verify(&index, data);
    assert_eq!(
        result.total_bits, embedded_bits,
        "恢复后应验证与嵌入时相同数量的 bits"
    );
    assert!(
        result.confidence > 0.0,
        "恢复后置信度应 > 0，实际为 {}",
        result.confidence
    );
}

/// 测试 2：`state_path = None` 时 embed 成功但不创建任何文件。
#[test]
fn test_watermark_no_state_path_skips_persistence() {
    // Arrange
    let dir = TempDir::new().expect("创建临时目录失败");
    let untouched = dir.path().join("should_not_exist.json");

    let mut index = build_index_with_vectors(25);

    // Act — 不传 state_path，embed 仍应成功
    let mut wm = VectorWatermark::new(WatermarkConfig::default(), None);
    let bits = wm.embed(&mut index, b"abc").expect("嵌入水印失败");

    // Assert — 嵌入有效但未落盘
    assert!(bits > 0, "嵌入应成功，返回嵌入 bit 数");
    assert!(
        !untouched.exists(),
        "state_path = None 时不应创建任何文件"
    );
}

/// 测试 3：`state_path` 指向不存在文件时 `new()` 不 panic 不报错。
///
/// `load_state` 对缺失文件应静默返回 `Ok(())`，恢复后实例处于干净的初始状态。
#[test]
fn test_watermark_load_nonexistent_file_no_error() {
    // Arrange — 指向不存在的文件
    let dir = TempDir::new().expect("创建临时目录失败");
    let ghost = dir.path().join("does_not_exist.json");
    assert!(!ghost.exists(), "前置条件：文件不应存在");

    // Act — 构造时不 panic 即通过
    let wm = VectorWatermark::new(WatermarkConfig::default(), Some(ghost));

    // Assert — 恢复后状态为空
    let stats = wm.stats();
    assert_eq!(
        stats.embedded_nodes, 0,
        "从不存在文件加载后不应有任何嵌入节点"
    );
}
