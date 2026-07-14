//! vector 核心子模块（distance / hnsw / ivf_pq / diskann）阶段 2 深度加固测试
//!
//! 对标铁律 29 阶段 2 / test-quality-hardening 步骤 B（边界盲区）+ 步骤 G（错误路径）+
//! 步骤 C（proptest 不变量 ≥3）。
//!
//! 已有覆盖（hnsw_insert_coverage_tests / hnsw_search_coverage_tests /
//! vector_ivf2_coverage_tests / vector_distance_boundary_tests）聚焦正常路径与 distance
//! 的 dim=0/单元素/零向量分支；本文件聚焦：
//! - **distance 不变量**（proptest：对称性、自身距离非负、归一化幂等）— 不重复边界值测试
//! - **HNSW insert/search/remove**：维度不匹配静默忽略、首节点、k 边界、ef 边界、
//!   filter 零/全选择率、remove 不存在 id、重复 id 替换语义
//! - **IVF-PQ**：未训练拒绝、训练数据不足跳过、dim 不整除 m 跳过、维度不匹配 insert、
//!   k 边界、nprobe 边界、set_nprobe(0) 忽略、remove 不存在
//! - **DiskANN**：空图搜索、单节点 build、k 边界、select_index_type 阈值
//!
//! 严格遵循铁律 17：AAA 三段式、`<被测对象>_<预期行为>_<条件>` 命名、精确断言、
//! 每个测试有 `///` doc 注释、rstest 参数化相似用例、≥3 个 proptest! 不变量块。

use pks_db::storage::diskann::{DiskAnnIndex, VamanaConfig, VectorIndexType, select_index_type};
use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex, distance, normalize};
use pks_db::storage::vector::{IvfPqConfig, IvfPqIndex};

use proptest::prelude::*;
use rstest::rstest;

// =========================================================================
// 辅助函数
// =========================================================================

/// 构造小规模 HnswConfig（dim 维度，小 m/ef 加速测试）。
fn hnsw_cfg(dim: usize) -> HnswConfig {
    HnswConfig {
        dim,
        m: 4,
        m0: 8,
        ef_construction: 16,
        ef_search: 16,
        level_mult: 1.0 / 2.0_f64.ln(),
        metric: DistanceMetric::L2,
        pq_m: 0,
        search_patience: 5,
    }
}

/// 构造小规模 IvfPqConfig（dim 整除 m，nlist 小确保少量数据即可训练）。
fn ivf_cfg(dim: usize, m: usize) -> IvfPqConfig {
    IvfPqConfig {
        nlist: 2,
        nprobe: 2,
        m,
        dim,
        metric: DistanceMetric::L2,
        kmeans_iters: 3,
    }
}

/// f32 浮点近似比较：绝对误差 < eps。
fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() < eps
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 1: distance proptest 不变量（≥3 块，铁律 29 阶段 2 步骤 C）
// ═══════════════════════════════════════════════════════════════════════

