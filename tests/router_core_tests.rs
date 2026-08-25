//! router_core.rs 专项覆盖率补充
//!
//! 覆盖功能点清单：
//! - new: dim 不能被 m 整除 → ivf_pq=None 分支（含对照）
//! - set_engine: IvfPq 未训练时触发 train（空 buffer / 数据不足 / 成功训练 / 幂等）
//! - train_ivf_pq: 各早退分支 + 成功路径
//! - remove: ivf_pq_trained 后双索引删除
//! - insert: auto_pq_threshold 触发 enable_pq / ivf_pq_threshold 自动训练
//! - ER2 后台优化: maybe_trigger_optimization + spawn_background_optimization
//!   + try_apply_pending_optimization（FASTHNSW 阈值、delta 重放、Empty 分支）

use pks_db::storage::vector::{
    DistanceMetric, EngineType, HnswConfig, IvfPqConfig, RouterConfig, VectorEngineRouter,
};

// ============================================================================
// 辅助构造函数
// ============================================================================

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

/// 构造 dim 不能被 m 整除的配置（触发 new 的 ivf_pq=None 分支）
fn indivisible_router_config() -> RouterConfig {
    // dim=6, m=4 → 6 % 4 != 0
    RouterConfig {
        dim: 6,
        metric: DistanceMetric::L2,
        auto_pq_threshold: 0,
        ivf_pq_config: IvfPqConfig {
            nlist: 4,
            nprobe: 2,
            m: 4,
            dim: 6,
            metric: DistanceMetric::L2,
            kmeans_iters: 5,
        },
        hnsw_config: HnswConfig {
            dim: 6,
            metric: DistanceMetric::L2,
            ..Default::default()
        },
        ..Default::default()
    }
}

// ============================================================================
// new: dim 整除性判定分支
// ============================================================================

/// dim 不能被 m 整除时，new 不创建 IVF-PQ 引擎（避免 PQ 编码崩溃）
#[test]
fn new_dim_not_divisible_by_m_disables_ivf_pq() {
    // Arrange — dim=6, m=4，6%4!=0
    let cfg = indivisible_router_config();

    // Act
    let router = VectorEngineRouter::new(cfg);

    // Assert — ivf_pq 应为 None
    assert!(
        router.ivf_pq_index().is_none(),
        "dim=6 不能被 m=4 整除时 ivf_pq 必须为 None"
    );
    // dim accessor 仍可用
    assert_eq!(router.dim(), 6);
}

/// dim 能被 m 整除时（正常路径），new 创建 IVF-PQ 引擎
#[test]
fn new_dim_divisible_by_m_enables_ivf_pq() {
    // Arrange — dim=8, m=4，8%4==0
    let cfg = small_router_config(8);

    // Act
    let router = VectorEngineRouter::new(cfg);

    // Assert
    assert!(
        router.ivf_pq_index().is_some(),
        "dim=8 能被 m=4 整除时 ivf_pq 应为 Some"
    );
    assert!(
        !router.ivf_pq_index().unwrap().is_trained(),
        "new 创建的 ivf_pq 初始状态应为未训练"
    );
}

// ============================================================================
// set_engine: IvfPq 未训练时触发 train（含 train_ivf_pq 各分支）
// ============================================================================

/// set_engine(IvfPq) 在数据充足（>= nlist）时完成训练并切换 active_engine
#[test]
fn set_engine_to_ivf_pq_trains_when_data_sufficient() {
    // Arrange — nlist=4，插入 10 个向量（> nlist）
    let cfg = small_router_config(16);
    let mut router = VectorEngineRouter::new(cfg);
    for i in 0..10u64 {
        let mut v = vec![0.0f32; 16];
        v[0] = i as f32;
        router.insert(i, v);
    }
    assert!(
        !router.ivf_pq_index().unwrap().is_trained(),
        "手动 set_engine 前不应自动训练（ivf_pq_threshold=100000 未达到）"
    );

    // Act
    router.set_engine(EngineType::IvfPq);

    // Assert
    assert_eq!(router.active_engine(), EngineType::IvfPq);
    assert!(
        router.ivf_pq_index().unwrap().is_trained(),
        "set_engine(IvfPq) 数据充足时应完成训练"
    );
}

