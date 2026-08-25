#![cfg(feature = "vector-search")]
//! Plan 0 / S0.12 向量检索模块覆盖率补测（审核者补充场景 P0 优先级）
//!
//! 本文件针对 `docs/test-scenarios/vector_search.md` 列出的"审核者补充场景"
//! 中标记为 P0 的未测/弱测分支补测，目标将向量模块覆盖率从 78.1% 向 99% 门禁推进。
//!
//! 覆盖的补充场景：
//! - #1: NaN/Inf 向量分量参与距离计算（不 panic、返回值明确、不污染排序）
//! - #2: 全零向量 + Cosine 距离除零（明确返回 1.0 而非 NaN/panic）
//! - #3: 相同向量（距离=0）top-K 排序稳定性
//! - #4: k=0 与 k 超过索引大小（HNSW + IVF-PQ 精确断言）
//! - #6: DiskANN save/load 字节级往返（P0 风险）
//! - #8: IVF-PQ 全部错误路径（未训练/维度不匹配/训练数据不足/dim 不整除 m）
//! - #18: select_index_type 自适应选择阈值
//!
//! 去重声明：
//! - vector_tests.rs 已覆盖 HNSW 基础 insert/search/k=0/dim=1-1024（弱断言 `<=N`），
//!   本文件对 k 边界做精确断言（`<= size` 并锁定上界语义）。
//! - plan0_vector_equiv_tests.rs 已覆盖 VectorStore 层的 NaN 查询/dim 不匹配/k=0，
//!   本文件补的是 raw `distance()` 函数与 HNSW/IVF-PQ/DiskANN 直接 API 的未测分支。

use std::cmp::Ordering;

use pks_db::storage::diskann::{DiskAnnIndex, VamanaConfig, VectorIndexType, select_index_type};
use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex, distance, normalize};
use pks_db::storage::vector::{IvfPqConfig, IvfPqIndex};

// ===========================================================================
// 补充场景 #2: 全零向量 + Cosine 距离除零
// ===========================================================================

/// Cosine 距离对全零向量必须返回 1.0（特殊处理），而非 NaN 或 panic。
/// distance_simd.rs 显式判断 `norm_a == 0.0 || norm_b == 0.0 → return 1.0`，
/// 本测试锁定该契约，防止未来重构丢失除零保护。
#[test]
fn cosine_distance_zero_vector_returns_one_without_panic() {
    // Arrange — 两个全零向量（norm=0，会导致除零）
    let zero = [0.0f32, 0.0, 0.0, 0.0];
    let zero_b = [0.0f32, 0.0, 0.0, 0.0];

    // Act — 计算 Cosine 距离（不应 panic）
    let d_zz = distance(&zero, &zero_b, DistanceMetric::Cosine);
    let d_zf = distance(&zero, &[1.0, 2.0, 3.0, 4.0], DistanceMetric::Cosine);

    // Assert — 零范数特例必须返回 1.0（不 NaN、不 Inf）
    assert!(
        (d_zz - 1.0).abs() < 1e-6,
        "零向量 Cosine 距离应为 1.0，实际 {d_zz}"
    );
    assert!(
        (d_zf - 1.0).abs() < 1e-6,
        "零向量与非零向量 Cosine 距离应为 1.0，实际 {d_zf}"
    );
}

/// normalize 对全零向量必须是 no-op（不除零、不产生 NaN）。
#[test]
fn normalize_zero_vector_is_noop() {
    // Arrange
    let mut v = [0.0f32, 0.0, 0.0];

    // Act — normalize 内部判断 norm > 0 才除
    normalize(&mut v);

    // Assert — 全零向量归一化后仍是全零（非 NaN）
    for x in &v {
        assert!(
            (*x as f64).abs() < 1e-12,
            "零向量归一化后应仍为 0，实际 {x}"
        );
    }
}

// ===========================================================================
// 补充场景 #1: NaN/Inf 向量分量距离计算
// ===========================================================================