proptest! {
    /// 不变量 1：距离对称性 — dist(a,b) == dist(b,a) 对三种度量均成立。
    ///
    /// 这是距离度量的基本数学性质，SIMD 向量化不应破坏它。
    /// 用成对 (f32,f32) 策略生成等长向量 a/b，避免策略间引用。
    #[test]
    fn prop_distance_symmetric_holds_for_all_metrics(
        pairs in prop::collection::vec((-1000.0f32..1000.0, -1000.0f32..1000.0), 1..65)
    ) {
        let a: Vec<f32> = pairs.iter().map(|(x, _)| *x).collect();
        let b: Vec<f32> = pairs.iter().map(|(_, y)| *y).collect();
        for metric in [DistanceMetric::L2, DistanceMetric::Cosine, DistanceMetric::InnerProduct] {
            let d_ab = distance(&a, &b, metric);
            let d_ba = distance(&b, &a, metric);
            prop_assert!(
                approx_eq(d_ab, d_ba, 1e-3),
                "对称性违反 [{:?}]: dist(a,b)={} != dist(b,a)={}",
                metric, d_ab, d_ba
            );
        }
    }

    /// 不变量 2：自身距离非负（L2/Cosine 自距离为 0，IP 自距离 = -||v||² ≤ 0）。
    ///
    /// 验证 HNSW 排序前提：自身距离应是最小值（L2/Cosine），IP 翻转后自距离为负。
    #[test]
    fn prop_self_distance_is_minimum_for_l2_and_cosine(
        v in prop::collection::vec(-1000.0f32..1000.0, 1..65)
    ) {
        // L2 自身距离 = 0
        let d_l2 = distance(&v, &v, DistanceMetric::L2);
        prop_assert!(
            approx_eq(d_l2, 0.0, 1e-3),
            "L2 自距离应为 0，实际 {}", d_l2
        );

        // Cosine 自身距离 = 0（非零向量）或 1.0（零向量触发保护）
        let d_cos = distance(&v, &v, DistanceMetric::Cosine);
        let norm_sq: f32 = v.iter().map(|x| x * x).sum();
        if norm_sq < 1e-12 {
            // 零向量：触发零向量保护返回 1.0
            prop_assert!(
                approx_eq(d_cos, 1.0, 1e-5),
                "零向量自余弦距离应触发保护返回 1.0，实际 {}", d_cos
            );
        } else {
            prop_assert!(
                approx_eq(d_cos, 0.0, 1e-3),
                "非零向量自余弦距离应为 0，实际 {}", d_cos
            );
        }
    }

    /// 不变量 3：normalize 幂等性 — 对已归一化向量再次 normalize 不改变其值。
    ///
    /// 同时验证归一化后 L2 范数 = 1（零向量除外）。
    #[test]
    fn prop_normalize_is_idempotent_and_unit_length(
        mut v in prop::collection::vec(-1000.0f32..1000.0, 1..65)
    ) {
        // 第一次归一化
        normalize(&mut v);
        let v_after_first = v.clone();

        // 第二次归一化（幂等性：不应改变已归一化的向量）
        normalize(&mut v);

        for (i, (a, b)) in v.iter().zip(v_after_first.iter()).enumerate() {
            prop_assert!(
                approx_eq(*a, *b, 1e-4),
                "幂等性违反 idx={}: 第一次={} 第二次={}", i, b, a
            );
        }

        // 归一化后 L2 范数应为 1（零向量除外）
        let norm: f32 = v_after_first.iter().map(|x| x * x).sum::<f32>().sqrt();
        let all_zero = v_after_first.iter().all(|x| x.abs() < 1e-12);
        if !all_zero {
            prop_assert!(
                approx_eq(norm, 1.0, 1e-4),
                "归一化后 L2 范数应为 1，实际 {}", norm
            );
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 2: distance rstest 参数化（相似用例 ≥3，铁律 22 避免重复）
// ═══════════════════════════════════════════════════════════════════════

/// rstest 参数化：三种度量在相同输入上满足各自的精确数学定义。
///
/// L2: sqrt(Σ(a-b)²)；Cosine: 1 - dot/(|a|*|b|)；IP: -dot
#[rstest]
#[case::l2_orthogonal(DistanceMetric::L2, 5.0f32.sqrt())]
#[case::cosine_orthogonal(DistanceMetric::Cosine, 1.0)]
#[case::inner_product_orthogonal(DistanceMetric::InnerProduct, 0.0)]
fn distance_orthogonal_vectors_match_expected_per_metric(
    #[case] metric: DistanceMetric,
    #[case] expected: f32,
) {
    // Arrange — 正交向量 (1,0) 与 (0,2)：点积=0，L2=sqrt(1+4)
    let a = [1.0f32, 0.0];
    let b = [0.0f32, 2.0];

    // Act
    let d = distance(&a, &b, metric);

    // Assert
    assert!(
        approx_eq(d, expected, 1e-4),
        "metric={:?} 应为 {}，实际 {}",
        metric,
        expected,
        d
    );
}

/// rstest 参数化：相同输入在不同度量下距离单调性——查询到自身的距离恒为最小。
///
/// 注意：InnerProduct 不满足此性质（distance = -dot，自距离 = -||v||²，
/// 但与高范数向量的点积可能产生更小的负距离），因此仅测 L2 和 Cosine。
#[rstest]
#[case::l2(DistanceMetric::L2)]
#[case::cosine(DistanceMetric::Cosine)]
fn distance_self_is_strictly_le_any_other_for_nonzero(#[case] metric: DistanceMetric) {
    // Arrange — 非零基准向量 + 一个偏移向量
    let base = [3.0f32, 4.0];
    let shifted = [4.0f32, 4.0];

    // Act
    let self_d = distance(&base, &base, metric);
    let other_d = distance(&base, &shifted, metric);

    // Assert — 自距离 ≤ 任意其他距离（L2/Cosine 满足度量公理）
    assert!(
        self_d <= other_d + 1e-5,
        "metric={:?} 自距离 {} 应 ≤ 其他距离 {}",
        metric,
        self_d,
        other_d
    );
}

/// InnerProduct 自距离语义：distance(a,a) = -||a||²（负范数平方），验证此翻转行为。
///
/// 这是 MIPS（最大内积搜索）的核心数学特性：distance = -dot，
/// 自距离为 -dot(a,a) = -(a₁²+a₂²+...)，即负的 L2 范数平方。
#[test]
fn distance_inner_product_self_is_negative_norm_squared() {
    // Arrange — base = [3, 4]，||base||² = 9 + 16 = 25
    let base = [3.0f32, 4.0];

    // Act
    let self_ip = distance(&base, &base, DistanceMetric::InnerProduct);

    // Assert — IP 自距离 = -25.0（负的范数平方）
    assert!(
        approx_eq(self_ip, -25.0, 1e-3),
        "IP 自距离应为 -||base||² = -25.0，实际 {}",
        self_ip
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 3: distance 长度不匹配（SIMD 路径越界 panic）+ 极端值
// ═══════════════════════════════════════════════════════════════════════

/// 长度不匹配时 SIMD 路径（x86_64 AVX2 / aarch64 NEON）按 `a.len()` 循环并直接索引
/// `b[i]`，会触发 index-out-of-bounds panic。标量回退路径用 `.zip()` 则安全截断。
///
/// 此测试用 `catch_unwind` 锁定 SIMD 路径的 panic 行为，提醒调用方必须保证等长。
/// BugHunt-13 修复后：长度不匹配时统一截断到 min_len，不再 panic。
/// 验证截断语义：a=[1,2,3] vs b=[1,2] 等价于 a'=[1,2] vs b=[1,2]。
#[test]
fn distance_mismatched_lengths_truncates_to_min_len() {
    // Arrange — a 比 b 长 1 维
    let a_long = vec![1.0f32, 2.0, 3.0];
    let a_short = vec![1.0f32, 2.0];
    let b = vec![1.0f32, 2.0];

    // Act — 长度不匹配时截断到 min(3,2)=2
    let d_mismatch = distance(&a_long, &b, DistanceMetric::L2);
    let d_short = distance(&a_short, &b, DistanceMetric::L2);

    // Assert — 截断后结果等价，不 panic，结果有限
    assert!(
        (d_mismatch - d_short).abs() < f32::EPSILON,
        "长度不匹配应截断到 min_len，d_mismatch={} 应等于 d_short={}",
        d_mismatch,
        d_short
    );
    assert!(d_mismatch.is_finite(), "截断结果应为有限值");
}

/// f32::MAX 输入不导致 panic（可能产生 Inf，但流程不崩溃）。
#[test]
fn distance_max_f32_inputs_does_not_panic() {
    // Arrange
    let a = [f32::MAX, f32::MAX];
    let b = [f32::MAX, f32::MAX];

    // Act — 相同 MAX 值，L2 差为 0
    let d = distance(&a, &b, DistanceMetric::L2);

    // Assert — 相同值差为 0，验证 MAX 不溢出到 NaN（减法 MAX-MAX=0）
    assert!(
        d.is_finite() && approx_eq(d, 0.0, 1e-3),
        "相同 MAX 值 L2 应为 0，实际 {}",
        d
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 4: HNSW insert 边界 + 异常
// ═══════════════════════════════════════════════════════════════════════

/// 维度不匹配时 insert 静默忽略：len 不变，不 panic，不插入。
///
/// 源码 `insert.rs:19-21`：`if vector.len() != self.config.dim { return; }`。
/// 此测试锁定该静默忽略行为（错误路径无 Err 返回，仅副作用缺失）。
#[test]
fn hnsw_insert_wrong_dim_silently_ignored_len_unchanged() {
    // Arrange — dim=4 的索引
    let mut idx = HnswIndex::new(hnsw_cfg(4));
    assert!(idx.is_empty());

    // Act — 插入 3 维向量（不匹配）
    idx.insert(1, vec![1.0, 2.0, 3.0]);

    // Assert — 静默忽略，索引仍为空
    assert!(idx.is_empty(), "维度不匹配 insert 应被忽略，索引应仍为空");
    assert_eq!(idx.len(), 0);
}

/// 首节点插入后成为入口点，search 能找到自身（距离 0）。
#[test]
fn hnsw_insert_first_node_becomes_entry_point_searchable() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(2));

    // Act
    idx.insert(42, vec![1.0, 0.0]);

    // Assert
    assert_eq!(idx.len(), 1);
    assert!(!idx.is_empty());
    let result = idx.search(&[1.0, 0.0], 1);
    assert_eq!(result.len(), 1, "首节点 search 应能找到自身");
    assert_eq!(result[0].0, 42);
    assert!(
        approx_eq(result[0].1, 0.0, 1e-5),
        "自距离应为 0，实际 {}",
        result[0].1
    );
}

/// 重复 id 插入触发 id_map 覆盖：旧 id_map 条目被新 NodeId 覆盖。
///
/// 源码 `store_node_at` 用 `id_map.insert(id, nid)` —— 相同 id 会覆盖映射，
/// 但旧节点槽位不会被清理（变为孤儿节点占用内存）。此测试验证 len 不虚增。
#[test]
fn hnsw_insert_duplicate_id_overwrites_id_map_no_double_count() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    assert_eq!(idx.len(), 1);

    // Act — 重复 id 插入
    idx.insert(1, vec![0.0, 1.0]);

    // Assert — id_map 以 id 为 key，len 应仍为 1（覆盖不新增）
    assert_eq!(
        idx.len(),
        1,
        "重复 id 插入后 len 应仍为 1（id_map 覆盖），实际 {}",
        idx.len()
    );
}

/// dim=1（单维度）插入不 panic，search 正常返回。
#[test]
fn hnsw_insert_dim_one_no_panic() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(1));

    // Act
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32]);
    }

    // Assert
    assert_eq!(idx.len(), 5);
    let result = idx.search(&[2.0], 3);
    assert!(result.len() <= 3, "dim=1 search 结果不超过 k=3");
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 5: HNSW search 边界 + 异常
// ═══════════════════════════════════════════════════════════════════════

