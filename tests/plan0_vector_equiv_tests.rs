//! Plan 0 / 铁律 23 防线 0 — 向量检索等价性确认与审核者补充场景测试
//!
//! 覆盖目标（对应 docs/feature-inventory/vector_search.md）：
//! - VEC-21: VectorStore::get_metadata 直接测试（原仅间接覆盖）
//! - VEC-27: 二进制 metadata 编解码 + search_filtered 过滤路径
//! - VEC-33: GraphVectorIndex LSH 加速候选集（>1000 节点退化/召回测试）
//! - VEC-36: GraphVectorIndex::stats() 直接测试
//! - 审核者补充场景 1-7：维度异常、重复 id 覆盖、删除语义、k 边界、
//!   Cosine/L2 排序差异、metadata 过滤、semantic_join 阈值边界
//!
//! 去重声明：vector_tests.rs 已覆盖 HnswIndex 基础 insert/search/k=0/zero/dim1-1024；
//! round5_vector_tests.rs 已覆盖 PksEngine 基础 CRUD。本文件仅补充上述未精确断言的缺口。

use std::collections::HashMap;

use pks_db::storage::vector::{
    distance, DistanceMetric, GraphEdge, GraphVectorIndex, GraphVectorNode, HnswConfig, HnswIndex,
    VectorStore,
};

// ============================================================================
// VEC-21: VectorStore::get_metadata 直接测试
// ============================================================================

/// VEC-21: 插入带 JSON 元数据的向量后，get_metadata 应回解码后的等价 JSON
#[test]
fn get_metadata_returns_decoded_json_for_inserted_meta() {
    // Arrange — 构造 4 维存储并插入带元数据的向量
    let mut store = VectorStore::new(4);
    let meta = r#"{"category":"fruit","price":"9.9"}"#;
    assert!(
        store.insert(1, vec![1.0, 0.0, 0.0, 0.0], Some(meta.into())),
        "维度匹配时应插入成功"
    );

    // Act — 读取元数据
    let decoded = store.get_metadata(1).expect("已插入元数据应返回 Some");

    // Assert — 解码后的 JSON 应包含原始键值（二进制 KV 往返一致）
    assert!(
        decoded.contains("fruit"),
        "解码 JSON 应包含 category 值 fruit"
    );
    assert!(decoded.contains("9.9"), "解码 JSON 应包含 price 值 9.9");
}

/// VEC-21: 未插入元数据的 id，get_metadata 应返回 None
#[test]
fn get_metadata_none_for_id_without_meta() {
    // Arrange — 插入向量但不带元数据
    let mut store = VectorStore::new(4);
    assert!(
        store.insert(10, vec![1.0, 1.0, 1.0, 1.0], None),
        "无元数据插入应成功"
    );

    // Act & Assert — 无元数据 → None；不存在的 id → None
    assert!(store.get_metadata(10).is_none(), "未插入元数据应返回 None");
    assert!(store.get_metadata(999).is_none(), "不存在的 id 应返回 None");
}

/// VEC-21: 对同一 id 重新插入新元数据后，get_metadata 应反映最新值
#[test]
fn get_metadata_reflects_update_on_reinsert() {
    // Arrange — 先插入旧元数据
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], Some(r#"{"v":"old"}"#.into()));

    // Act — 重新插入新元数据
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], Some(r#"{"v":"new"}"#.into()));
    let decoded = store.get_metadata(1).expect("重插后应仍有元数据");

    // Assert — 元数据应更新为 new，不含 old
    assert!(
        decoded.contains("new") && !decoded.contains("old"),
        "重新插入后元数据应反映最新值"
    );
}

// ============================================================================
// VEC-27: 二进制 metadata 编解码 + 过滤路径
// ============================================================================

