//! Plan 0 覆盖率补充 — IVF-PQ / VectorStore / VectorEngineRouter 未测功能点
//!
//! 覆盖功能点清单：
//! - P0 IVF-PQ 错误路径：#49 untrained insert / #50 dim mismatch / #52 empty search / #54 remove
//! - P0 VectorStore 核心：#73 compact / #74 find_near_duplicate / #64 bruteforce vs hnsw
//! - P1 Router：#81 batch_search / #84 active_engine / #89 set_engine / #90 index accessor

use pks_db::storage::vector::{
    DistanceMetric, EngineType, HnswConfig, IvfPqConfig, IvfPqIndex, RouterConfig,
    VectorEngineRouter, VectorStore,
};

/// 构造小规模 IvfPqConfig（nlist 小，确保少量数据即可训练）
fn small_ivf_config(dim: usize, m: usize) -> IvfPqConfig {
    IvfPqConfig {
        nlist: 4,
        nprobe: 2,
        m,
        dim,
        metric: DistanceMetric::L2,
        kmeans_iters: 5,
    }
}

/// 构造小规模 RouterConfig（IVF-PQ nlist 小，auto_pq 关闭）
fn small_router_config(dim: usize) -> RouterConfig {
    let m = if dim >= 8 { 4 } else { dim };
    RouterConfig {
        dim,
        metric: DistanceMetric::L2,
        auto_pq_threshold: 0,
        ivf_pq_config: small_ivf_config(dim, m),
        hnsw_config: HnswConfig {
            dim,
            metric: DistanceMetric::L2,
            ..Default::default()
        },
        ..Default::default()
    }
}

// ============================================================================
// P0 #49: IVF-PQ 未训练时 insert 返回 false
// ============================================================================

/// 未训练的 IvfPqIndex 拒绝 insert，返回 false 且不 panic
#[test]
fn ivf_pq_insert_untrained_returns_false_or_error() {
    // Arrange
    let mut index = IvfPqIndex::new(small_ivf_config(16, 4));
    // Act
    let ok = index.insert(1, vec![1.0f32; 16]);
    // Assert
    assert!(!ok, "未训练时 insert 必须返回 false");
    assert_eq!(index.len(), 0, "拒绝插入后总数不应增加");
    assert!(!index.is_trained(), "未调用 train 前不应标记为已训练");
}

// ============================================================================
// P0 #50: IVF-PQ 维度不匹配时 insert 返回 false
// ============================================================================

/// 训练后插入维度不匹配的向量应被拒绝
#[test]
fn ivf_pq_insert_dim_mismatch_returns_false_or_error() {
    // Arrange — 训练 dim=16 的索引
    let mut index = IvfPqIndex::new(small_ivf_config(16, 4));
    let train_data: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    index.train(&train_data);
    assert!(index.is_trained(), "训练应成功");
    // Act — 插入 dim=32 的向量
    let ok = index.insert(1, vec![2.0f32; 32]);
    // Assert
    assert!(!ok, "维度不匹配时 insert 必须返回 false");
    assert_eq!(index.len(), 0, "拒绝插入后总数不应增加");
}

// ============================================================================
// P0 #52: IVF-PQ 未训练时 search 返回空
// ============================================================================

/// 未训练的 IvfPqIndex search 应返回空结果
#[test]
fn ivf_pq_search_untrained_returns_empty() {
    // Arrange
    let index = IvfPqIndex::new(small_ivf_config(16, 4));
    // Act
    let results = index.search(&[1.0f32; 16], 5);
    // Assert
    assert!(results.is_empty(), "未训练时 search 必须返回空");
}

// ============================================================================
// P0 #54: IVF-PQ remove 后 search 不含已删 ID
// ============================================================================

/// 删除向量后，search 结果不应包含该 ID
#[test]
fn ivf_pq_remove_excludes_id_from_search() {
    // Arrange
    let mut index = IvfPqIndex::new(small_ivf_config(8, 4));
    let train_data: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 8]).collect();
    index.train(&train_data);
    index.insert(10, vec![1.0f32; 8]);
    index.insert(20, vec![5.0f32; 8]);
    index.insert(30, vec![9.0f32; 8]);
    // 删除前确认 id=10 可被搜到
    let before = index.search(&[1.0f32; 8], 3);
    assert!(
        before.iter().any(|(id, _)| *id == 10),
        "删除前 id=10 应在搜索结果中"
    );
    // Act
    let removed = index.remove(10);
    // Assert
    assert!(removed, "remove 应返回 true");
    let after = index.search(&[1.0f32; 8], 3);
    assert!(
        after.iter().all(|(id, _)| *id != 10),
        "删除后 id=10 不应出现在搜索结果"
    );
}