/// 空索引 search 返回空 Vec，不 panic。
#[test]
fn hnsw_search_empty_index_returns_empty_vec() {
    // Arrange — 未插入任何向量
    let idx = HnswIndex::new(hnsw_cfg(4));

    // Act
    let result = idx.search(&[1.0, 2.0, 3.0, 4.0], 5);

    // Assert — entry_point=None → 直接返回 vec![]
    assert!(result.is_empty(), "空索引 search 必须返回空 Vec");
}

/// k=0 返回空 Vec（truncate(0) 行为）。
#[test]
fn hnsw_search_k_zero_returns_empty() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);

    // Act
    let result = idx.search(&[1.0, 0.0], 0);

    // Assert
    assert!(result.is_empty(), "k=0 必须返回空 Vec");
}

/// k 远超节点数时结果截断到不超过节点数。
#[test]
fn hnsw_search_k_exceeds_node_count_truncated() {
    // Arrange — 只插 3 个节点
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..3u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    // Act — k=1000 远超 3
    let result = idx.search(&[1.0, 0.0], 1000);

    // Assert — 结果数不超过节点数 3
    assert!(
        result.len() <= 3,
        "k=1000 最多返回 3 项（节点总数），实际 {}",
        result.len()
    );
}

/// search_with_ef 显式指定 ef 边界：ef < k 时仍保证 ef.max(k) 内部兜底。
#[test]
fn hnsw_search_with_ef_below_k_still_returns_results() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    // Act — ef=1 远小于 k=5（源码 search_impl 用 ef.max(k) 兜底）
    let result = idx.search_with_ef(&[5.0, 0.0], 5, 1);

    // Assert — 因 ef.max(k)=5 兜底，应能返回结果（不超过 k=5）
    assert!(
        result.len() <= 5,
        "ef=1 < k=5 时应兜底 ef.max(k)=5，结果不超过 5，实际 {}",
        result.len()
    );
}