/// set_engine(IvfPq) 在 training_buffer 为空时不崩溃，仅切换 active_engine
#[test]
fn set_engine_to_ivf_pq_empty_buffer_skips_training() {
    // Arrange — 无任何插入，buffer 空
    let cfg = small_router_config(16);
    let mut router = VectorEngineRouter::new(cfg);

    // Act
    router.set_engine(EngineType::IvfPq);

    // Assert — active_engine 仍被设置，但训练未完成
    assert_eq!(router.active_engine(), EngineType::IvfPq);
    assert!(
        !router.ivf_pq_index().unwrap().is_trained(),
        "空 buffer 时 train 应早退，不标记为已训练"
    );
}

/// set_engine(IvfPq) 在数据少于 nlist 时不崩溃，仅切换 active_engine
#[test]
fn set_engine_to_ivf_pq_insufficient_data_skips_training() {
    // Arrange — nlist=4，只插入 2 个（< nlist）
    let cfg = small_router_config(16);
    let mut router = VectorEngineRouter::new(cfg);
    router.insert(0, vec![1.0f32; 16]);
    router.insert(1, vec![2.0f32; 16]);

    // Act
    router.set_engine(EngineType::IvfPq);

    // Assert
    assert_eq!(router.active_engine(), EngineType::IvfPq);
    assert!(
        !router.ivf_pq_index().unwrap().is_trained(),
        "数据 < nlist 时 train 应早退"
    );
}

/// train_ivf_pq 幂等：已训练后再次 set_engine(IvfPq) 不重复训练
#[test]
fn train_ivf_pq_already_trained_is_idempotent() {
    // Arrange — 先训练
    let cfg = small_router_config(16);
    let mut router = VectorEngineRouter::new(cfg);
    for i in 0..10u64 {
        router.insert(i, vec![i as f32; 16]);
    }
    router.set_engine(EngineType::IvfPq);
    assert!(router.ivf_pq_index().unwrap().is_trained());
    let count_after_first_train = router.len();

    // Act — 切换走再切回，train_ivf_pq 检测已训练直接 return
    router.set_engine(EngineType::Hnsw);
    router.set_engine(EngineType::IvfPq);

    // Assert — 仍为已训练，数据不变
    assert!(
        router.ivf_pq_index().unwrap().is_trained(),
        "重复 set_engine(IvfPq) 不应取消训练状态"
    );
    assert_eq!(router.len(), count_after_first_train);
}

// ============================================================================
// remove: ivf_pq_trained 后双索引删除
// ============================================================================

/// ivf_pq_trained 后 remove 同时从 HNSW 和 IVF-PQ 删除
#[test]
fn remove_after_ivf_pq_trained_removes_from_both_indices() {
    // Arrange — 训练 IVF-PQ
    let cfg = small_router_config(16);
    let mut router = VectorEngineRouter::new(cfg);
    for i in 0..10u64 {
        router.insert(i, vec![i as f32; 16]);
    }
    router.set_engine(EngineType::IvfPq);
    assert!(router.ivf_pq_index().unwrap().is_trained());
    let len_before = router.len();

    // Act — 删除一个
    let removed = router.remove(5);

    // Assert
    assert!(removed, "remove 存在的 id 应返回 true");
    assert_eq!(router.len(), len_before - 1);
    assert!(router.get(5).is_none(), "删除后 get 应返回 None");
}

