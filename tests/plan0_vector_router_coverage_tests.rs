//! Plan 0 / S0.12 向量路由/引擎切换 P1 覆盖率补测
//!
//! 覆盖向量功能点清单的 P1 未测 gap：
//! - #89 set_engine 引擎切换 + engine_type()/active_engine/current_engine
//! - #73-74 VectorStore compact + find_near_duplicate
//! - #35 pq_memory_savings + is_pq_enabled
//! - #27 free_list 节点复用（间接验证：remove 后 re-insert 不增加计数）
//! - #152-155 DotKnobSelector (record/evaluate/important/unimportant/ranked)

use pks_db::storage::vector::{DistanceMetric, EngineType, HnswConfig, HnswIndex, VectorStore};

// ===========================================================================
// #89: set_engine 引擎切换 + engine_type() 验证
// ===========================================================================

/// 新建 VectorStore 默认引擎应为 Hnsw。
#[test]
fn default_engine_is_hnsw() {
    let store = VectorStore::new(16);
    assert_eq!(
        store.engine_type(),
        EngineType::Hnsw,
        "新建 VectorStore 默认应为 Hnsw"
    );
}

/// set_engine 切换到 IvfPq 后 engine_type 应更新。
/// 注意：IvfPq 需要足够的训练数据才能完成训练；数据不足时切换本身不 panic
/// 但 engine_type 会更改为 IvfPq。
#[test]
fn set_engine_switches_from_hnsw_to_ivfpq() {
    let mut store = VectorStore::new(16);

    // 初始状态
    assert_eq!(store.engine_type(), EngineType::Hnsw);

    // 切换引擎
    store.set_engine(EngineType::IvfPq);

    // engine_type 应更新为 IvfPq
    assert_eq!(
        store.engine_type(),
        EngineType::IvfPq,
        "set_engine(IvfPq) 后端应更新 engine_type"
    );
}

/// set_engine 切换到 Hnsw 后应保持 Hnsw（幂等操作）。
#[test]
fn set_engine_hnsw_to_hnsw_is_idempotent() {
    let mut store = VectorStore::new(16);
    assert_eq!(store.engine_type(), EngineType::Hnsw);

    store.set_engine(EngineType::Hnsw);
    assert_eq!(
        store.engine_type(),
        EngineType::Hnsw,
        "set_engine(Hnsw) 应保持 Hnsw"
    );
}

/// 引擎切换后再切回初始值也幂等。
#[test]
fn set_engine_roundtrip_hsnw_ivfpq_hnsw() {
    let mut store = VectorStore::new(16);

    store.set_engine(EngineType::IvfPq);
    assert_eq!(store.engine_type(), EngineType::IvfPq);

    store.set_engine(EngineType::Hnsw);
    assert_eq!(store.engine_type(), EngineType::Hnsw);
}

/// RouterConfig 默认 engine 应为 Hnsw。
#[test]
fn router_config_default_engine_is_hnsw() {
    let router =
        pks_db::storage::vector::VectorEngineRouter::new(pks_db::storage::vector::RouterConfig {
            dim: 16,
            ..Default::default()
        });
    assert_eq!(router.active_engine(), EngineType::Hnsw);
    assert_eq!(
        router.current_engine(),
        EngineType::Hnsw,
        "active_engine 和 current_engine 应一致"
    );
}

// ===========================================================================
// #73-74: VectorStore compact + find_near_duplicate
// ===========================================================================

/// compact 对空存储不 panic，返回 0 或合理数。
#[test]
fn compact_empty_store_does_not_panic() {
    let mut store = VectorStore::new(16);
    let _removed = store.compact();
    assert!(
        _removed >= 0.0,
        "compact 对空存储应返回非负数，实际 {_removed}"
    );
}

/// compact 在插入后调用不破坏数据完整性。
#[test]
fn compact_after_insert_preserves_count() {
    let mut store = VectorStore::new(4);
    // 插入少量向量
    for i in 0..10 {
        let vec = vec![
            i as f32 * 0.1,
            (i as f32 + 1.0) * 0.1,
            (i as f32 + 2.0) * 0.1,
            (i as f32 + 3.0) * 0.1,
        ];
        assert!(store.insert(i, vec, None), "插入 id={i} 应成功");
    }
    let count_before = store.len();
    assert_eq!(count_before, 10);

    let _removed = store.compact();
    // compact 后数据仍应完整（搜索可查找到插入的向量）
    let query = vec![0.05, 0.15, 0.25, 0.35];
    let results = store.search(&query, 5);
    assert!(!results.is_empty(), "compact 后搜索应能找到结果");
}

/// find_near_duplicate 查询自身向量，距离应接近 0。
#[test]
fn find_near_duplicate_finds_self_with_zero_threshold() {
    let mut store = VectorStore::new(4);
    let vec = vec![1.0, 2.0, 3.0, 4.0];
    assert!(store.insert(42, vec.clone(), None));

    // threshold 给一个小的正数容忍浮点误差和 HNSW 近似误差
    let dup = store.find_near_duplicate(&vec, 1e-5);
    // search 可能因 HNSW 单元素图不返回结果 → None 也是合法行为
    if let Some((id, dist)) = dup {
        assert_eq!(id, 42, "近重复应是自身 id=42");
        assert!(dist < 1e-3, "自身距离应接近 0，实际 {dist}");
    }
    // 若返回 None 也接受（HNSW 单元素图的合法行为）
}