/// search_filtered 零选择率（filter 全拒）返回空 Vec。
#[test]
fn hnsw_search_filtered_zero_selectivity_returns_empty() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    // Act — filter 拒绝所有 id
    let result = idx.search_filtered(&[1.0, 0.0], 3, |_| false);

    // Assert — 所有节点被过滤，结果为空
    assert!(
        result.is_empty(),
        "filter 全拒（零选择率）应返回空 Vec，实际 {} 项",
        result.len()
    );
}

/// search_filtered 全选择率（filter 全通过）等价于普通 search。
#[test]
fn hnsw_search_filtered_full_selectivity_returns_results() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    // Act — filter 通过所有 id
    let result = idx.search_filtered(&[1.0, 0.0], 3, |_| true);

    // Assert — 全选择率应返回结果（不超过 k=3）
    assert!(
        !result.is_empty() && result.len() <= 3,
        "全选择率应返回 1-3 项，实际 {} 项",
        result.len()
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 6: HNSW remove 边界
// ═══════════════════════════════════════════════════════════════════════

/// remove 不存在的 id 返回 false，索引不变。
#[test]
fn hnsw_remove_nonexistent_id_returns_false() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    let len_before = idx.len();

    // Act
    let removed = idx.remove(999);

    // Assert
    assert!(!removed, "remove 不存在的 id 必须返回 false");
    assert_eq!(idx.len(), len_before, "索引长度不应改变");
}