/// VEC-27: get_metadata_raw 应返回非空二进制字节（证明内部存储为二进制 KV）
#[test]
fn get_metadata_raw_returns_binary_bytes() {
    // Arrange
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], Some(r#"{"k":"val"}"#.into()));

    // Act
    let raw = store.get_metadata_raw(1).expect("应有二进制元数据");

    // Assert — 二进制 KV 格式非空，且包含原始值的 UTF-8 字节
    assert!(!raw.is_empty(), "二进制元数据不应为空");
    assert!(
        raw.windows(3).any(|w| w == b"val"),
        "二进制元数据应包含值的 UTF-8 字节"
    );
}

/// VEC-27: insert_raw_meta 写入自定义二进制字节后，get_metadata 应回解码
#[test]
fn insert_raw_meta_roundtrips_custom_bytes() {
    // Arrange — 手工构造二进制 KV: key="t", value="ok"
    // 格式: [key_len:1][key][val_len:2 LE][val]
    let mut binary = vec![1u8]; // key_len = 1
    binary.extend_from_slice(b"t"); // key = "t"
    binary.extend_from_slice(&2u16.to_le_bytes()); // val_len = 2
    binary.extend_from_slice(b"ok"); // val = "ok"

    let mut store = VectorStore::new(2);
    // Act — 用原始二进制写入元数据
    assert!(
        store.insert_raw_meta(5, vec![1.0, 0.0], Some(binary)),
        "insert_raw_meta 应成功"
    );

    // Assert — 解码后应包含键 t 和值 ok
    let decoded = store.get_metadata(5).expect("应有元数据");
    assert!(decoded.contains("ok"), "原始二进制元数据应正确解码");
}

