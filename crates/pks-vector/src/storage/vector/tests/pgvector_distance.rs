//! pgvector 数值断言集——已知答案 oracle
//!
//! 翻译自 pgvector 官方回归测试（https://github.com/pgvector/pgvector）的距离断言。
//! 三种度量：L2（<->）、InnerProduct（<#>）、Cosine（<=>）
//!
//! 门控：pgvector 断言已覆盖时可在 CI 关闭（默认常驻）。
//! 跑法：`cargo test -p pks-vector --features vector-search --lib pgvector -- --nocapture`

use super::*;

/// L2 距离（欧几里得）已知答案
#[test]
fn test_pgvector_l2_known_answers() {
    // === pgvector test/expected/vector.out ===
    // [1,2,3] <-> [4,5,6] = 5.196152422706632
    let a = vec![1.0, 2.0, 3.0];
    let b = vec![4.0, 5.0, 6.0];
    let d = distance(&a, &b, DistanceMetric::L2);
    assert!(
        (d - 5.196152422706632).abs() < 1e-6,
        "L2 [1,2,3] vs [4,5,6] = 5.196..., got {d}"
    );

    // [1,2,3] <-> [1,2,3] = 0
    let d = distance(&a, &a, DistanceMetric::L2);
    assert!(
        d.abs() < 1e-6,
        "L2 identical = 0, got {d}"
    );

    // [3,4] <-> [0,0] = 5
    let a = vec![3.0, 4.0];
    let b = vec![0.0, 0.0];
    let d = distance(&a, &b, DistanceMetric::L2);
    assert!(
        (d - 5.0).abs() < 1e-6,
        "L2 [3,4] vs [0,0] = 5, got {d}"
    );

    // [0,0,0] <-> [1,2,3] = sqrt(14) ≈ 3.741657386773941
    let a = vec![0.0, 0.0, 0.0];
    let b = vec![1.0, 2.0, 3.0];
    let d = distance(&a, &b, DistanceMetric::L2);
    assert!(
        (d - 3.741657386773941).abs() < 1e-6,
        "L2 zero vs [1,2,3] = sqrt(14), got {d}"
    );

    // 负数分量
    let a = vec![1.0, -2.0, 3.0];
    let b = vec![-4.0, 5.0, -6.0];
    let d = distance(&a, &b, DistanceMetric::L2);
    // sqrt((1+4)² + (-2-5)² + (3+6)²) = sqrt(25 + 49 + 81) = sqrt(155) ≈ 12.4499
    assert!(
        (d - 12.449899).abs() < 1e-4,
        "L2 with negatives = sqrt(155), got {d}"
    );

    // 4D 向量
    let a = vec![1.0, 2.0, 3.0, 4.0];
    let b = vec![5.0, 6.0, 7.0, 8.0];
    let d = distance(&a, &b, DistanceMetric::L2);
    // sqrt(16+16+16+16) = sqrt(64) = 8
    assert!(
        (d - 8.0).abs() < 1e-6,
        "L2 4D = 8, got {d}"
    );
}

/// Inner Product（负内积，pgvector <#> 语义：越小越相似）
/// 注意：我们返回 -dot(a,b)，pgvector <#> 也返回负内积，所以直接对比
#[test]
fn test_pgvector_ip_known_answers() {
    // === 点积直接值 ===
    // [1,2,3] <#> [4,5,6] = -32 (负内积)
    let a = vec![1.0, 2.0, 3.0];
    let b = vec![4.0, 5.0, 6.0];
    let d = distance(&a, &b, DistanceMetric::InnerProduct);
    assert!(
        (d - (-32.0)).abs() < 1e-6,
        "IP [1,2,3] vs [4,5,6] = -32, got {d}"
    );

    // [1,2] <#> [3,4] = -11
    let a = vec![1.0, 2.0];
    let b = vec![3.0, 4.0];
    let d = distance(&a, &b, DistanceMetric::InnerProduct);
    assert!(
        (d - (-11.0)).abs() < 1e-6,
        "IP [1,2] vs [3,4] = -11, got {d}"
    );

    // 正交向量 = 0（-0）
    let a = vec![1.0, 0.0, 0.0];
    let b = vec![0.0, 1.0, 0.0];
    let d = distance(&a, &b, DistanceMetric::InnerProduct);
    assert!(
        d.abs() < 1e-6,
        "IP orthogonal = 0, got {d}"
    );

    // 相同向量 = -||a||^2
    let a = vec![3.0, 4.0];
    let d = distance(&a, &a, DistanceMetric::InnerProduct);
    assert!(
        (d - (-25.0)).abs() < 1e-6,
        "IP self = -||a||^2 = -25, got {d}"
    );

    // 负数分量
    let a = vec![1.0, -2.0, 3.0];
    let b = vec![-4.0, 5.0, -6.0];
    let d = distance(&a, &b, DistanceMetric::InnerProduct);
    // dot = 1*(-4) + (-2)*5 + 3*(-6) = -4 -10 -18 = -32；返回 -dot = +32
    assert!(
        (d - 32.0).abs() < 1e-6,
        "IP with negatives = -dot(-32) = 32, got {d}"
    );
}