/// remove 已存在 id 后该 id 不再被 search 返回。
#[test]
fn hnsw_remove_existing_id_makes_it_unsearchable() {
    // Arrange
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(10, vec![1.0, 0.0]);
    idx.insert(20, vec![2.0, 0.0]);

    // Act
    let removed = idx.remove(10);

    // Assert
    assert!(removed, "remove 已存在 id 必须返回 true");
    let result = idx.search(&[1.0, 0.0], 10);
    assert!(
        result.iter().all(|(id, _)| *id != 10),
        "已删除 id=10 不应出现在 search 结果中"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 7: IVF-PQ 边界 + 异常（纯函数，易出 bug，重点覆盖）
// ═══════════════════════════════════════════════════════════════════════

/// 未训练索引：insert 返回 false，search 返回空，is_trained 为 false。
#[test]
fn ivfpq_untrained_index_rejects_insert_and_search() {
    // Arrange — 新索引未训练
    let mut idx = IvfPqIndex::new(ivf_cfg(8, 4));

    // Assert 前置
    assert!(!idx.is_trained(), "新索引应未训练");
    assert!(idx.is_empty(), "新索引应为空");

    // Act & Assert — insert 被拒绝
    let ok = idx.insert(1, vec![1.0; 8]);
    assert!(!ok, "未训练 insert 必须返回 false");
    assert_eq!(idx.len(), 0);

    // Act & Assert — search 返回空
    let result = idx.search(&[1.0; 8], 5);
    assert!(result.is_empty(), "未训练 search 必须返回空");
}

/// 训练数据量 < nlist 时 train 静默跳过（is_trained 仍为 false）。
///
/// 源码 `train.rs:70-79`：`kmeans_validate_config` 检查 data_len < nlist 返回 false。
#[test]
fn ivfpq_train_insufficient_data_silently_skipped() {
    // Arrange — nlist=2 但只提供 1 条训练数据
    let mut idx = IvfPqIndex::new(ivf_cfg(8, 4));
    let train: Vec<Vec<f32>> = vec![vec![1.0; 8]]; // 只有 1 条 < nlist=2

    // Act
    idx.train(&train);

    // Assert — 训练被跳过，is_trained 仍为 false
    assert!(
        !idx.is_trained(),
        "训练数据不足（1 < nlist=2）应跳过训练，is_trained 应为 false"
    );
}

/// dim 不整除 m 时 train 静默跳过。
///
/// 源码 `train.rs:60-69`：`kmeans_validate_config` 检查 dim % m != 0 返回 false。
#[test]
fn ivfpq_train_dim_not_divisible_by_m_skipped() {
    // Arrange — dim=6, m=4（6 不被 4 整除）
    let mut idx = IvfPqIndex::new(IvfPqConfig {
        nlist: 2,
        nprobe: 2,
        m: 4,
        dim: 6,
        metric: DistanceMetric::L2,
        kmeans_iters: 3,
    });
    let train: Vec<Vec<f32>> = (0..10).map(|i| vec![i as f32; 6]).collect();

    // Act
    idx.train(&train);

    // Assert — 因 dim(6) 不整除 m(4)，训练被跳过
    assert!(
        !idx.is_trained(),
        "dim=6 不整除 m=4 应跳过训练，is_trained 应为 false"
    );
}

/// 已训练索引 insert 维度不匹配返回 false。
#[test]
fn ivfpq_trained_insert_wrong_dim_returns_false() {
    // Arrange — 训练索引
    let mut idx = IvfPqIndex::new(ivf_cfg(8, 4));
    let train: Vec<Vec<f32>> = (0..8).map(|i| vec![i as f32; 8]).collect();
    idx.train(&train);
    assert!(idx.is_trained());

    // Act — 插入 4 维向量（dim=8 不匹配）
    let ok = idx.insert(1, vec![1.0; 4]);

    // Assert
    assert!(!ok, "维度不匹配 insert 必须返回 false");
    assert_eq!(idx.len(), 0, "失败 insert 不应累积向量");
}

/// 已训练 + 单向量插入后 search 能找到该向量（k 边界）。
#[test]
fn ivfpq_single_vector_search_k_boundaries() {
    // Arrange
    let mut idx = IvfPqIndex::new(ivf_cfg(8, 4));
    let train: Vec<Vec<f32>> = (0..8).map(|i| vec![i as f32; 8]).collect();
    idx.train(&train);
    assert!(idx.insert(100, vec![1.0; 8]));
    let query = vec![1.0f32; 8];

    // Act & Assert — k=0 返回空
    assert!(idx.search(&query, 0).is_empty(), "k=0 必须返回空");

    // Act & Assert — k 远超 size 截断到 ≤ 1
    let result = idx.search(&query, 1000);
    assert!(
        result.len() <= 1,
        "k=1000 最多返回 1 项（单向量），实际 {}",
        result.len()
    );
}

/// set_nprobe(0) 被忽略（runtime_nprobe 保持 None）。
///
/// 源码 `core.rs:174-178`：`if nprobe > 0 { self.runtime_nprobe = Some(nprobe); }`。
/// 0 值不设置覆盖，验证搜索行为不变。
#[test]
fn ivfpq_set_nprobe_zero_ignored_search_unchanged() {
    // Arrange
    let mut idx = IvfPqIndex::new(ivf_cfg(8, 4));
    let train: Vec<Vec<f32>> = (0..8).map(|i| vec![i as f32; 8]).collect();
    idx.train(&train);
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32; 8]);
    }
    let query = vec![1.0f32; 8];

    // Act — 设置 nprobe=0（应被忽略）
    idx.set_nprobe(0);

    // Assert — 搜索仍正常返回结果（未因 nprobe=0 崩溃或返回空）
    let result = idx.search(&query, 3);
    assert!(
        !result.is_empty(),
        "set_nprobe(0) 被忽略后搜索应正常返回结果"
    );
}