// ============================================================================
// P0 #73: VectorStore compact 后数据完整性不变
// ============================================================================

/// 插入+删除产生碎片后 compact，数据量和搜索结果应保持一致
#[test]
fn vector_store_compact_preserves_data() {
    // Arrange — 使用 L2 度量便于 bruteforce 对比
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        ..Default::default()
    });
    for i in 0..20u64 {
        let base = i as f32;
        assert!(store.insert(i, vec![base, base + 1.0, base + 2.0, base + 3.0], None));
    }
    // 制造碎片
    for i in 0..10u64 {
        assert!(store.remove(i), "remove id={i} 应成功");
    }
    let len_before = store.len();
    assert_eq!(len_before, 10, "删除后应剩 10 条");
    let query = vec![15.0, 16.0, 17.0, 18.0];
    let brute_before = store.search_bruteforce(&query, 5);
    // Act
    let _frag_rate = store.compact();
    // Assert — compact 不改变存活数据
    assert_eq!(store.len(), len_before, "compact 不应改变存活数据量");
    let brute_after = store.search_bruteforce(&query, 5);
    assert_eq!(
        brute_after.len(),
        brute_before.len(),
        "compact 前后结果数应一致"
    );
    let ids_before: std::collections::HashSet<u64> = brute_before.iter().map(|r| r.id).collect();
    let ids_after: std::collections::HashSet<u64> = brute_after.iter().map(|r| r.id).collect();
    assert_eq!(ids_before, ids_after, "compact 前后 top-K ID 集合应一致");
}

// ============================================================================
// P0 #74: VectorStore find_near_duplicate 找到高相似向量
// ============================================================================

/// 插入高相似向量对后，find_near_duplicate 应返回匹配结果
#[test]
fn vector_store_find_near_duplicate_finds_similar() {
    // Arrange
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        ..Default::default()
    });
    let target = vec![1.0, 2.0, 3.0, 4.0];
    let near = vec![1.01, 2.01, 3.01, 4.01]; // 与 target 极相似
    let far = vec![100.0, 200.0, 300.0, 400.0]; // 完全不同
    assert!(store.insert(1, target.clone(), None));
    assert!(store.insert(2, near, None));
    assert!(store.insert(3, far, None));
    // Act — 阈值设为 1.0（L2 距离），应覆盖 target 自身和 near
    let dup = store.find_near_duplicate(&target, 1.0);
    // Assert
    assert!(dup.is_some(), "应找到近重复向量");
    let (id, dist) = dup.expect("已验证 Some");
    assert!(id == 1 || id == 2, "近重复应是 id=1 或 id=2，实际 {id}");
    assert!(dist <= 1.0, "距离应 ≤ 阈值，实际 {dist}");
}

// ============================================================================
// P0 #64: VectorStore bruteforce 与 HNSW 在小数据集上 top-1 一致
// ============================================================================

/// 小数据集上暴力搜索与 HNSW 搜索的 top-1 应一致（L2 度量）
#[test]
fn vector_store_bruteforce_matches_hnsw_small_scale() {
    // Arrange — L2 度量，确保两种搜索使用相同距离定义
    let mut store = VectorStore::with_config(HnswConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        ..Default::default()
    });
    for i in 0..10u64 {
        let base = i as f32 * 3.0; // 间距 3 避免等距歧义
        assert!(store.insert(i, vec![base, base + 1.0, base + 2.0, base + 3.0], None));
    }
    // id=1 = [3,4,5,6]，query 偏向 id=1（L2 距离 1.0 vs id=2 的 9.0）
    let query = vec![3.5, 4.5, 5.5, 6.5];
    // Act
    let brute = store.search_bruteforce(&query, 3);
    let hnsw = store.search(&query, 3);
    // Assert — 小数据集 HNSW 应精确
    assert!(
        !brute.is_empty() && !hnsw.is_empty(),
        "两种搜索都应返回结果"
    );
    assert_eq!(brute[0].id, hnsw[0].id, "暴力搜索与 HNSW 的 top-1 应一致");
}