/// remove 不存在的 id 返回 false，不 panic
#[test]
fn remove_nonexistent_id_returns_false() {
    // Arrange
    let cfg = small_router_config(16);
    let mut router = VectorEngineRouter::new(cfg);
    router.insert(1, vec![1.0f32; 16]);

    // Act
    let removed = router.remove(999);

    // Assert
    assert!(!removed, "remove 不存在的 id 应返回 false");
    assert_eq!(router.len(), 1, "未命中删除不应改变 len");
}

// ============================================================================
// 基础 public accessor
// ============================================================================

/// 基础 public accessor 返回预期值，覆盖 delegate 路径
#[test]
fn public_accessors_return_expected_values() {
    // Arrange
    let cfg = small_router_config(12);
    let mut router = VectorEngineRouter::new(cfg);

    // Act — 插入若干
    router.insert(1, vec![1.0f32; 12]);
    router.insert(2, vec![2.0f32; 12]);

    // Assert — 各 accessor
    assert_eq!(router.dim(), 12);
    assert_eq!(router.active_engine(), EngineType::Hnsw);
    assert_eq!(router.current_engine(), EngineType::Hnsw);
    assert!(!router.is_empty());
    assert_eq!(router.len(), 2);
    assert!(router.get(1).is_some());
    assert!(router.get(3).is_none());
    assert_eq!(router.get_hnsw().len(), 2);
    assert_eq!(router.hnsw_index().len(), 2);
    assert!(router.ivf_pq_index().is_some());
    let snap = router.snapshot();
    assert_eq!(snap.len(), 2);
    // compact 返回压缩率，验证非负且不 panic
    let ratio = router.compact();
    assert!(ratio >= 0.0, "compact 返回的压缩率应非负");
}

/// set_engine(Hnsw) 不触发任何训练，仅设置 active_engine（match 的 _ 分支）
#[test]
fn set_engine_to_hnsw_is_noop() {
    // Arrange
    let cfg = small_router_config(16);
    let mut router = VectorEngineRouter::new(cfg);
    router.insert(0, vec![1.0f32; 16]);
    router.set_engine(EngineType::IvfPq); // 先切到 IvfPq
    assert_eq!(router.active_engine(), EngineType::IvfPq);

    // Act — 切回 Hnsw
    router.set_engine(EngineType::Hnsw);

    // Assert
    assert_eq!(router.active_engine(), EngineType::Hnsw);
}

// ============================================================================
// insert: auto_pq_threshold / ivf_pq_threshold 自动触发分支
// ============================================================================

/// auto_pq_threshold > 0 时，插入达到阈值后自动启用 HNSW PQ 量化
#[test]
fn auto_pq_threshold_enables_pq_on_hnsw() {
    // Arrange — auto_pq_threshold=256（enable_pq 内部要求 all_vecs.len() >= 256）
    let cfg = RouterConfig {
        auto_pq_threshold: 256,
        ..small_router_config(16)
    };
    let mut router = VectorEngineRouter::new(cfg);
    assert!(!router.hnsw_index().is_pq_enabled(), "初始状态 PQ 不应启用");

    // Act — 插入 260 个（total=256 时触发 enable_pq，此时 all_vecs >= 256 真正训练码本）
    for i in 0..260u64 {
        let mut v = vec![0.0f32; 16];
        v[0] = i as f32;
        router.insert(i, v);
    }

    // Assert — HNSW 应已启用 PQ
    assert!(
        router.hnsw_index().is_pq_enabled(),
        "auto_pq_threshold=256 且插入 260 个后 HNSW 应启用 PQ"
    );
}