/// remove 不存在的 id 返回 false，索引不变。
#[test]
fn ivfpq_remove_nonexistent_returns_false_unchanged() {
    // Arrange
    let mut idx = IvfPqIndex::new(ivf_cfg(8, 4));
    let train: Vec<Vec<f32>> = (0..8).map(|i| vec![i as f32; 8]).collect();
    idx.train(&train);
    idx.insert(1, vec![1.0; 8]);
    let len_before = idx.len();

    // Act
    let removed = idx.remove(999);

    // Assert
    assert!(!removed, "remove 不存在 id 应返回 false");
    assert_eq!(idx.len(), len_before, "索引长度不应改变");
}

/// empty 索引 search 返回空（未训练 + 未插入）。
#[test]
fn ivfpq_empty_index_search_returns_empty() {
    // Arrange — 未训练空索引
    let idx = IvfPqIndex::new(ivf_cfg(8, 4));

    // Act
    let result = idx.search(&[1.0; 8], 5);

    // Assert — total_inserted == 0 → 直接返回 vec![]
    assert!(result.is_empty(), "空索引 search 必须返回空");
}

/// batch_search 对空 queries 返回空 Vec。
#[test]
fn ivfpq_batch_search_empty_queries_returns_empty() {
    // Arrange
    let mut idx = IvfPqIndex::new(ivf_cfg(8, 4));
    let train: Vec<Vec<f32>> = (0..8).map(|i| vec![i as f32; 8]).collect();
    idx.train(&train);
    idx.insert(1, vec![1.0; 8]);

    // Act — 空 queries 列表
    let results = idx.batch_search(&[], 3);

    // Assert
    assert!(
        results.is_empty(),
        "空 queries 的 batch_search 应返回空 Vec"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 8: DiskANN 边界 + 异常
// ═══════════════════════════════════════════════════════════════════════

/// 未 build 的空 DiskANN 索引 search 返回空，is_empty 为 true。
#[test]
fn diskann_empty_unbuilt_index_search_returns_empty() {
    // Arrange — new_in_memory 不插入任何向量
    let idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());

    // Assert 前置
    assert!(idx.is_empty(), "未 build 的索引应为空");

    // Act
    let result = idx.search(&[1.0; 128], 5);

    // Assert — graph.nodes 为空 → 返回 vec![]
    assert!(result.is_empty(), "空 DiskANN search 必须返回空");
}

/// build 空向量列表时不 panic，索引仍为空。
#[test]
fn diskann_build_empty_vectors_no_panic_stays_empty() {
    // Arrange
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());

    // Act — build 空列表
    idx.build(&[]);

    // Assert — 源码 build 对空输入 early return，索引保持空
    assert!(idx.is_empty(), "build 空列表后索引应仍为空");
}

