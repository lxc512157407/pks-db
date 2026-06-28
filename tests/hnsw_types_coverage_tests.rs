//! HNSW types.rs 专项覆盖测试
//!
//! 覆盖目标：HnswConfig + Default + HnswIndex (new/len/is_empty/get/config) +
//! FastHnswStats/RevisitingPgStats + get_neighbors_layer 间接覆盖（通过 insert/search/compress）
//! 铁律 17 §4：通过 public API 间接覆盖 pub(super) get_neighbors_layer

use pks_db::storage::vector::{HnswConfig, HnswIndex, VectorId};

/// HnswConfig::default() 必须返回所有字段的文档化默认值
#[test]
fn hnsw_config_default_all_fields_match_constants() {
    // Arrange & Act
    let cfg = HnswConfig::default();

    // Assert — 9 字段精确值（对标 hnsw/types.rs L56-66）
    assert_eq!(cfg.m, 16, "m 默认应为 16");
    assert_eq!(cfg.m0, 32, "m0 默认应为 32（2×m）");
    assert_eq!(cfg.ef_construction, 200, "ef_construction 默认应为 200");
    assert_eq!(cfg.ef_search, 100, "ef_search 默认应为 100");
    assert!(
        (cfg.level_mult - 1.0 / 16.0f64.ln()).abs() < 1e-15,
        "level_mult 应为 1/ln(m)"
    );
    assert_eq!(cfg.dim, 128, "dim 默认应为 128");
    assert_eq!(cfg.pq_m, 0, "pq_m 默认 0 表示不压缩");
    assert_eq!(cfg.search_patience, 5, "search_patience 默认 5");
    // metric 是 DistanceMetric，验证 Debug 可打印即可（跨模块类型不硬编码变体）
    let _ = format!("{:?}", cfg.metric);
}

/// HnswConfig 应支持自定义构造 + Clone + Debug
#[test]
fn hnsw_config_custom_constructor_and_clone_debug() {
    // Arrange — 自定义配置
    let cfg = HnswConfig {
        m: 8,
        m0: 16,
        ef_construction: 50,
        ef_search: 25,
        level_mult: 0.5,
        metric: pks_db::storage::vector::DistanceMetric::L2,
        dim: 4,
        pq_m: 2,
        search_patience: 3,
    };

    // Act — Clone + Debug
    let cloned = cfg.clone();
    let debug_str = format!("{:?}", cfg);

    // Assert — Clone 等价
    assert_eq!(cloned.m, 8);
    assert_eq!(cloned.dim, 4);
    assert_eq!(cloned.pq_m, 2);
    assert_eq!(cloned.search_patience, 3);
    // Debug 包含结构体名
    assert!(debug_str.contains("HnswConfig"), "Debug 应包含类型名");
}

/// HnswIndex::new() 创建的空索引状态正确
#[test]
fn hnsw_index_new_empty_state() {
    // Arrange
    let cfg = HnswConfig::default();

    // Act
    let idx = HnswIndex::new(cfg);

    // Assert — 空索引所有状态
    assert_eq!(idx.len(), 0, "新索引 len 应为 0");
    assert!(idx.is_empty(), "新索引应 is_empty");
}

/// HnswIndex::config() 返回创建时传入的配置引用
#[test]
fn hnsw_index_config_returns_reference_with_correct_dim() {
    // Arrange — 自定义 dim
    let cfg = HnswConfig {
        dim: 256,
        ..HnswConfig::default()
    };
    let idx = HnswIndex::new(cfg);

    // Act
    let returned_cfg = idx.config();

    // Assert — 返回的配置 dim 匹配
    assert_eq!(returned_cfg.dim, 256, "config() 应返回自定义 dim");
}

/// HnswIndex::get() 在空索引上返回 None
#[test]
fn hnsw_index_get_returns_none_for_missing_id_empty() {
    // Arrange
    let idx = HnswIndex::new(HnswConfig::default());

    // Act
    let result = idx.get(42);

    // Assert
    assert!(result.is_none(), "空索引 get 应返回 None");
}