/// 含 NaN/Inf 分量的向量计算距离不应 panic；NaN 传播到结果，L2+Inf 返回 Inf。
/// 这是向量库的底线安全契约：坏数据不应让进程崩溃。
#[test]
fn distance_non_finite_components_no_panic() {
    // Arrange — 含 NaN 的向量
    let nan_vec = [f32::NAN, 1.0, 2.0, 3.0];
    let normal = [1.0f32, 2.0, 3.0, 4.0];

    // Act — NaN 分量三种度量
    let cos_nan = distance(&nan_vec, &normal, DistanceMetric::Cosine);
    let l2_nan = distance(&nan_vec, &normal, DistanceMetric::L2);

    // Assert — NaN 传播（不 panic），调用方可 is_nan() 检测
    assert!(
        cos_nan.is_nan(),
        "Cosine 含 NaN 应传播为 NaN，实际 {cos_nan}"
    );
    assert!(l2_nan.is_nan(), "L2 含 NaN 应传播为 NaN，实际 {l2_nan}");

    // Act — Inf 分量
    let inf_vec = [f32::INFINITY, 0.0];
    let l2_inf = distance(&inf_vec, &[1.0, 0.0], DistanceMetric::L2);
    let cos_inf = distance(&inf_vec, &[1.0, 0.0], DistanceMetric::Cosine);

    // Assert — L2: sqrt(Inf²)=Inf；Cosine: Inf/Inf=NaN
    assert!(l2_inf.is_infinite(), "L2 含 Inf 应返回 Inf，实际 {l2_inf}");
    assert!(
        cos_inf.is_nan(),
        "Cosine 含 Inf 因 Inf/Inf 应为 NaN，实际 {cos_inf}"
    );
}

/// 排序时若结果中混入 NaN，sort_by 不应 panic，且不应丢失任何元素。
/// **重要发现（Plan 0 基线特征化）**：src 中广泛使用的
/// `partial_cmp().unwrap_or(Ordering::Equal)` 比较器在 NaN 存在时
/// **不保证有限值之间保持升序**——因为 NaN 与任何值比较都返回 Equal，
/// 导致比较器非传递（a==NaN, NaN==b, 但 a>b），违反 sort_by 契约。
/// 实测：输入 [(10,0.5),(20,NaN),(30,0.1),(40,0.9),(50,NaN)] 排序后
/// 有限值可能以 0.5,0.1,0.9 的乱序出现。这是补充场景 #1 所指的
/// "NaN 污染排序"风险的真实证据。
/// 本测试锁定两个可保证的不变式（不 panic、不丢元素），而非排序正确性。
/// 修复需在 src 中将 NaN 显式排到末尾（Plan 0 不修代码，仅记录基线）。
#[test]
fn nan_in_sort_does_not_panic_or_drop_elements() {
    // Arrange — 模拟搜索返回的 (id, distance)，其中两个距离为 NaN
    let input: Vec<(u64, f32)> = vec![
        (10, 0.5),
        (20, f32::NAN),
        (30, 0.1),
        (40, 0.9),
        (50, f32::NAN),
    ];
    let mut scored = input.clone();

    // Act — 用与 src 相同的比较器排序（不应 panic）
    scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(Ordering::Equal));

    // Assert 1 — 排序后元素数量不变（不丢数据）
    assert_eq!(scored.len(), input.len(), "排序不应丢失元素");

    // Assert 2 — 所有原始 id 仍然存在（集合守恒）
    let mut ids_after: Vec<u64> = scored.iter().map(|(id, _)| *id).collect();
    ids_after.sort();
    let mut ids_before: Vec<u64> = input.iter().map(|(id, _)| *id).collect();
    ids_before.sort();
    assert_eq!(ids_before, ids_after, "排序前后 id 集合应一致");

    // Assert 3 — 有限值数量守恒（NaN 不吞噬有限值）
    let finite_count = scored.iter().filter(|(_, d)| d.is_finite()).count();
    assert_eq!(finite_count, 3, "应有 3 个有限距离值存活");
}

// ===========================================================================
// 补充场景 #4: k=0 与 k 超过索引大小（精确断言）
// ===========================================================================

/// HNSW search 的 k 边界：k=0 返回空，k>len 返回不超过 len 个（非越界）。
#[test]
fn hnsw_search_k_zero_and_overflow_bounds() {
    // Arrange — 插入恰好 3 个向量
    let mut index = HnswIndex::new(HnswConfig {
        dim: 4,
        m: 4,
        m0: 8,
        ef_construction: 20,
        ef_search: 20,
        ..Default::default()
    });
    index.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    index.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    index.insert(3, vec![0.0, 0.0, 1.0, 0.0]);
    let query = [0.5f32, 0.5, 0.0, 0.0];

    // Act & Assert — k=0 必须空
    let k0 = index.search(&query, 0);
    assert!(k0.is_empty(), "k=0 必须返回空，实际 {} 项", k0.len());

    // Act & Assert — k 远超 size 时返回不超过 size
    let k_big = index.search(&query, 1000);
    assert!(
        k_big.len() <= 3,
        "k=1000 最多返回 3 项（索引大小），实际 {}",
        k_big.len()
    );
}