// ============================================================================
// P1 #81: Router batch_search 与逐条 search 一致
// ============================================================================

/// 小批量 batch_search 与逐条 search 结果一致（未训练 IvfPq 时均走 Hnsw）
#[test]
fn router_batch_search_consistent_with_single() {
    // Arrange
    let mut router = VectorEngineRouter::new(small_router_config(8));
    for i in 0..20u64 {
        let b = i as f32;
        router.insert(
            i,
            vec![
                b,
                b + 1.0,
                b + 2.0,
                b + 3.0,
                b + 4.0,
                b + 5.0,
                b + 6.0,
                b + 7.0,
            ],
        );
    }
    let queries: Vec<Vec<f32>> = vec![
        vec![2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
        vec![10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0],
    ];
    // Act — batch_search 对小批量（<32）内部逐条调用 self.search
    let batch = router.batch_search(&queries, 3);
    let single_0 = router.search(&queries[0], 3);
    let single_1 = router.search(&queries[1], 3);
    // Assert
    assert_eq!(batch.len(), 2, "批量搜索应返回 2 组结果");
    assert_eq!(batch[0].len(), single_0.len(), "第 1 组结果数应一致");
    assert_eq!(batch[1].len(), single_1.len(), "第 2 组结果数应一致");
    if !(batch[0].is_empty() || single_0.is_empty()) {
        assert_eq!(
            batch[0][0].0, single_0[0].0,
            "batch[0] 的 top-1 ID 应与逐条一致"
        );
    }
}

// ============================================================================
// P1 #84: Router 默认引擎类型为 Hnsw
// ============================================================================

/// 新建 Router 后 active_engine 和 current_engine 应为 Hnsw
#[test]
fn router_active_engine_returns_expected_type() {
    // Arrange
    let config = RouterConfig {
        dim: 8,
        ..Default::default()
    };
    // Act
    let router = VectorEngineRouter::new(config);
    // Assert
    assert_eq!(
        router.active_engine(),
        EngineType::Hnsw,
        "默认 active_engine 应为 Hnsw"
    );
    assert_eq!(
        router.current_engine(),
        EngineType::Hnsw,
        "默认 current_engine 应为 Hnsw"
    );
}

// ============================================================================
// P1 #89: Router set_engine 后数据仍可见
// ============================================================================

/// 切换引擎来回后，数据仍可通过 len/snapshot/search 验证可见
#[test]
fn router_set_engine_preserves_data_visibility() {
    // Arrange — nlist=4，插入 10 条数据足以训练 IvfPq
    let mut router = VectorEngineRouter::new(small_router_config(8));
    for i in 0..10u64 {
        let b = i as f32;
        router.insert(
            i,
            vec![
                b,
                b + 1.0,
                b + 2.0,
                b + 3.0,
                b + 4.0,
                b + 5.0,
                b + 6.0,
                b + 7.0,
            ],
        );
    }
    let len_before = router.len();
    let snap_before = router.snapshot().len();
    // Act — 切换到 IvfPq（触发训练），再切回 Hnsw
    router.set_engine(EngineType::IvfPq);
    router.set_engine(EngineType::Hnsw);
    // Assert — 数据未丢失
    assert_eq!(router.len(), len_before, "切换引擎后 len 不应变");
    assert_eq!(router.snapshot().len(), snap_before, "snapshot 数量不应变");
    let results = router.search(&[2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0], 3);
    assert!(!results.is_empty(), "切换后搜索应仍能找到数据");
}

// ============================================================================
// P1 #90: Router index 访问器返回有效引用
// ============================================================================

/// hnsw_index() 返回有效索引，ivf_pq_index() 返回 Some（Router 始终持有实例）
#[test]
fn router_index_accessor_returns_some() {
    // Arrange
    let router = VectorEngineRouter::new(small_router_config(8));
    // Act
    let hnsw = router.hnsw_index();
    let ivf = router.ivf_pq_index();
    // Assert
    assert_eq!(hnsw.config().dim, 8, "hnsw_index 维度应匹配");
    assert!(ivf.is_some(), "ivf_pq_index 应返回 Some");
    let ivf_ref = ivf.expect("已验证 Some");
    assert_eq!(ivf_ref.config().dim, 8, "ivf_pq_index 维度应匹配");
    assert!(!ivf_ref.is_trained(), "新建 Router 的 IvfPq 不应已训练");
}