/// ivf_pq_threshold 达到时自动训练 IVF-PQ（insert 路径触发 train）
#[test]
fn ivf_pq_threshold_auto_trains_on_insert() {
    // Arrange — ivf_pq_threshold=6（少量即可触发）
    let cfg = RouterConfig {
        ivf_pq_threshold: 6,
        ..small_router_config(16)
    };
    let mut router = VectorEngineRouter::new(cfg);

    // Act — 插入 5 个（total=5 < threshold=6，不触发）
    for i in 0..5u64 {
        router.insert(i, vec![i as f32; 16]);
    }
    assert!(
        !router.ivf_pq_index().unwrap().is_trained(),
        "total=5 < threshold=6 时不应训练"
    );

    // Act — 第 6 次插入（total=6 >= threshold=6）触发 train
    router.insert(5, vec![5.0f32; 16]);

    // Assert
    assert!(
        router.ivf_pq_index().unwrap().is_trained(),
        "达到 ivf_pq_threshold 后应自动训练"
    );
    assert_eq!(
        router.active_engine(),
        EngineType::IvfPq,
        "训练成功后 active_engine 应自动切换为 IvfPq"
    );
}

// ============================================================================
// ER2 后台优化: maybe_trigger + spawn + try_apply
// ============================================================================

/// FASTHNSW 阈值（5000）触发后台优化，sleep 后再次 insert 应用结果（Ok 分支 + delta 重放）
#[test]
fn fasthnsw_threshold_triggers_and_applies_optimization() {
    // Arrange — dim=8 减少 HNSW 插入/优化开销
    let cfg = small_router_config(8);
    let mut router = VectorEngineRouter::new(cfg);

    // Act — 插入 5000 个触发 FASTHNSW（total=5000 is_multiple_of(5000)）
    for i in 0..5000u64 {
        let mut v = vec![0.0f32; 8];
        v[0] = i as f32 * 0.001;
        router.insert(i, v);
    }
    assert_eq!(router.len(), 5000, "5000 次插入后应有 5000 条");

    // 等待后台优化线程完成（FastHNSW 对 5000 个 dim=8 节点通常 < 1s）
    std::thread::sleep(std::time::Duration::from_millis(1000));

    // 再次 insert 触发 try_apply（若后台已完成则收到 Ok 并替换索引 + 重放 delta）
    router.insert(5000, vec![5000.0f32; 8]);

    // Assert — 所有数据完整（Ok 分支重放 delta 后不应丢数据）
    assert_eq!(router.len(), 5001);
    assert!(router.get(0).is_some(), "首条数据在索引替换后应保留");
    assert!(router.get(4999).is_some(), "末条数据在索引替换后应保留");
    assert!(
        router.get(5000).is_some(),
        "优化期间的 delta 插入应被重放到新索引"
    );
}

/// 优化进行中连续插入：delta_log 累积或 Empty 分支保留 receiver，数据不丢
#[test]
fn concurrent_inserts_during_optimization_preserve_data() {
    // Arrange
    let cfg = small_router_config(8);
    let mut router = VectorEngineRouter::new(cfg);

    // Act — 插入 5000 触发优化
    for i in 0..5000u64 {
        let mut v = vec![0.0f32; 8];
        v[0] = i as f32 * 0.001;
        router.insert(i, v);
    }

    // 立即连续插入 10 个（不 sleep，命中 Empty 分支概率高，
    // pending_optimization.is_some() 时 delta_log 累积）
    for i in 5000..5010u64 {
        let mut v = vec![0.0f32; 8];
        v[0] = i as f32 * 0.001;
        router.insert(i, v);
    }

    // Assert — 所有数据完整（无论 Empty 还是 Ok 分支，delta 机制保证不丢）
    assert_eq!(router.len(), 5010);
    assert!(router.get(0).is_some(), "首条数据应保留");
    assert!(router.get(5009).is_some(), "优化期间插入的数据应保留");
}

// ============================================================================
// 补充覆盖：utune_stats / REVISITING_PG 阈值 / train_ivf_pq 已训练直返
// ============================================================================