/// HnswIndex::get() 在插入后返回 Some(向量引用)
#[test]
fn hnsw_index_get_returns_some_after_insert() {
    // Arrange — dim=4 自定义配置
    let cfg = HnswConfig {
        dim: 4,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(cfg);
    let vec = vec![1.0, 2.0, 3.0, 4.0];
    let id: VectorId = 100;

    // Act — insert 来自 insert.rs 同 impl 块
    idx.insert(id, vec.clone());

    // Assert — get 返回向量引用
    assert_eq!(idx.len(), 1, "插入后 len 应为 1");
    assert!(!idx.is_empty(), "插入后应非空");
    let got = idx.get(id).expect("get 应返回 Some");
    assert_eq!(got, &vec, "get 返回的向量应匹配");
}

/// HnswIndex::get() 对已插入但查询不同 id 返回 None
#[test]
fn hnsw_index_get_returns_none_for_uninserted_id_after_insert() {
    // Arrange
    let cfg = HnswConfig {
        dim: 4,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(cfg);
    idx.insert(1, vec![1.0; 4]);

    // Act
    let result = idx.get(999);

    // Assert
    assert!(result.is_none(), "未插入的 id 应返回 None");
}

/// insert 多个向量建立图，间接覆盖 get_neighbors_layer 非压缩路径（L159-165）
#[test]
fn get_neighbors_layer_non_compressed_path_via_insert_multi_vectors() {
    // Arrange — dim=4, m=4 建立密集图
    let cfg = HnswConfig {
        dim: 4,
        m: 4,
        m0: 8,
        ef_construction: 10,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(cfg);

    // Act — 插入 8 个向量，内部 insert 会调用 get_neighbors_layer 查找邻居
    // （此时 compressed_neighbor_cache 为 None，走 L159-165 原始 neighbors 路径）
    for i in 0..8u64 {
        let v = vec![i as f32, (i + 1) as f32, (i + 2) as f32, (i + 3) as f32];
        idx.insert(i, v);
    }

    // Assert — 图结构已建立，len 正确
    assert_eq!(idx.len(), 8, "8 个向量应全部插入");
    // 验证 get 对所有 id 返回 Some
    for i in 0..8u64 {
        assert!(idx.get(i).is_some(), "id={} 应可 get", i);
    }
}

/// compress_all_neighbors 后再 search，间接覆盖 get_neighbors_layer 压缩路径（L146-157）
#[test]
fn get_neighbors_layer_compressed_path_via_compress_then_search() {
    // Arrange — dim=4 建立图后压缩
    let cfg = HnswConfig {
        dim: 4,
        m: 4,
        m0: 8,
        ef_construction: 10,
        ef_search: 10,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(cfg);
    for i in 0..10u64 {
        let v = vec![i as f32, (i * 2) as f32, (i * 3) as f32, (i + 1) as f32];
        idx.insert(i, v);
    }

    // Act — 压缩邻居列表（填充 compressed_neighbor_cache）
    let compressed_count = idx.compress_all_neighbors();

    // Assert — 至少有部分节点被压缩（compressed_neighbor_cache 非空）
    assert!(
        compressed_count > 0,
        "应至少压缩 1 个节点的邻居列表"
    );

    // 压缩后 search 会走 get_neighbors_layer 的压缩路径（L146-157）
    // search 方法间接调用 get_neighbors_layer 解压邻居
    let results = idx.search(&[0.0, 0.0, 0.0, 1.0], 5);
    assert!(
        !results.is_empty(),
        "压缩后 search 应返回非空结果（覆盖压缩解压路径）"
    );
}

/// remove 后 tombstoned_nodes 非空，get_neighbors_layer 压缩路径触发墓碑过滤（L151-153）
#[test]
fn get_neighbors_layer_compressed_filters_tombstoned_after_remove() {
    // Arrange — dim=4 建立图
    let cfg = HnswConfig {
        dim: 4,
        m: 4,
        m0: 8,
        ef_construction: 10,
        ef_search: 10,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(cfg);
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32, (i + 1) as f32, 0.0, 0.0]);
    }

    // Act — 压缩 + 删除某节点（填充 tombstoned_nodes）
    idx.compress_all_neighbors();
    let removed = idx.remove(5);

    // Assert — remove 返回 true
    assert!(removed, "remove(5) 应返回 true");

    // search 后走压缩路径 + 墓碑过滤（L151-153 retain 过滤）
    let results = idx.search(&[0.0, 1.0, 0.0, 0.0], 5);
    // 结果不应包含已删除的 id=5
    assert!(
        !results.iter().any(|(id, _)| *id == 5),
        "搜索结果不应包含已删除的 id=5（墓碑过滤生效）"
    );
}

/// FastHnswStats 结构可构造 + Clone + Debug
#[test]
fn fast_hnsw_stats_construction_clone_debug() {
    // Arrange
    use pks_db::storage::vector::FastHnswStats;
    let stats = FastHnswStats {
        pruned_edges: 10,
        added_bi_edges: 5,
        total_edges: 100,
    };

    // Act
    let cloned = stats.clone();
    let debug = format!("{:?}", stats);

    // Assert
    assert_eq!(cloned.pruned_edges, 10);
    assert_eq!(cloned.added_bi_edges, 5);
    assert_eq!(cloned.total_edges, 100);
    assert!(debug.contains("FastHnswStats"), "Debug 应包含类型名");
}

/// RevisitingPgStats 结构可构造 + Clone + Debug
#[test]
fn revisiting_pg_stats_construction_clone_debug() {
    // Arrange
    use pks_db::storage::vector::RevisitingPgStats;
    let stats = RevisitingPgStats {
        total_pruned: 20,
        total_bidirectional: 8,
        total_edges: 50,
    };

    // Act
    let cloned = stats.clone();
    let debug = format!("{:?}", stats);

    // Assert
    assert_eq!(cloned.total_pruned, 20);
    assert_eq!(cloned.total_bidirectional, 8);
    assert_eq!(cloned.total_edges, 50);
    assert!(debug.contains("RevisitingPgStats"), "Debug 应包含类型名");
}

/// insert 后 snapshot 返回完整向量集，验证 HnswIndex 内部状态一致性
#[test]
fn hnsw_index_snapshot_returns_all_inserted_vectors() {
    // Arrange
    let cfg = HnswConfig {
        dim: 4,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(cfg);
    idx.insert(10, vec![1.0; 4]);
    idx.insert(20, vec![2.0; 4]);
    idx.insert(30, vec![3.0; 4]);

    // Act
    let snap = idx.snapshot();

    // Assert — snapshot 包含全部 3 个向量
    assert_eq!(snap.len(), 3, "snapshot 应返回 3 个向量");
    let ids: Vec<u64> = snap.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&10), "snapshot 应含 id=10");
    assert!(ids.contains(&20), "snapshot 应含 id=20");
    assert!(ids.contains(&30), "snapshot 应含 id=30");
}