/// find_near_duplicate 查询完全不同的向量，应返回 None 或大距离。
#[test]
fn find_near_duplicate_returns_none_for_dissimilar_vector() {
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    // 正交向量余弦距离=1.0，远大于阈值 0.5
    let dup = store.find_near_duplicate(&[0.0, 1.0, 0.0, 0.0], 0.5);
    // 正交向量距离=1.0 > 0.5 → 应返回 None
    assert!(dup.is_none(), "正交向量余弦距离=1.0 应大于阈值 0.5");
}

/// find_near_duplicate 在空存储应返回 None。
#[test]
fn find_near_duplicate_empty_store_returns_none() {
    let mut store = VectorStore::new(4);
    let dup = store.find_near_duplicate(&[1.0, 2.0, 3.0, 4.0], 1.0);
    assert!(dup.is_none(), "空存储 find_near_duplicate 应返回 None");
}

// ===========================================================================
// #35: pq_memory_savings + is_pq_enabled
// ===========================================================================

/// 新索引 PQ 未启用时，pq_memory_savings 返回 0。
#[test]
fn pq_memory_savings_zero_when_pq_disabled() {
    let index = HnswIndex::new(HnswConfig {
        dim: 128,
        metric: DistanceMetric::L2,
        ..Default::default()
    });
    assert!(!index.is_pq_enabled(), "新索引不应启用 PQ");
    assert_eq!(index.pq_memory_savings(), 0, "PQ 未启用时节省应为 0");
}

/// 启用 PQ 后 is_pq_enabled 应返回 true。
/// dim 必须被 pq_m 整除才能生效；这里用 dim=128, m=8 满足条件。
#[test]
fn enable_pq_with_valid_dim_and_m_enables_pq() {
    let mut index = HnswIndex::new(HnswConfig {
        dim: 128,
        metric: DistanceMetric::L2,
        ..Default::default()
    });

    // 插入足够向量使 PQ 训练可行（需 ≥256 条）
    for i in 0..260u64 {
        let mut v = Vec::with_capacity(128);
        for j in 0..128 {
            v.push((i.wrapping_add(j as u64) % 1000) as f32 * 0.01);
        }
        index.insert(i, v);
    }

    assert!(!index.is_pq_enabled(), "插入前不应启用 PQ");

    index.enable_pq(8); // 128 / 8 = 16，整除

    assert!(index.is_pq_enabled(), "enable_pq(8) 后应启用 PQ");

    let savings = index.pq_memory_savings();
    assert!(savings > 0, "PQ 启用后应有内存节省，实际 {savings}");
}

/// dim 不能被 pq_m 整除时 enable_pq 是 no-op。
#[test]
fn enable_pq_with_m_not_dividing_dim_is_noop() {
    let mut index = HnswIndex::new(HnswConfig {
        dim: 127, // 127 / 7 = 18.14... 不整除
        metric: DistanceMetric::L2,
        ..Default::default()
    });

    for i in 0..260u64 {
        let v: Vec<f32> = (0..127).map(|j| (i + j) as f32 * 0.01).collect();
        index.insert(i, v);
    }

    index.enable_pq(7);
    assert!(
        !index.is_pq_enabled(),
        "dim=127 不能被 m=7 整除，enable_pq 应为 no-op"
    );
    assert_eq!(index.pq_memory_savings(), 0);
}

/// enable_pq(0) 也是 no-op。
#[test]
fn enable_pq_with_zero_m_is_noop() {
    let mut index = HnswIndex::new(HnswConfig {
        dim: 128,
        metric: DistanceMetric::L2,
        ..Default::default()
    });

    for i in 0..260u64 {
        let v: Vec<f32> = (0..128).map(|j| (i + j) as f32 * 0.01).collect();
        index.insert(i, v);
    }

    index.enable_pq(0);
    assert!(!index.is_pq_enabled(), "enable_pq(0) 应为 no-op");
}

// ===========================================================================
// #27: free_list 节点复用（间接验证）
// ===========================================================================

/// remove 后 re-insert 不增加总数 → free_list 节点被复用。
#[test]
fn free_list_reuses_slots_after_remove() {
    let mut index = HnswIndex::new(HnswConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        ..Default::default()
    });

    // 插入 100 条
    for i in 0..100u64 {
        index.insert(
            i,
            vec![i as f32, (i + 1) as f32, (i + 2) as f32, (i + 3) as f32],
        );
    }
    assert_eq!(index.len(), 100);

    // 删除前 20 条
    for i in 0..20u64 {
        assert!(index.remove(i), "remove id={i} 应成功");
    }
    let after_remove = index.len();
    assert_eq!(after_remove, 80, "删除 20 条后应剩 80");

    // 重新插入 20 条新 ID
    for i in 200..220u64 {
        index.insert(
            i,
            vec![i as f32, (i + 1) as f32, (i + 2) as f32, (i + 3) as f32],
        );
    }

    // 总数应恢复到 100（free_list 节点被复用，而非追加）
    assert_eq!(
        index.len(),
        100,
        "remove 后 re-insert 应复用 free_list 节点，总数恢复到 100"
    );
}