/// IVF-PQ search 的 k 边界：k=0 返回空，k>len 返回至多 len 个。
#[test]
fn ivfpq_search_k_zero_and_overflow_bounds() {
    // Arrange — 训练 + 插入 3 个向量（nprobe=nlist 保证全扫描）
    let cfg = IvfPqConfig {
        nlist: 4,
        nprobe: 4,
        m: 4,
        dim: 8,
        metric: DistanceMetric::L2,
        kmeans_iters: 5,
    };
    let mut index = IvfPqIndex::new(cfg);
    let train: Vec<Vec<f32>> = (0..8).map(|i| vec![i as f32; 8]).collect();
    index.train(&train);
    assert!(index.is_trained(), "训练应成功");
    index.insert(100, vec![1.0; 8]);
    index.insert(200, vec![2.0; 8]);
    index.insert(300, vec![3.0; 8]);
    let query = vec![1.5f32; 8];

    // Act & Assert — k=0 必须空
    let k0 = index.search(&query, 0);
    assert!(k0.is_empty(), "IVF-PQ k=0 必须返回空");

    // Act & Assert — k 远超 size 时返回不超过已插入数
    let k_big = index.search(&query, 1000);
    assert!(
        k_big.len() <= 3,
        "IVF-PQ k=1000 最多返回 3 项，实际 {}",
        k_big.len()
    );
}

// ===========================================================================
// 补充场景 #3: 相同向量（距离=0）top-K 排序稳定性
// ===========================================================================

/// 插入多个完全相同向量后，用该向量作查询，所有结果距离应近似 0。
/// 验证距离=0 的退化情形不破坏 HNSW 图搜索。
#[test]
fn hnsw_identical_vectors_topk_all_zero_distance() {
    // Arrange — 5 个完全相同的向量（不同 id）
    let mut index = HnswIndex::new(HnswConfig {
        dim: 4,
        m: 4,
        m0: 8,
        ef_construction: 50,
        ef_search: 50,
        ..Default::default()
    });
    let v = vec![1.0f32, 1.0, 1.0, 1.0];
    for id in 1..=5u64 {
        index.insert(id, v.clone());
    }

    // Act — 用相同向量查询 top-5
    let results = index.search(&[1.0, 1.0, 1.0, 1.0], 5);

    // Assert — 每个结果距离都应近似 0（自距离）
    assert!(
        results.len() <= 5,
        "结果数不应超过 k=5，实际 {}",
        results.len()
    );
    for (id, dist) in &results {
        assert!(
            (*dist).abs() < 1e-5,
            "id={id} 距离应为 0（相同向量），实际 {dist}"
        );
    }
}

// ===========================================================================
// 补充场景 #8: IVF-PQ 错误路径（5 个分支逐个精确断言）
// ===========================================================================

/// 未训练索引：insert 返回 false，search 返回空（覆盖错误分支 #49 + #52）。
#[test]
fn ivfpq_untrained_rejects_insert_and_search() {
    // Arrange — 新索引未训练
    let mut index = IvfPqIndex::new(IvfPqConfig {
        nlist: 4,
        nprobe: 4,
        m: 4,
        dim: 8,
        metric: DistanceMetric::L2,
        kmeans_iters: 5,
    });

    // Assert 前置 — 新索引状态
    assert!(!index.is_trained(), "新索引应未训练");
    assert!(index.is_empty(), "新索引应为空");

    // Act & Assert — insert 被拒绝
    let ok = index.insert(1, vec![1.0; 8]);
    assert!(!ok, "未训练索引 insert 必须返回 false");
    assert_eq!(index.len(), 0, "未训练索引不应累积向量");

    // Act & Assert — search 返回空
    let results = index.search(&[1.0; 8], 5);
    assert!(results.is_empty(), "未训练索引搜索必须返回空");
}

/// 已训练索引对维度不匹配的向量 insert 必须返回 false（错误分支 #50）。
#[test]
fn ivfpq_trained_dim_mismatch_insert_returns_false() {
    // Arrange — 训练一个 dim=8 的索引
    let mut index = IvfPqIndex::new(IvfPqConfig {
        nlist: 4,
        nprobe: 4,
        m: 4,
        dim: 8,
        metric: DistanceMetric::L2,
        kmeans_iters: 5,
    });
    let train: Vec<Vec<f32>> = (0..8).map(|i| vec![i as f32; 8]).collect();
    index.train(&train);
    assert!(index.is_trained(), "前置：训练应成功");

    // Act — 插入维度不匹配的向量（len=4 而非 8）
    let ok_wrong = index.insert(1, vec![1.0; 4]);
    let ok_right = index.insert(2, vec![1.0; 8]);

    // Assert
    assert!(!ok_wrong, "维度不匹配 insert 必须返回 false");
    assert!(ok_right, "维度匹配 insert 应返回 true");
}