/// utune_stats 初始返回空统计（UTuneIndexSelector 未记录任何延迟时 get_stats 返回空 Vec）
#[test]
fn utune_stats_initial_returns_empty() {
    // Arrange
    let cfg = small_router_config(8);
    let router = VectorEngineRouter::new(cfg);

    // Act
    let stats = router.utune_stats();

    // Assert — 初始状态无任何索引延迟记录
    assert!(
        stats.is_empty(),
        "utune_stats 初始应返回空 Vec（未记录任何延迟）"
    );
}

/// REVISITING_PG_THRESHOLD（20000）触发包含 RevisitingPG 的后台优化（include_revisiting_pg=true 分支）
#[test]
fn revisiting_pg_threshold_triggers_revisiting_optimization() {
    // Arrange — dim=4 进一步降低开销
    let cfg = small_router_config(4);
    let mut router = VectorEngineRouter::new(cfg);

    // Act — 插入 20000 个触发 REVISITING_PG（total=20000 is_multiple_of(20000)）
    for i in 0..20000u64 {
        let mut v = vec![0.0f32; 4];
        v[0] = i as f32 * 0.0001;
        router.insert(i, v);
    }
    assert_eq!(router.len(), 20000, "20000 次插入后应有 20000 条");

    // 等待后台 RevisitingPG 优化完成（比 FastHNSW 慢，给 2s）
    std::thread::sleep(std::time::Duration::from_millis(2000));

    // 再次 insert 触发 try_apply（Ok 分支：替换索引 + 重放 delta）
    router.insert(20000, vec![20000.0f32; 4]);

    // Assert — 数据完整（RevisitingPG 优化后不应丢数据）
    assert_eq!(router.len(), 20001);
    assert!(
        router.get(0).is_some(),
        "首条数据在 RevisitingPG 优化后应保留"
    );
    assert!(router.get(19999).is_some(), "末条数据应保留");
    assert!(router.get(20000).is_some(), "优化期间 delta 插入应被重放");
}

/// train_ivf_pq 在 ivf_pq=None（dim 不能被 m 整除）时不 panic。
/// 通过 set_engine(IvfPq) 触发：indivisible 配置下 ivf_pq 为 None，
/// train_ivf_pq 内部 `if let Some(ref mut ivf)` 不匹配，函数静默返回。
#[test]
fn train_ivf_pq_with_none_ivf_pq_is_safe() {
    // Arrange — dim=6 不能被 m=4 整除，ivf_pq=None
    let cfg = indivisible_router_config();
    let mut router = VectorEngineRouter::new(cfg);
    assert!(router.ivf_pq_index().is_none());
    // 插入若干填充 training_buffer（避免被 buffer-empty 早返）
    for i in 0..10u64 {
        let mut v = vec![0.0f32; 6];
        v[0] = i as f32;
        router.insert(i, v);
    }

    // Act — set_engine(IvfPq) 会调用 train_ivf_pq（!ivf_pq_trained 为 true）
    // 但 ivf_pq=None，内部 if let Some 不匹配，静默返回不 panic
    router.set_engine(EngineType::IvfPq);

    // Assert — active_engine 仍被设置，但训练未完成（ivf_pq 不存在）
    assert_eq!(router.active_engine(), EngineType::IvfPq);
    assert!(
        router.ivf_pq_index().is_none(),
        "indivisible 配置 ivf_pq 始终为 None"
    );
}

/// insert 在 HNSW get 返回 None 时返回 false。
/// 正常路径下 hnsw.insert 后 hnsw.get(id) 必为 Some，此分支为防御性不可达；
/// 但可通过重复插入同 id 后强制触发？实际无法触发（insert 总会成功）。
/// 此测试验证正常 insert 返回 true（覆盖 insert 返回值）。
#[test]
fn insert_returns_true_on_success() {
    // Arrange
    let cfg = small_router_config(8);
    let mut router = VectorEngineRouter::new(cfg);

    // Act
    let ok = router.insert(42, vec![1.0f32; 8]);

    // Assert
    assert!(ok, "insert 成功应返回 true");
    assert_eq!(router.len(), 1);
}