/// 审核者场景 6: search_filtered 应仅返回元数据匹配过滤条件的向量
#[test]
fn search_filtered_returns_only_matching_metadata() {
    // Arrange — 两个向量，元数据不同
    let mut store = VectorStore::new(4);
    store.insert(
        1,
        vec![1.0, 0.0, 0.0, 0.0],
        Some(r#"{"cat":"fruit"}"#.into()),
    );
    store.insert(
        2,
        vec![0.9, 0.1, 0.0, 0.0],
        Some(r#"{"cat":"tool"}"#.into()),
    );

    // Act — 过滤器：仅保留元数据包含 "fruit" 的条目
    let results = store.search_filtered(
        &[1.0, 0.0, 0.0, 0.0],
        10,
        |_id, bytes| bytes.windows(5).any(|w| w == b"fruit"),
        100,
    );

    // Assert — 结果中应有 id=1，不应有 id=2
    let ids: Vec<u64> = results.iter().map(|r| r.id).collect();
    assert!(ids.contains(&1), "元数据匹配 fruit 的向量应在结果中");
    assert!(!ids.contains(&2), "元数据不匹配的向量应被过滤排除");
}

// ============================================================================
// VEC-36: GraphVectorIndex::stats() 直接测试
// ============================================================================

/// VEC-36: stats().node_count 应等于已插入的节点数
#[test]
fn stats_node_count_matches_inserted() {
    // Arrange
    let mut idx = GraphVectorIndex::new(4, DistanceMetric::L2);
    for i in 0..5u64 {
        idx.add_node(GraphVectorNode {
            id: i,
            label: "a".into(),
            embedding: vec![i as f32; 4],
            properties: HashMap::new(),
        });
    }

    // Act
    let stats = idx.stats();

    // Assert
    assert_eq!(stats.node_count, 5, "节点计数应等于插入数");
}

/// VEC-36: stats().edge_count 应正确统计无向边（双向邻接表 /2）
#[test]
fn stats_edge_count_counts_undirected_edges() {
    // Arrange — 添加 2 个节点和 3 条边
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(GraphVectorNode {
        id: 1,
        label: "a".into(),
        embedding: vec![1.0, 0.0],
        properties: HashMap::new(),
    });
    idx.add_node(GraphVectorNode {
        id: 2,
        label: "a".into(),
        embedding: vec![0.0, 1.0],
        properties: HashMap::new(),
    });
    idx.add_node(GraphVectorNode {
        id: 3,
        label: "a".into(),
        embedding: vec![0.0, 0.0],
        properties: HashMap::new(),
    });
    idx.add_edge(GraphEdge {
        source: 1,
        target: 2,
        label: "r".into(),
        weight: 1.0,
    });
    idx.add_edge(GraphEdge {
        source: 2,
        target: 3,
        label: "r".into(),
        weight: 1.0,
    });
    idx.add_edge(GraphEdge {
        source: 1,
        target: 3,
        label: "r".into(),
        weight: 1.0,
    });

    // Act
    let stats = idx.stats();

    // Assert — 3 条无向边，邻接表双向存储，stats 内部 /2
    assert_eq!(stats.edge_count, 3, "无向边计数应为 3");
}

/// VEC-36: stats().labels 应收集所有出现的标签
#[test]
fn stats_labels_collects_unique_labels() {
    // Arrange — 3 个不同标签
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::Cosine);
    for (id, label) in [(1u64, "x"), (2, "y"), (3, "z")] {
        idx.add_node(GraphVectorNode {
            id,
            label: label.into(),
            embedding: vec![id as f32, 0.0],
            properties: HashMap::new(),
        });
    }

    // Act
    let stats = idx.stats();

    // Assert — labels 应包含全部 3 个标签
    assert_eq!(stats.labels.len(), 3, "应有 3 个标签");
    assert!(stats.labels.contains(&"x".to_string()), "应包含 x");
    assert!(stats.labels.contains(&"y".to_string()), "应包含 y");
    assert!(stats.labels.contains(&"z".to_string()), "应包含 z");
}

// ============================================================================
// VEC-33: GraphVectorIndex LSH 加速候选集（>1000 节点退化/召回测试）
// ============================================================================

/// VEC-33: 节点数 ≤1000 时走暴力扫描路径，结果应正确排序
#[test]
fn graph_vector_search_bruteforce_under_1000_nodes() {
    // Arrange — 50 个节点，embedding = [i, i, i, i]
    let mut idx = GraphVectorIndex::new(4, DistanceMetric::L2);
    for i in 0..50u64 {
        idx.add_node(GraphVectorNode {
            id: i,
            label: "v".into(),
            embedding: vec![i as f32; 4],
            properties: HashMap::new(),
        });
    }

    // Act — 查询 [25;4]，最近的是 node 25
    let results = idx.vector_search(&[25.0f32; 4], 3);

    // Assert — top-1 应为 node 25，距离 0
    assert!(!results.is_empty(), "暴力路径应返回结果");
    assert_eq!(results[0].0, 25, "最近邻应为 node 25");
    assert!((results[0].1 - 0.0).abs() < 1e-5, "精确匹配距离应接近 0");
}

/// VEC-33: 节点数 >1000 时走 LSH ANN 路径，精确匹配的最近邻不应丢失（防召回退化）
#[test]
fn graph_vector_search_lsh_finds_exact_match_over_1000_nodes() {
    // Arrange — 1001 个节点，embedding = [i, i, i, i]（全部共线，确保同一 LSH 桶）
    let mut idx = GraphVectorIndex::new(4, DistanceMetric::L2);
    for i in 0..1001u64 {
        idx.add_node(GraphVectorNode {
            id: i,
            label: "v".into(),
            embedding: vec![i as f32; 4],
            properties: HashMap::new(),
        });
    }

    // Act — 查询 [500;4]，触发 LSH 路径（n > 1000）
    let results = idx.vector_search(&[500.0f32; 4], 5);

    // Assert — LSH 路径不应丢失精确匹配的最近邻 node 500
    assert!(!results.is_empty(), "LSH 路径应返回结果");
    assert_eq!(
        results[0].0, 500,
        "LSH 路径 top-1 应为精确匹配 node 500（防召回退化）"
    );
    assert!((results[0].1 - 0.0).abs() < 1e-5, "精确匹配距离应接近 0");
}

/// VEC-33: LSH 路径返回的结果应按距离升序排列
#[test]
fn graph_vector_search_lsh_results_sorted_by_distance() {
    // Arrange — 1001 个节点
    let mut idx = GraphVectorIndex::new(4, DistanceMetric::L2);
    for i in 0..1001u64 {
        idx.add_node(GraphVectorNode {
            id: i,
            label: "v".into(),
            embedding: vec![i as f32; 4],
            properties: HashMap::new(),
        });
    }

    // Act
    let results = idx.vector_search(&[500.0f32; 4], 10);

    // Assert — 距离应单调递增
    for w in results.windows(2) {
        assert!(w[0].1 <= w[1].1 + 1e-5, "LSH 结果应按距离升序排列");
    }
}

// ============================================================================
// 审核者场景 1: 维度不匹配、空向量、全零向量、NaN/Inf 向量
// ============================================================================

/// 维度不匹配时 VectorStore::insert 应返回 false（不静默丢弃）
#[test]
fn vectorstore_insert_rejects_dim_mismatch() {
    // Arrange — 4 维存储
    let mut store = VectorStore::new(4);

    // Act & Assert — 3 维向量插入 4 维存储应返回 false
    assert!(
        !store.insert(1, vec![1.0, 2.0, 3.0], None),
        "维度不匹配应返回 false"
    );
    assert_eq!(store.len(), 0, "拒绝后存储应为空");
}

/// 全零向量应可正常插入和搜索（Cosine 边界：零范数）
#[test]
fn vectorstore_insert_accepts_zero_vector() {
    // Arrange
    let mut store = VectorStore::new(4);

    // Act — 插入全零向量
    let ok = store.insert(1, vec![0.0f32; 4], None);

    // Assert — 应接受，且可搜索到
    assert!(ok, "全零向量应可插入");
    let results = store.search(&[0.0f32; 4], 1);
    assert!(results.iter().any(|r| r.id == 1), "全零向量应可被搜索到");
}

/// NaN 查询向量不应导致 panic，结果长度应 ≤ k
#[test]
fn vectorstore_search_nan_query_no_panic() {
    // Arrange — 插入若干正常向量
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(2, vec![0.0, 1.0, 0.0, 0.0], None);

    // Act — 用含 NaN 的查询搜索（不应 panic）
    let results = store.search(&[f32::NAN, 0.0, 0.0, 0.0], 5);

    // Assert — 唯一可保证的不变式：结果数 ≤ k
    assert!(results.len() <= 5, "NaN 查询结果数不应超过 k");
}

/// Inf 查询向量不应导致 panic，结果长度应 ≤ k
#[test]
fn vectorstore_search_inf_query_no_panic() {
    // Arrange
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);

    // Act — 用含 Inf 的查询搜索
    let results = store.search(&[f32::INFINITY, 0.0, 0.0, 0.0], 3);

    // Assert
    assert!(results.len() <= 3, "Inf 查询结果数不应超过 k");
}