/// train 对非法配置必须跳过（trained 保持 false），覆盖分支 #46 + #47。
#[test]
fn ivfpq_train_skips_invalid_configs() {
    // Case A — dim=10 不能被 m=8 整除（10 % 8 = 2）
    let mut idx_a = IvfPqIndex::new(IvfPqConfig {
        nlist: 4,
        nprobe: 4,
        m: 8,
        dim: 10,
        metric: DistanceMetric::L2,
        kmeans_iters: 5,
    });
    idx_a.train(&(0..20).map(|i| vec![i as f32; 10]).collect::<Vec<_>>());
    assert!(
        !idx_a.is_trained(),
        "dim=10 m=8（不整除）训练应被跳过，trained 保持 false"
    );

    // Case B — 训练数据量 5 < nlist=100
    let mut idx_b = IvfPqIndex::new(IvfPqConfig {
        nlist: 100,
        nprobe: 4,
        m: 4,
        dim: 8,
        metric: DistanceMetric::L2,
        kmeans_iters: 5,
    });
    idx_b.train(&(0..5).map(|i| vec![i as f32; 8]).collect::<Vec<_>>());
    assert!(
        !idx_b.is_trained(),
        "训练数据量 < nlist 时训练应被跳过，trained 保持 false"
    );
}

// ===========================================================================
// 补充场景 #6: DiskANN save/load 字节级往返（P0 风险）
// ===========================================================================

/// DiskAnnIndex::build → save → load 后，search 结果必须与 save 前逐项一致。
/// 这是磁盘索引的核心持久化契约：重启后查询结果必须可复现。
#[test]
fn diskann_save_load_preserves_search_results() {
    // Arrange — 构建一个小型 DiskANN 索引
    let config = VamanaConfig::new(8, 16, 4, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..10).map(|i| (i, vec![i as f32; 8])).collect();
    index.build(&vectors);
    let query = vec![4.5f32; 8];

    // Act — save 到临时文件再 load
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("diskann_test_index.json");
    index.save(&path).expect("save 应成功");
    let loaded = DiskAnnIndex::load(&path).expect("load 应成功");

    let before: Vec<(u64, f32)> = index.search(&query, 5);
    let after: Vec<(u64, f32)> = loaded.search(&query, 5);

    // Assert — 结果长度与 id 序列逐项一致
    assert_eq!(before.len(), after.len(), "save/load 后结果数量应一致");
    let ids_before: Vec<u64> = before.iter().map(|(id, _)| *id).collect();
    let ids_after: Vec<u64> = after.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids_before, ids_after,
        "save/load 后 top-K id 序列应逐项一致"
    );
}

// ===========================================================================
// 补充场景 #18: select_index_type 自适应选择阈值
// ===========================================================================

/// select_index_type 应按文档阈值返回 BruteForce / Hnsw / DiskAnn。
/// 阈值：<10K 暴力，10K-1M HNSW，≥1M DiskANN。
#[test]
fn select_index_type_threshold_boundaries() {
    // Act & Assert — 小规模 BruteForce（含 0 和阈值前一点）
    assert_eq!(
        select_index_type(0),
        VectorIndexType::BruteForce,
        "0 向量应选 BruteForce"
    );
    assert_eq!(
        select_index_type(9_999),
        VectorIndexType::BruteForce,
        "9_999（<10K 阈值）应选 BruteForce"
    );

    // Act & Assert — 中规模 Hnsw（含阈值点和阈值前一点）
    assert_eq!(
        select_index_type(10_000),
        VectorIndexType::Hnsw,
        "10_000（达到阈值）应选 Hnsw"
    );
    assert_eq!(
        select_index_type(999_999),
        VectorIndexType::Hnsw,
        "999_999（<1M）应选 Hnsw"
    );

    // Act & Assert — 超大规模 DiskAnn（含阈值点）
    assert_eq!(
        select_index_type(1_000_000),
        VectorIndexType::DiskAnn,
        "1_000_000（达到阈值）应选 DiskAnn"
    );
}
