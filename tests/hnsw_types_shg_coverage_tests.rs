//! HNSW types.rs — get_neighbors_layer 压缩/降级路径覆盖补充
//!
//! 补全 hnsw_types_coverage_tests.rs 未命中的 L144-166：
//! 默认 search() → search_impl → search_layer 不经过 get_neighbors_layer，
//! 只有 search_shg() 在上层下降（L37）和底层搜索（L169）才调用它。
//! 本文件通过 search_shg 覆盖 get_neighbors_layer 的 3 条路径：
//! - 压缩缓存命中（compress 后 search_shg）→ L146-157
//! - 墓碑过滤（compress + remove + search_shg）→ L151-153
//! - 降级路径（无 compress，cache=None，search_shg）→ L160-166

use pks_db::storage::vector::{HnswConfig, HnswIndex};

/// 构造 dim=4、m=4 的小型 HNSW 索引并插入 15 个向量。
///
/// 插入足够多的向量以提高 max_level > 1 的概率，
/// 从而触发 search_shg 上层下降阶段的 get_neighbors_layer 调用（L37）。
fn build_index_with_15_vectors() -> HnswIndex {
    let cfg = HnswConfig {
        dim: 4,
        m: 4,
        m0: 8,
        ef_construction: 10,
        ef_search: 20,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(cfg);
    // 插入 15 个分散向量，建立多层图结构
    for i in 0..15u64 {
        let v = vec![
            (i % 5) as f32,
            ((i + 1) % 5) as f32,
            ((i + 2) % 5) as f32,
            ((i + 3) % 5) as f32,
        ];
        idx.insert(i, v);
    }
    idx
}

/// 压缩缓存命中路径：compress 后 search_shg 走 get_neighbors_layer 的 L146-157。
///
/// compress_all_neighbors 设置 compressed_neighbor_cache=Some(cache)，
/// search_shg 调用 get_neighbors_layer 时 cache 命中 → decompress_layer → 返回。
#[test]
fn get_neighbors_layer_compressed_cache_hit_via_search_shg() {
    // Arrange — 建图 + 压缩邻居列表
    let mut idx = build_index_with_15_vectors();
    let compressed_count = idx.compress_all_neighbors();

    // Act — search_shg 调用 get_neighbors_layer（压缩路径）
    let results = idx.search_shg(&[0.0, 1.0, 2.0, 3.0], 5);

    // Assert — 压缩了节点 + 搜索返回非空结果（证明压缩解压路径走通）
    assert!(compressed_count > 0, "应至少压缩 1 个节点");
    assert!(!results.is_empty(), "压缩后 search_shg 应返回非空结果");
}

/// 墓碑过滤路径：compress + remove 后 search_shg 走 L151-153 retain 过滤。
///
/// compress 会清空旧墓碑（L233），但 remove 之后新增墓碑，
/// search_shg → get_neighbors_layer 压缩路径检测 tombstoned_nodes 非空 → retain 过滤。
#[test]
fn get_neighbors_layer_tombstone_filter_via_search_shg() {
    // Arrange — 建图 + 压缩 + 删除中间节点
    let mut idx = build_index_with_15_vectors();
    idx.compress_all_neighbors();
    let removed = idx.remove(7);

    // Act — search_shg 调用 get_neighbors_layer（压缩路径 + 墓碑过滤）
    let results = idx.search_shg(&[0.0, 1.0, 2.0, 3.0], 5);

    // Assert — remove 成功 + 结果不含已删除的 id=7（墓碑过滤生效）
    assert!(removed, "remove(7) 应返回 true");
    assert!(
        !results.iter().any(|(id, _)| *id == 7),
        "搜索结果不应包含已删除的 id=7（墓碑过滤生效）"
    );
}

/// 降级路径：无 compress（cache=None），search_shg 走 L160-166 原始 neighbors。
///
/// compressed_neighbor_cache 为 None 时，get_neighbors_layer 跳过压缩块，
/// 直接读 node.neighbors[layer]。
#[test]
fn get_neighbors_layer_fallback_no_cache_via_search_shg() {
    // Arrange — 建图但不压缩（cache=None）
    let idx = build_index_with_15_vectors();

    // Act — search_shg 调用 get_neighbors_layer（降级路径）
    let results = idx.search_shg(&[1.0, 2.0, 3.0, 4.0], 5);

    // Assert — 返回非空结果（证明降级路径走通）
    assert!(!results.is_empty(), "降级路径 search_shg 应返回非空结果");
}

/// 层越界降级：get_neighbors_layer 在 layer >= neighbors.len() 时返回 None（L163-165）。
///
/// 当 max_level 较低时，search_shg 上层下降请求的 layer 可能越界，
/// 触发 L161 的 `layer < node.neighbors.len()` 为 false → 返回 None。
#[test]
fn get_neighbors_layer_returns_none_when_layer_out_of_range() {
    // Arrange — 仅插入 2 个向量（max_level 很可能为 0 或 1）
    let cfg = HnswConfig {
        dim: 4,
        m: 4,
        m0: 8,
        ef_construction: 10,
        ef_search: 10,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(cfg);
    idx.insert(0, vec![1.0, 0.0, 0.0, 0.0]);
    idx.insert(1, vec![0.0, 1.0, 0.0, 0.0]);

    // Act — search_shg 在低 max_level 下仍应正常返回
    let results = idx.search_shg(&[1.0, 0.0, 0.0, 0.0], 2);

    // Assert — 不 panic，返回有效结果（覆盖越界降级分支）
    assert!(
        !results.is_empty(),
        "低层索引 search_shg 应返回非空结果"
    );
}