// ============================================================================
// 审核者场景 2: 重复 id 插入后的覆盖/替换语义
// ============================================================================

/// VectorStore 对同一 id 重复插入后，len() 应保持 1（覆盖而非追加）
#[test]
fn vectorstore_reinsert_same_id_keeps_len_one() {
    // Arrange
    let mut store = VectorStore::new(4);

    // Act — 同一 id 插入两次不同向量
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(1, vec![0.0, 1.0, 0.0, 0.0], None);

    // Assert — len 应为 1，不是 2（id_map 覆盖语义）
    assert_eq!(store.len(), 1, "重复 id 插入应覆盖，len 保持 1");
}

/// HnswIndex 对同一 id 重复插入后，len() 应保持 1
#[test]
fn hnsw_reinsert_same_id_keeps_len_one() {
    // Arrange
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);

    // Act
    index.insert(42, vec![1.0, 0.0, 0.0, 0.0]);
    index.insert(42, vec![0.0, 1.0, 0.0, 0.0]);

    // Assert
    assert_eq!(index.len(), 1, "HnswIndex 重复 id 插入应覆盖，len 保持 1");
}

// ============================================================================
// 审核者场景 3: 删除后搜索不能返回已删除节点，删除不存在 id 返回 false
// ============================================================================

/// 删除向量后，搜索结果不应包含已删除的 id
#[test]
fn vectorstore_remove_excludes_from_search() {
    // Arrange — 插入两个向量
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(2, vec![0.0, 1.0, 0.0, 0.0], None);

    // Act — 删除 id=1
    let removed = store.remove(1);

    // Assert — 删除成功，搜索不再返回 id=1
    assert!(removed, "删除已存在的 id 应返回 true");
    let results = store.search(&[1.0, 0.0, 0.0, 0.0], 10);
    assert!(
        !results.iter().any(|r| r.id == 1),
        "已删除的 id 不应出现在搜索结果中"
    );
}