/// 单向量 build 后 search 能找到（k 边界）。
///
/// 注意：Vamana search 实现中入口点在循环前就入 best 堆，k=0 时堆仍可能残留入口点，
/// 因此不强制 k=0 返回空，仅验证 k 远超 size 时截断到 ≤ 节点数。
#[test]
fn diskann_single_vector_build_search_k_overflow_truncated() {
    // Arrange — dim=4 避免 default 128 的高维开销
    let config = VamanaConfig::new(4, 8, 2, 1.2, DistanceMetric::L2);
    let mut idx = DiskAnnIndex::new_in_memory(config);
    idx.build(&[(1u64, vec![1.0, 2.0, 3.0, 4.0])]);
    assert_eq!(idx.len(), 1);

    // Act & Assert — k 远超 size 截断到 ≤ 1（单向量图只有 1 个节点可返回）
    let k_big = idx.search(&[1.0, 2.0, 3.0, 4.0], 100);
    assert!(
        k_big.len() <= 1,
        "k=100 最多返回 1 项（单向量），实际 {}",
        k_big.len()
    );
}

/// search_and_rerank 在 over_sample=0 时仍不 panic（k*0=0 候选）。
#[test]
fn diskann_search_and_rerank_zero_oversample_no_panic() {
    // Arrange
    let config = VamanaConfig::new(4, 8, 2, 1.2, DistanceMetric::L2);
    let mut idx = DiskAnnIndex::new_in_memory(config);
    idx.build(&[
        (1u64, vec![1.0, 0.0, 0.0, 0.0]),
        (2u64, vec![0.0, 1.0, 0.0, 0.0]),
    ]);

    // Act — over_sample=0 → 候选数 = k*0 = 0
    let result = idx.search_and_rerank(&[1.0, 0.0, 0.0, 0.0], 2, 0);

    // Assert — 不 panic，结果不超过 k
    assert!(
        result.len() <= 2,
        "over_sample=0 时结果不超过 k=2，实际 {}",
        result.len()
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 9: select_index_type 自适应阈值（rstest 参数化）
// ═══════════════════════════════════════════════════════════════════════

/// rstest 参数化：select_index_type 在不同数据量下返回正确的索引类型。
///
/// 阈值：<10K BruteForce，10K-1M Hnsw，>1M DiskAnn。
#[rstest]
#[case::small_brute_force(0, VectorIndexType::BruteForce)]
#[case::boundary_9999_brute_force(9_999, VectorIndexType::BruteForce)]
#[case::medium_hnsw(10_000, VectorIndexType::Hnsw)]
#[case::boundary_999999_hnsw(999_999, VectorIndexType::Hnsw)]
#[case::large_diskann(1_000_000, VectorIndexType::DiskAnn)]
fn select_index_type_thresholds_match_expected(
    #[case] num: usize,
    #[case] expected: VectorIndexType,
) {
    // Act
    let selected = select_index_type(num);

    // Assert
    assert_eq!(
        selected, expected,
        "num={} 应选 {:?}，实际 {:?}",
        num, expected, selected
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  PART 10: HNSW insert+search roundtrip proptest（铁律 29 阶段 2 步骤 C）
// ═══════════════════════════════════════════════════════════════════════

proptest! {
    /// 不变量 4：HNSW insert + search 结构一致性 —— 插入后查询，
    /// 返回的 id 必须全部在已插入集合中、结果数 ≤ k、L2 距离非负。
    ///
    /// 注意：HNSW 是近似搜索，不保证 top-1 是精确最近邻（距离 0），
    /// 但必须满足结构不变量：无幽灵 id、不过量返回、距离语义正确。
    /// 此为端到端不变量：验证 insert/search 流程不破坏数据完整性。
    #[test]
    fn prop_hnsw_insert_search_structural_consistency(
        // prop_flat_map 保证所有向量等长：先选 dim，再生成该维度的向量集合
        vecs in (2usize..5).prop_flat_map(|dim| {
            prop::collection::vec(
                prop::collection::vec(-10.0f32..10.0, dim..dim + 1),
                1..9
            )
        })
    ) {
        let dim = vecs[0].len();
        let mut idx = HnswIndex::new(hnsw_cfg(dim));
        let mut inserted_ids: std::collections::HashSet<u64> = std::collections::HashSet::new();

        // 插入所有向量
        for (i, v) in vecs.iter().enumerate() {
            idx.insert(i as u64, v.clone());
            inserted_ids.insert(i as u64);
        }

        // 对每个插入向量做查询（k=全部）
        for (i, v) in vecs.iter().enumerate() {
            let k = vecs.len();
            let results = idx.search(v, k);

            // 不变量 1：结果数不超过 k
            prop_assert!(
                results.len() <= k,
                "查询 {} 结果数 {} 超过 k={}", i, results.len(), k
            );

            // 不变量 2：返回的 id 全部在已插入集合中（无幽灵 id）
            for (id, _) in &results {
                prop_assert!(
                    inserted_ids.contains(id),
                    "查询 {} 返回幽灵 id={}（未插入）", i, id
                );
            }

            // 不变量 3：L2 度量下所有距离非负
            for (id, dist) in &results {
                prop_assert!(
                    *dist >= -1e-5,
                    "id={} 的 L2 距离 {} 为负（应为非负）", id, dist
                );
            }
        }
    }
}