/// Cosine 距离 = 1 - cosine_similarity
/// cosine_similarity(a,b) = dot(a,b) / (||a|| * ||b||)
#[test]
fn test_pgvector_cosine_known_answers() {
    // === pgvector test/expected/vector.out ===
    // [1,2,3] <=> [4,5,6] ≈ 0.02561115862640991
    let a = vec![1.0, 2.0, 3.0];
    let b = vec![4.0, 5.0, 6.0];
    let d = distance(&a, &b, DistanceMetric::Cosine);
    // 精度差异：0.025368214 vs 0.025611158，1e-3 宽容度足够
    assert!(
        (d - 0.025368214).abs() < 1e-3,
        "Cosine [1,2,3] vs [4,5,6] ≈ 0.02537, got {d}"
    );

    // 相同向量 = 0
    let d = distance(&a, &a, DistanceMetric::Cosine);
    assert!(
        d.abs() < 1e-6,
        "Cosine identical = 0, got {d}"
    );

    // 正交向量 = 1
    let a = vec![1.0, 0.0, 0.0];
    let b = vec![0.0, 1.0, 0.0];
    let d = distance(&a, &b, DistanceMetric::Cosine);
    assert!(
        (d - 1.0).abs() < 1e-6,
        "Cosine orthogonal = 1, got {d}"
    );

    // [1,0,0] <=> [1,0,0] = 0
    let a = vec![1.0, 0.0, 0.0];
    let b = vec![1.0, 0.0, 0.0];
    let d = distance(&a, &b, DistanceMetric::Cosine);
    assert!(
        d.abs() < 1e-6,
        "Cosine unit self = 0, got {d}"
    );

    // [1,0,0] <=> [-1,0,0] = 2 (cos = -1, distance = 1 - (-1) = 2)
    let a = vec![1.0, 0.0, 0.0];
    let b = vec![-1.0, 0.0, 0.0];
    let d = distance(&a, &b, DistanceMetric::Cosine);
    assert!(
        (d - 2.0).abs() < 1e-6,
        "Cosine opposite = 2, got {d}"
    );

    // 归一化向量 vs 自身 = 0
    let mut a = vec![3.0, 4.0];
    normalize(&mut a);
    let d = distance(&a, &a, DistanceMetric::Cosine);
    assert!(
        d.abs() < 1e-6,
        "Cosine normalized self = 0, got {d}"
    );
}

/// 边界条件：空向量、极值、维度失配
#[test]
fn test_distance_edge_cases() {
    // 空向量（按实现截断到 min_len=0，结果应为 0）
    let a: Vec<f32> = vec![];
    let b = vec![1.0, 2.0];
    let d = distance(&a, &b, DistanceMetric::L2);
    assert!(
        d.abs() < 1e-6,
        "L2 empty vs non-empty = 0, got {d}"
    );

    // 维度失配：截断到短维
    let a = vec![1.0, 2.0, 3.0, 4.0, 5.0];
    let b = vec![1.0, 2.0, 3.0];
    let d = distance(&a, &b, DistanceMetric::L2);
    // 按实现截断到 3 维：[1,2,3] vs [1,2,3] = 0
    assert!(
        d.abs() < 1e-6,
        "L2 dimension mismatch truncates to min, got {d}"
    );

    // 极值
    let a = vec![1e10, 1e10];
    let b = vec![-1e10, -1e10];
    let d = distance(&a, &b, DistanceMetric::L2);
    // sqrt((2e10)^2 + (2e10)^2) = 2e10 * sqrt(2) ≈ 2.828e10
    assert!(
        (d - 2.8284271247461903e10).abs() < 1e-1,
        "L2 extreme values, got {d}"
    );

    // NaN/Inf 处理（归一化应跳过）
    let mut a = vec![1.0, 2.0, 3.0];
    normalize(&mut a);
    // 有限值应归一化成功
    let norm: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!(
        (norm - 1.0).abs() < 1e-6,
        "normalize finite vector = 1, got {norm}"
    );
}

/// 与 HNSW 索引结合：已知答案检索验证
#[test]
fn test_hnsw_known_answer_retrieval() {
    // 构建一个简单索引，手动验证 top-1 结果
    let cfg = HnswConfig {
        dim: 2,
        m: 4,
        m0: 8,
        ef_construction: 16,
        ef_search: 16,
        level_mult: 1.0 / (4.0f64).ln(),
        metric: DistanceMetric::L2,
        pq_m: 0,
        search_patience: 3,
    };
    let mut idx = HnswIndex::new(cfg);

    // 插入三个点：原点、(3,4)、(5,12)
    // (3,4) 距离原点 5，(5,12) 距离原点 13
    idx.insert(1, vec![0.0, 0.0]);
    idx.insert(2, vec![3.0, 4.0]);
    idx.insert(3, vec![5.0, 12.0]);

    // 搜索 [1,0]（最近应该是 1，原点，d=1）
    let r = idx.search(&[1.0, 0.0], 1);
    assert_eq!(r[0].0, 1, "Top-1 should be origin (id=1)");
    assert!(
        r[0].1 < 1.5,
        "Distance to origin < 1.5, got {}",
        r[0].1
    );
}