/// 删除不存在的 id 时，VectorStore::remove 应返回 false
#[test]
fn vectorstore_remove_nonexistent_returns_false() {
    // Arrange
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);

    // Act & Assert — 删除不存在的 id
    assert!(!store.remove(999), "删除不存在的 id 应返回 false");
}

/// 删除不存在的 id 时，HnswIndex::remove 应返回 false
#[test]
fn hnsw_remove_nonexistent_returns_false() {
    // Arrange
    let config = HnswConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = HnswIndex::new(config);
    index.insert(1, vec![1.0, 0.0, 0.0, 0.0]);

    // Act & Assert
    assert!(!index.remove(999), "HnswIndex 删除不存在的 id 应返回 false");
}

// ============================================================================
// 审核者场景 4: k=0、k>len、空索引搜索（VectorStore 层）
// ============================================================================

/// VectorStore 搜索 k=0 应返回空结果
#[test]
fn vectorstore_search_k_zero_returns_empty() {
    // Arrange
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);

    // Act
    let results = store.search(&[1.0, 0.0, 0.0, 0.0], 0);

    // Assert
    assert!(results.is_empty(), "k=0 应返回空结果");
}

/// VectorStore 搜索 k>len 时，结果数应 ≤ len（不越界）
#[test]
fn vectorstore_search_k_exceeds_len_clamps() {
    // Arrange — 仅 2 个向量
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(2, vec![0.0, 1.0, 0.0, 0.0], None);

    // Act — k=100 远超 len=2
    let results = store.search(&[0.5, 0.5, 0.0, 0.0], 100);

    // Assert
    assert!(results.len() <= 2, "k>len 时结果数不应超过实际向量数");
}

/// VectorStore 空索引搜索应返回空结果
#[test]
fn vectorstore_search_empty_store_returns_empty() {
    // Arrange — 空存储
    let mut store = VectorStore::new(4);

    // Act
    let results = store.search(&[1.0, 0.0, 0.0, 0.0], 10);

    // Assert
    assert!(results.is_empty(), "空索引搜索应返回空结果");
}

/// search_cached 命中缓存时应返回同一结果；插入新向量后缓存必须失效。
#[test]
fn vectorstore_search_cached_reuses_and_invalidates_semantic_cache() {
    // Arrange
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    let query = [1.0, 0.0, 0.0, 0.0];

    // Act
    let first = store.search_cached(&query, 1);
    let cached = store.search_cached(&query, 1);
    store.insert(2, vec![1.0, 0.0, 0.0, 0.0], None);
    let refreshed = store.search_cached(&query, 2);

    // Assert
    assert_eq!(first.len(), 1);
    assert_eq!(cached.len(), first.len(), "第二次查询应复用缓存结果");
    assert_eq!(cached[0].id, first[0].id);
    assert!(
        refreshed.iter().any(|r| r.id == 2),
        "插入新向量后 semantic cache 必须失效并返回新数据"
    );
}