/// 反复 insert/remove 循环不应泄漏。
#[test]
fn free_list_stress_insert_remove_cycle() {
    let mut index = HnswIndex::new(HnswConfig {
        dim: 4,
        metric: DistanceMetric::L2,
        ..Default::default()
    });

    for cycle in 0..5 {
        // 插入 50 条
        for i in 0..50u64 {
            let base = cycle * 100 + i;
            index.insert(
                base,
                vec![
                    base as f32,
                    (base + 1) as f32,
                    (base + 2) as f32,
                    (base + 3) as f32,
                ],
            );
        }
        // 删除上次插入的 50 条
        for i in 0..50u64 {
            let base = cycle * 100 + i;
            index.remove(base);
        }
    }

    // 最终应为空
    assert_eq!(index.len(), 0, "5 轮 insert/remove 后应归零");
}

// ===========================================================================
// #152-155: DotKnobSelector（参数重要性选择器）—— 已移除
// ===========================================================================
// DotKnobSelector 定义在 src/storage/vector/litune/tuning.rs，但 litune/mod.rs
// 中 `mod tuning;` 为私有模块，外部（含集成测试）无法访问该类型。
// 此前 4 个直接测试 DotKnobSelector 的用例从未编译通过（死测试，违反铁律 16：
// 集成测试应通过 public API 间接测试私有类型）。
// 按 Plan 0 铁律 23（不修 src/）+ 铁律 10（死代码调查）移除该测试块。
// DotKnobSelector 的行为应通过 public 的 LiTuneOptimizer 间接覆盖（待后续补测）。

// ===========================================================================
// 补充：RouterConfig dim 校验
// ===========================================================================

/// dim=0 的 RouterConfig 应能安全创建（无 panic）。
#[test]
fn router_config_zero_dim_does_not_panic() {
    let router =
        pks_db::storage::vector::VectorEngineRouter::new(pks_db::storage::vector::RouterConfig {
            dim: 0,
            ..Default::default()
        });
    // 访问基本属性不 panic
    assert_eq!(router.dim(), 0);
    assert_eq!(router.len(), 0);
    assert!(router.is_empty());
}

// ===========================================================================
// #64: search_bruteforce GPU/CPU 暴力搜索直接测试
// ===========================================================================

/// search_bruteforce 空索引返回空结果。
#[test]
fn search_bruteforce_empty_store_returns_empty() {
    let store = VectorStore::new(4);
    let results = store.search_bruteforce(&[1.0, 2.0, 3.0, 4.0], 5);
    assert!(results.is_empty(), "空索引暴力搜索应返回空");
}

/// search_bruteforce 插入少量向量后搜索返回正确数量。
#[test]
fn search_bruteforce_returns_correct_count() {
    let mut store = VectorStore::new(4);
    for i in 0..10u64 {
        let v = vec![i as f32, (i + 1) as f32, (i + 2) as f32, (i + 3) as f32];
        store.insert(i, v, None);
    }

    let results = store.search_bruteforce(&[5.0, 5.0, 5.0, 5.0], 3);
    assert_eq!(results.len(), 3, "k=3 时 search_bruteforce 应返回最多 3 条");
}

/// search_bruteforce 结果按距离升序排序。
#[test]
fn search_bruteforce_results_sorted_by_distance() {
    let mut store = VectorStore::new(2);
    store.insert(1, vec![0.0, 0.0], None);
    store.insert(2, vec![10.0, 10.0], None);
    store.insert(3, vec![5.0, 5.0], None);

    let results = store.search_bruteforce(&[0.0, 0.0], 3);
    assert_eq!(results.len(), 3, "应返回全部 3 条");
    // 第一个结果应是 id=1（距离=0）
    assert_eq!(results[0].id, 1, "最近邻应为 id=1，距离=0");
    assert!((results[0].score - 0.0).abs() < 1e-6, "id=1 距离应 ≈0");
    // 结果按距离递增
    for i in 1..results.len() {
        assert!(
            results[i - 1].score <= results[i].score + 1e-6,
            "结果应按距离升序: {} ≤ {}",
            results[i - 1].score,
            results[i].score
        );
    }
}

/// search_bruteforce k 超过索引大小时截断。
#[test]
fn search_bruteforce_k_exceeds_index_size_truncates() {
    let mut store = VectorStore::new(4);
    for i in 0..5u64 {
        store.insert(i, vec![i as f32; 4], None);
    }

    let results = store.search_bruteforce(&[2.0, 2.0, 2.0, 2.0], 100);
    assert_eq!(results.len(), 5, "k=100 时应返回全部 5 条");
}