// ============================================================================
// 审核者场景 5: Cosine/L2 在同一数据集下排序差异的精确断言
// ============================================================================

/// 同一 query 和候选集下，Cosine 和 L2 应产生不同的最近邻排序
#[test]
fn cosine_and_l2_produce_different_rankings() {
    // Arrange — query=[1,0], a=[1,1], b=[10,0]
    //   Cosine(query,b)=0 < Cosine(query,a)≈0.293 → Cosine 认为 b 更近
    //   L2(query,a)=1     < L2(query,b)=9          → L2 认为 a 更近
    let query = [1.0f32, 0.0];
    let a = [1.0f32, 1.0];
    let b = [10.0f32, 0.0];

    // Act
    let cos_a = distance(&query, &a, DistanceMetric::Cosine);
    let cos_b = distance(&query, &b, DistanceMetric::Cosine);
    let l2_a = distance(&query, &a, DistanceMetric::L2);
    let l2_b = distance(&query, &b, DistanceMetric::L2);

    // Assert — Cosine 排序与 L2 排序相反
    assert!(
        cos_b < cos_a,
        "Cosine 应认为 b 更近 (cos_b={} < cos_a={})",
        cos_b,
        cos_a
    );
    assert!(
        l2_a < l2_b,
        "L2 应认为 a 更近 (l2_a={} < l2_b={})",
        l2_a,
        l2_b
    );
}

// ============================================================================
// 审核者场景 7: GraphVector semantic_join 阈值边界
// ============================================================================

/// semantic_join: 距离等于阈值时应匹配（dist <= threshold 语义）
#[test]
fn semantic_join_includes_distance_equal_to_threshold() {
    // Arrange — a=[0,0], b=[3,4], L2 距离=5.0
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(GraphVectorNode {
        id: 1,
        label: "a".into(),
        embedding: vec![0.0, 0.0],
        properties: HashMap::new(),
    });
    idx.add_node(GraphVectorNode {
        id: 2,
        label: "b".into(),
        embedding: vec![3.0, 4.0],
        properties: HashMap::new(),
    });

    // Act — 阈值恰好等于距离 5.0
    let results = idx.semantic_join("a", "b", 5.0);

    // Assert — dist 5.0 <= 5.0 → 匹配
    assert_eq!(results.len(), 1, "距离等于阈值时应匹配 (<= 语义)");
}

/// semantic_join: 距离大于阈值时应排除
#[test]
fn semantic_join_excludes_distance_above_threshold() {
    // Arrange — 同上，L2 距离=5.0
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(GraphVectorNode {
        id: 1,
        label: "a".into(),
        embedding: vec![0.0, 0.0],
        properties: HashMap::new(),
    });
    idx.add_node(GraphVectorNode {
        id: 2,
        label: "b".into(),
        embedding: vec![3.0, 4.0],
        properties: HashMap::new(),
    });

    // Act — 阈值 4.99 < 距离 5.0
    let results = idx.semantic_join("a", "b", 4.99);

    // Assert
    assert!(results.is_empty(), "距离大于阈值时应被排除");
}

/// semantic_join: 阈值略大于距离时应匹配，且无匹配时返回空
#[test]
fn semantic_join_returns_empty_when_no_match() {
    // Arrange — 两个标签但向量相距很远
    let mut idx = GraphVectorIndex::new(2, DistanceMetric::L2);
    idx.add_node(GraphVectorNode {
        id: 1,
        label: "a".into(),
        embedding: vec![0.0, 0.0],
        properties: HashMap::new(),
    });
    idx.add_node(GraphVectorNode {
        id: 2,
        label: "b".into(),
        embedding: vec![100.0, 100.0],
        properties: HashMap::new(),
    });

    // Act — 阈值极小
    let results = idx.semantic_join("a", "b", 0.001);

    // Assert
    assert!(results.is_empty(), "无匹配对时应返回空");
}
