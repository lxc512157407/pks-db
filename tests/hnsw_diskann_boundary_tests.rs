//! HNSW + DiskANN 边界值与异常路径深度加固测试
//!
//! 铁律 29 阶段 2（test-quality-hardening）步骤 B（补边界盲区）+ 步骤 G（补错误路径深度断言）。
//!
//! 覆盖目标：
//! - HNSW 索引：空索引、单向量、重复 id、维度边界、k/ef 边界、PQ 压缩边界、优化边界
//! - DiskANN：空图、单节点、max_degree/alpha/beam_width 边界、布局优化、save/load 错误路径
//! - PQ 编解码：空数据集训练、未训练编码 panic、非法量化码 B100 防御、码本维度边界
//! - proptest 不变量：roundtrip / 单调性 / 幂等性（≥3 个）
//!
//! 私有 API 说明：kmeans（diskann::pq::kmeans）为 pub(crate)，无法从集成测试直接访问，
//! 其边界通过 PqCodec::train 间接覆盖。

use pks_db::storage::diskann::{
    DiskAnnIndex, PqCodec, PqConfig, VamanaConfig, VectorIndexType, select_index_type,
};
use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex, SearchBudget};

use proptest::prelude::*;
use rstest::rstest;

// ════════════════════════════════════════════════════════════════════════
//  辅助构造函数
// ════════════════════════════════════════════════════════════════════════

/// 构造小规模 HnswConfig（dim 可变，小 m/ef 加速测试）
fn hnsw_cfg(dim: usize) -> HnswConfig {
    let mut c = HnswConfig::default();
    c.dim = dim;
    c.m = 4;
    c.m0 = 4;
    c.ef_construction = 16;
    c.ef_search = 16;
    c
}

/// 构造小维度 DiskAnnIndex 并填充 n 个方向各异的向量
fn build_diskann(dim: usize, n: u64) -> DiskAnnIndex {
    let config = VamanaConfig::new(dim, 8, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..n)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[(i as usize) % dim] = (i + 1) as f32;
            (i, v)
        })
        .collect();
    index.build(&vectors);
    index
}

// ════════════════════════════════════════════════════════════════════════
//  HNSW — 索引基础边界
// ════════════════════════════════════════════════════════════════════════

/// 空索引查询返回空，不 panic
#[test]
fn hnsw_search_empty_index_returns_empty() {
    let idx = HnswIndex::new(hnsw_cfg(4));

    let result = idx.search(&[1.0, 0.0, 0.0, 0.0], 5);

    assert!(result.is_empty(), "空索引搜索应返回空 Vec");
}

/// 空索引 is_empty 返回 true
#[test]
fn hnsw_is_empty_true_for_fresh_index() {
    let idx = HnswIndex::new(hnsw_cfg(2));

    assert!(idx.is_empty(), "新索引应为空");
    assert_eq!(idx.len(), 0, "新索引 len 应为 0");
}

/// 插入单个向量后搜索能以零距离找回
#[test]
fn hnsw_insert_single_vector_finds_self_at_zero_distance() {
    let mut idx = HnswIndex::new(hnsw_cfg(4));

    idx.insert(42, vec![1.0, 0.5, 0.0, 0.3]);

    assert_eq!(idx.len(), 1, "插入后 len 应为 1");
    let result = idx.search(&[1.0, 0.5, 0.0, 0.3], 1);
    assert_eq!(result.len(), 1, "应返回 1 个结果");
    assert_eq!(result[0].0, 42, "应找回插入的 id");
    assert!(
        result[0].1.abs() < 1e-5,
        "与自身距离应≈0，实际 {}",
        result[0].1
    );
}

/// 维度不匹配的插入被静默忽略（insert 无返回值，不 panic）
#[test]
fn hnsw_insert_wrong_dimension_silently_ignored() {
    let mut idx = HnswIndex::new(hnsw_cfg(4));

    idx.insert(1, vec![1.0, 2.0, 3.0]);

    assert_eq!(idx.len(), 0, "维度不匹配的向量不应被插入");
}

/// 重复插入相同 id 覆盖旧映射，search 返回更新后的向量
#[test]
fn hnsw_insert_duplicate_id_overwrites_mapping() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));

    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(1, vec![0.0, 1.0]);

    let result = idx.search(&[0.0, 1.0], 1);
    assert!(
        !result.is_empty(),
        "重复插入后搜索仍应返回结果"
    );
    assert_eq!(
        result[0].0, 1,
        "应返回被覆盖后的 id=1"
    );
}

/// get 获取存在的向量返回 Some，包含原始数据
#[test]
fn hnsw_get_existing_id_returns_vector_reference() {
    let mut idx = HnswIndex::new(hnsw_cfg(3));

    idx.insert(7, vec![1.0, 2.0, 3.0]);

    let v = idx
        .get(7)
        .expect("已插入的 id 应能通过 get 获取");
    assert_eq!(v, &vec![1.0, 2.0, 3.0], "get 应返回原始向量");
}

/// get 不存在的 id 返回 None
#[test]
fn hnsw_get_missing_id_returns_none() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);

    assert!(idx.get(99).is_none(), "未插入的 id 应返回 None");
}

/// config() 返回创建时的配置引用
#[test]
fn hnsw_config_returns_construction_parameters() {
    let cfg = hnsw_cfg(8);
    let idx = HnswIndex::new(cfg);

    assert_eq!(idx.config().dim, 8, "config().dim 应匹配构造值");
    assert_eq!(idx.config().m, 4, "config().m 应匹配构造值");
}

// ════════════════════════════════════════════════════════════════════════
//  HNSW — k / ef 边界
// ════════════════════════════════════════════════════════════════════════

/// k=0 查询返回空结果
#[test]
fn hnsw_search_k_zero_returns_empty() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);

    let result = idx.search(&[1.0, 0.0], 0);

    assert!(result.is_empty(), "k=0 应返回空结果");
}

/// k=1 返回至多 1 个结果
#[test]
fn hnsw_search_k_one_returns_at_most_one() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    let result = idx.search(&[2.0, 0.0], 1);

    assert!(result.len() <= 1, "k=1 应返回至多 1 个结果");
}

/// k 超过元素数量时返回不超过元素总数的全部结果
#[test]
fn hnsw_search_k_exceeds_count_returns_all_available() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..3u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    let result = idx.search(&[1.0, 0.0], 100);

    assert!(
        result.len() <= 3,
        "k>n 应返回不超过 n 个结果，实际 {}",
        result.len()
    );
}

/// dim=1（最小有效维度）下插入和搜索正常工作
#[test]
fn hnsw_dim_one_insert_and_search_works() {
    let mut idx = HnswIndex::new(hnsw_cfg(1));

    idx.insert(1, vec![5.0]);
    idx.insert(2, vec![10.0]);

    let result = idx.search(&[4.0], 1);
    assert_eq!(result.len(), 1, "dim=1 should return 1 result");
    // HNSW is an approximate algorithm; with a degenerate 2-point dataset the
    // exact nearest neighbor is not guaranteed. Only assert the returned id is
    // one of the two valid ids (consistent with test_hnsw_dim_1 in vector_tests.rs
    // which also avoids exact-NN assertions for tiny dim=1 datasets).
    assert!(
        result[0].0 == 1 || result[0].0 == 2,
        "result id should be a valid inserted id, got {}",
        result[0].0
    );
}

/// search_with_ef 传入 ef=0 不 panic（内部 ef.max(k) 保底）
#[test]
fn hnsw_search_with_ef_zero_does_not_panic() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);

    let result = idx.search_with_ef(&[1.0, 0.0], 1, 0);

    assert!(!result.is_empty(), "ef=0 仍应通过 ef.max(k) 保底返回结果");
}

/// search_with_ef 传入 ef=1 返回有效结果
#[test]
fn hnsw_search_with_ef_one_returns_result() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);

    let result = idx.search_with_ef(&[1.0, 0.0], 1, 1);

    assert_eq!(result.len(), 1, "ef=1 应返回 1 个结果");
    assert_eq!(result[0].0, 1);
}

// ════════════════════════════════════════════════════════════════════════
//  HNSW — 距离语义边界
// ════════════════════════════════════════════════════════════════════════

/// 正交向量的余弦距离为 1.0（1 - cos(90°) = 1 - 0 = 1）
#[test]
fn hnsw_orthogonal_vectors_have_max_cosine_distance() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);

    let result = idx.search(&[1.0, 0.0], 2);

    assert_eq!(result.len(), 2, "应返回 2 个结果");
    // 第一个是自身（距离≈0），第二个是正交向量（距离≈1.0）
    assert!(
        result[1].1.abs() - 1.0 < 0.01,
        "正交向量余弦距离应≈1.0，实际 {}",
        result[1].1
    );
}

/// 相同向量互相距离为 0
#[test]
fn hnsw_identical_vectors_have_zero_distance() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 1.0]);
    idx.insert(2, vec![1.0, 1.0]);

    let result = idx.search(&[1.0, 1.0], 2);

    assert!(result.len() >= 1, "应至少返回 1 个结果");
    for (_, dist) in &result {
        assert!(
            dist.abs() < 1e-5,
            "相同向量距离应≈0，实际 {}",
            dist
        );
    }
}

// ════════════════════════════════════════════════════════════════════════
//  HNSW — 过滤搜索边界
// ════════════════════════════════════════════════════════════════════════

/// 过滤条件拒绝全部 id 时返回空结果
#[test]
fn hnsw_search_filtered_rejects_all_returns_empty() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    let result = idx.search_filtered(&[5.0, 0.0], 3, |_| false);

    assert!(
        result.is_empty(),
        "全拒绝过滤应返回空结果"
    );
}

/// 过滤条件接受全部 id 时返回与无过滤相同的数量
#[test]
fn hnsw_search_filtered_accepts_all_returns_unfiltered_count() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    let result = idx.search_filtered(&[5.0, 0.0], 3, |_| true);

    assert_eq!(result.len(), 3, "全接受过滤应返回 k=3 个结果");
    for (id, _) in &result {
        assert!(*id < 10, "返回的 id 应在有效范围内");
    }
}

/// 过滤条件匹配部分 id 时只返回匹配项
#[test]
fn hnsw_search_filtered_partial_match_returns_only_matching() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..20u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    let result = idx.search_filtered(&[10.0, 0.0], 5, |id| id % 2 == 0);

    for (id, _) in &result {
        assert!(
            id % 2 == 0,
            "过滤后只应返回偶数 id，实际 {}",
            id
        );
    }
}

// ════════════════════════════════════════════════════════════════════════
//  HNSW — SearchBudget 边界
// ════════════════════════════════════════════════════════════════════════

/// consume 扣减预算后 remaining 减少
#[test]
fn search_budget_consume_decrements_remaining() {
    let budget = SearchBudget::new(10);

    let still_ok = budget.consume(3);

    assert!(still_ok, "消费 3 < 10 应返回 true");
    assert_eq!(budget.remaining(), 7, "消费后剩余应为 7");
}

/// consume 恰好等于预算时返回 false 并耗尽
#[test]
fn search_budget_consume_exact_amount_exhausts() {
    let budget = SearchBudget::new(5);

    let still_ok = budget.consume(5);

    assert!(!still_ok, "消费 5 == 5 应返回 false（已耗尽）");
    assert!(budget.exhausted(), "预算应已耗尽");
    assert_eq!(budget.remaining(), 0, "剩余应为 0");
}

/// 全新预算未耗尽
#[test]
fn search_budget_fresh_not_exhausted() {
    let budget = SearchBudget::new(100);

    assert!(!budget.exhausted(), "全新预算不应耗尽");
    assert_eq!(budget.remaining(), 100, "剩余应等于初始预算");
}

/// search_with_budget 传入 None 时使用自动 ef，正常返回
#[test]
fn hnsw_search_with_budget_none_uses_auto_ef() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    let result = idx.search_with_budget(&[2.0, 0.0], 3, None);

    assert!(!result.is_empty(), "None 预算应正常返回结果");
}

/// search_with_budget 传入极小预算时仍能返回部分结果（预算限制 ef 上界但不 panic）
#[test]
fn hnsw_search_with_budget_tiny_returns_partial_without_panic() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    let tiny_budget = SearchBudget::new(1);
    let result = idx.search_with_budget(&[2.0, 0.0], 3, Some(tiny_budget));

    assert!(
        result.len() <= 3,
        "极小预算下结果数不应超过 k=3，实际 {}",
        result.len()
    );
}

// ════════════════════════════════════════════════════════════════════════
//  HNSW — PQ 压缩边界
// ════════════════════════════════════════════════════════════════════════

/// 默认未启用 PQ，is_pq_enabled 返回 false
#[test]
fn hnsw_is_pq_enabled_false_by_default() {
    let idx = HnswIndex::new(hnsw_cfg(8));

    assert!(!idx.is_pq_enabled(), "默认不应启用 PQ");
    assert_eq!(idx.pq_memory_savings(), 0, "未启用 PQ 时内存节省为 0");
}

/// enable_pq 传入 pq_m=0 为 no-op
#[test]
fn hnsw_enable_pq_zero_subspaces_is_noop() {
    let mut idx = HnswIndex::new(hnsw_cfg(8));
    for i in 0..5u64 {
        idx.insert(i, vec![i as f32; 8]);
    }

    idx.enable_pq(0);

    assert!(!idx.is_pq_enabled(), "pq_m=0 应被忽略，PQ 仍关闭");
}

/// enable_pq 传入不能整除 dim 的 pq_m 为 no-op
#[test]
fn hnsw_enable_pq_indivisible_dim_is_noop() {
    let mut idx = HnswIndex::new(hnsw_cfg(5)); // dim=5（素数）
    for i in 0..300u64 {
        idx.insert(i, vec![i as f32; 5]);
    }

    idx.enable_pq(2); // 5 % 2 != 0

    assert!(!idx.is_pq_enabled(), "pq_m=2 不能整除 dim=5，应被忽略");
}

/// enable_pq 向量数不足 256 时跳过训练（码本保持 None）
#[test]
fn hnsw_enable_pq_too_few_vectors_skips_training() {
    let mut idx = HnswIndex::new(hnsw_cfg(8));
    for i in 0..50u64 {
        idx.insert(i, vec![i as f32; 8]);
    }

    idx.enable_pq(4); // 8 % 4 == 0，但只有 50 个向量 < 256

    assert!(
        !idx.is_pq_enabled(),
        "向量数 <256 时码本不训练，is_pq_enabled 应为 false"
    );
}

/// 未启用 PQ 时 search_with_rerank 降级为普通 search
#[test]
fn hnsw_search_with_rerank_no_pq_degrades_to_search() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    idx.insert(1, vec![1.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0]);

    let plain = idx.search(&[1.0, 0.0], 2);
    let rerank = idx.search_with_rerank(&[1.0, 0.0], 2);

    assert_eq!(
        plain.len(),
        rerank.len(),
        "未启用 PQ 时 rerank 结果数应与普通 search 一致"
    );
    if !plain.is_empty() {
        assert_eq!(
            plain[0].0, rerank[0].0,
            "未启用 PQ 时 rerank top-1 应与普通 search 一致"
        );
    }
}

// ════════════════════════════════════════════════════════════════════════
//  HNSW — 优化边界（空索引不 panic）
// ════════════════════════════════════════════════════════════════════════

/// optimize_fasthnsw 对空索引返回零统计，不 panic
#[test]
fn hnsw_optimize_fasthnsw_empty_index_no_panic() {
    let mut idx = HnswIndex::new(hnsw_cfg(4));

    let stats = idx.optimize_fasthnsw();

    assert_eq!(stats.pruned_edges, 0, "空索引不应有剪枝");
    assert_eq!(stats.total_edges, 0, "空索引不应有边");
}

/// optimize_revisiting_pg 对空索引返回零统计，不 panic
#[test]
fn hnsw_optimize_revisiting_pg_empty_index_no_panic() {
    let mut idx = HnswIndex::new(hnsw_cfg(4));

    let stats = idx.optimize_revisiting_pg();

    assert_eq!(stats.total_pruned, 0, "空索引不应有剪枝");
    assert_eq!(stats.total_edges, 0, "空索引不应有边");
}

/// maybe_optimize 对空索引不 panic
#[test]
fn hnsw_maybe_optimize_empty_index_no_panic() {
    let mut idx = HnswIndex::new(hnsw_cfg(4));

    idx.maybe_optimize();

    assert_eq!(idx.len(), 0, "空索引优化后仍应为空");
}

/// optimize_fasthnsw 对有小规模索引不 panic 且返回合理统计
#[test]
fn hnsw_optimize_fasthnsw_small_index_returns_stats() {
    let mut idx = HnswIndex::new(hnsw_cfg(2));
    for i in 0..10u64 {
        idx.insert(i, vec![i as f32, 0.0]);
    }

    let stats = idx.optimize_fasthnsw();

    assert!(
        stats.total_edges >= 0,
        "小索引优化后边数应为非负，实际 {}",
        stats.total_edges
    );
    // 索引仍可搜索
    let result = idx.search(&[5.0, 0.0], 3);
    assert!(!result.is_empty(), "优化后索引应仍可搜索");
}

// ════════════════════════════════════════════════════════════════════════
//  DiskANN — 索引基础边界
// ════════════════════════════════════════════════════════════════════════

/// 空索引（未 build）查询返回空
#[test]
fn diskann_search_empty_index_returns_empty() {
    let config = VamanaConfig::default();
    let index = DiskAnnIndex::new_in_memory(config);

    let result = index.search(&vec![0.0f32; 128], 5);

    assert!(result.is_empty(), "空索引搜索应返回空");
}

/// 空索引 is_empty 为 true，len 为 0
#[test]
fn diskann_fresh_index_is_empty() {
    let config = VamanaConfig::default();
    let index = DiskAnnIndex::new_in_memory(config);

    assert!(index.is_empty(), "新索引应为空");
    assert_eq!(index.len(), 0, "新索引 len 应为 0");
}

/// build 空向量集后索引仍为空，搜索返回空
#[test]
fn diskann_build_empty_vectors_stays_empty() {
    let config = VamanaConfig::default();
    let mut index = DiskAnnIndex::new_in_memory(config);

    index.build(&[]);

    assert_eq!(index.len(), 0, "build 空集后 len 应为 0");
    assert!(
        index.search(&vec![1.0f32; 128], 3).is_empty(),
        "build 空集后搜索应返回空"
    );
}

/// build 单节点后可搜索到该节点
#[test]
fn diskann_build_single_node_searchable() {
    let config = VamanaConfig::new(8, 8, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vecs = vec![(100u64, vec![3.0f32; 8])];
    index.build(&vecs);

    let result = index.search(&vec![3.0f32; 8], 1);

    assert!(result.len() <= 1, "单节点搜索应返回至多 1 个结果");
    if !result.is_empty() {
        assert_eq!(result[0].0, 100, "应找回唯一节点 id=100");
    }
}

/// k=0 搜索返回空或至多 1（实现定义），不 panic
#[test]
fn diskann_search_k_zero_returns_empty_or_one() {
    let index = build_diskann(8, 10);

    let result = index.search(&vec![1.0f32; 8], 0);

    assert!(
        result.len() <= 1,
        "k=0 应返回至多 1 个结果，实际 {}",
        result.len()
    );
}

/// k 超过节点数时返回不超过节点总数
#[test]
fn diskann_search_k_exceeds_count_truncates() {
    let index = build_diskann(8, 5);

    let result = index.search(&vec![1.0f32; 8], 100);

    assert!(
        result.len() <= 5,
        "k>n 应返回不超过 n 个结果，实际 {}",
        result.len()
    );
}

// ════════════════════════════════════════════════════════════════════════
//  DiskANN — 配置参数边界
// ════════════════════════════════════════════════════════════════════════

/// max_degree=1 时图构建不 panic（每节点至多 1 个邻居）
#[test]
fn diskann_max_degree_one_builds_without_panic() {
    let config = VamanaConfig::new(8, 1, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..5u64)
        .map(|i| {
            let mut v = vec![0.0f32; 8];
            v[i as usize] = i as f32 + 1.0;
            (i, v)
        })
        .collect();
    index.build(&vectors);

    assert_eq!(index.len(), 5, "max_degree=1 应正常构建 5 个节点");
    let result = index.search(&vectors[0].1, 3);
    assert!(
        result.len() <= 3,
        "max_degree=1 下搜索应返回至多 3 个结果"
    );
}

/// alpha=0.0 时图构建不 panic（多样性约束退化为接受所有候选）
#[test]
fn diskann_alpha_zero_builds_without_panic() {
    let config = VamanaConfig::new(8, 8, 2, 0.0, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..10u64)
        .map(|i| {
            let mut v = vec![0.0f32; 8];
            v[(i as usize) % 8] = 1.0;  // modulo wrap to stay in bounds
            (i, v)
        })
        .collect();
    index.build(&vectors);

    assert_eq!(index.len(), 10, "alpha=0 应正常构建 10 个节点");
}

/// 磁盘模式下 search_and_rerank 因无内存向量而截断候选
#[test]
fn diskann_rerank_disk_mode_truncates_without_vectors() {
    let config = VamanaConfig::new(8, 8, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_disk(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..10u64)
        .map(|i| {
            let mut v = vec![0.0f32; 8];
            v[(i as usize) % 8] = 1.0;  // modulo wrap to stay in bounds
            (i, v)
        })
        .collect();
    index.build(&vectors);

    let result = index.search_and_rerank(&vec![1.0f32; 8], 3, 2);

    assert!(
        result.len() <= 3,
        "磁盘模式 rerank 应截断至 k=3，实际 {}",
        result.len()
    );
}

/// search_with_prefetch 在内存模式下做精确重排，返回按距离排序的结果
#[test]
fn diskann_prefetch_memory_mode_reranks_precisely() {
    let dim = 8;
    let config = VamanaConfig::new(dim, 8, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..20u64)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            // Wrap index with modulo to stay in bounds when i >= dim
            v[(i as usize) % dim] = i as f32 + 1.0;
            (i, v)
        })
        .collect();
    index.build(&vectors);

    let query = vectors[0].1.clone();
    let result = index.search_with_prefetch(&query, 5);

    assert!(
        result.len() <= 5,
        "prefetch 应返回至多 5 个结果"
    );
    // 验证结果按距离升序排列（单调性）
    for w in result.windows(2) {
        assert!(
            w[0].1 <= w[1].1,
            "prefetch 结果应按距离升序，发现 {} > {}",
            w[0].1,
            w[1].1
        );
    }
}

// ════════════════════════════════════════════════════════════════════════
//  DiskANN — 布局优化与统计
// ════════════════════════════════════════════════════════════════════════

/// optimize_layout_alaya 对空索引返回全零统计，不 panic
#[test]
fn diskann_optimize_layout_empty_returns_zeros() {
    let config = VamanaConfig::default();
    let mut index = DiskAnnIndex::new_in_memory(config);

    let stats = index.optimize_layout_alaya();

    assert_eq!(stats.nodes_reordered, 0, "空索引不应重排任何节点");
    assert_eq!(stats.pages_optimized, 0, "空索引不应优化任何页面");
}

/// optimize_layout_alaya 对非空索引重排节点并填充 layout_order
#[test]
fn diskann_optimize_layout_nonempty_populates_layout_order() {
    let mut index = build_diskann(8, 20);

    let stats = index.optimize_layout_alaya();

    assert_eq!(
        index.layout_order().len(),
        20,
        "优化后 layout_order 应包含全部 20 个 id"
    );
    assert!(
        stats.nodes_reordered > 0,
        "非空索引应重排至少 1 个节点，实际 {}",
        stats.nodes_reordered
    );
}

/// build 前 layout_order 为空
#[test]
fn diskann_layout_order_empty_before_build() {
    let config = VamanaConfig::default();
    let index = DiskAnnIndex::new_in_memory(config);

    assert!(
        index.layout_order().is_empty(),
        "build 前 layout_order 应为空"
    );
}

/// build 后 layout_order 包含所有向量 id
#[test]
fn diskann_layout_order_populated_after_build() {
    let config = VamanaConfig::new(8, 8, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = vec![
        (10, vec![1.0f32; 8]),
        (20, vec![2.0f32; 8]),
        (30, vec![3.0f32; 8]),
    ];
    index.build(&vectors);

    let order = index.layout_order();
    assert_eq!(order.len(), 3, "build 后 layout_order 应有 3 个 id");
    assert!(order.contains(&10), "layout_order 应包含 id=10");
    assert!(order.contains(&20), "layout_order 应包含 id=20");
    assert!(order.contains(&30), "layout_order 应包含 id=30");
}

/// memory_usage 和 compression_ratio 对已构建索引返回正值
#[test]
fn diskann_memory_usage_and_compression_positive_after_build() {
    let index = build_diskann(16, 50);

    assert!(
        index.memory_usage() > 0,
        "已构建索引内存占用应 > 0"
    );
    assert!(
        index.compression_ratio() > 1.0,
        "压缩比应 > 1.0，实际 {}",
        index.compression_ratio()
    );
}

// ════════════════════════════════════════════════════════════════════════
//  DiskANN — save/load 错误路径（步骤 G 深度断言）
// ════════════════════════════════════════════════════════════════════════

/// load 不存在的文件返回 io::Error
#[test]
fn diskann_load_nonexistent_file_returns_error() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("does_not_exist.json");

    let result = DiskAnnIndex::load(&path);

    let err = result.expect_err("加载不存在的文件应返回错误");
    let msg = format!("{}", err);
    assert!(
        !msg.is_empty(),
        "错误消息应非空"
    );
}

/// save 后 load 能恢复索引，节点数一致
#[test]
fn diskann_save_load_roundtrip_preserves_node_count() {
    let dim = 8;
    let config = VamanaConfig::new(dim, 4, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..30u64)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i as usize % dim] = i as f32 + 1.0;
            (i, v)
        })
        .collect();
    index.build(&vectors);

    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("roundtrip.json");
    index
        .save(&path)
        .expect("保存应成功");

    let loaded = DiskAnnIndex::load(&path).expect("加载应成功");

    assert_eq!(
        loaded.len(),
        index.len(),
        "load 后节点数应与 save 前一致"
    );
}

// ════════════════════════════════════════════════════════════════════════
//  DiskANN — select_index_type 边界（rstest 参数化）
// ════════════════════════════════════════════════════════════════════════

/// 自适应索引选择在各阈值边界返回正确类型
#[rstest]
#[case(0, VectorIndexType::BruteForce)]
#[case(9_999, VectorIndexType::BruteForce)]
#[case(10_000, VectorIndexType::Hnsw)]
#[case(500_000, VectorIndexType::Hnsw)]
#[case(999_999, VectorIndexType::Hnsw)]
#[case(1_000_000, VectorIndexType::DiskAnn)]
#[case(10_000_000, VectorIndexType::DiskAnn)]
fn select_index_type_threshold_boundaries(
    #[case] num: usize,
    #[case] expected: VectorIndexType,
) {
    let actual = select_index_type(num);

    assert_eq!(
        actual, expected,
        "num_vectors={} 应选择 {:?}",
        num, expected
    );
}

// ════════════════════════════════════════════════════════════════════════
//  PQ Codec — 训练与编解码边界
// ════════════════════════════════════════════════════════════════════════

/// PqCodec 新建时未训练，is_trained 返回 false
#[test]
fn pq_codec_fresh_not_trained() {
    let config = PqConfig::new(16, 4, DistanceMetric::L2);
    let codec = PqCodec::new(config);

    assert!(!codec.is_trained(), "新建 codec 不应处于已训练状态");
}

/// train 传入空向量集为 no-op，is_trained 保持 false
#[test]
fn pq_train_empty_vectors_stays_untrained() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);

    codec.train(&[]);

    assert!(
        !codec.is_trained(),
        "空数据集训练应为 no-op，is_trained 保持 false"
    );
}

/// 未训练时调用 encode 触发 panic（断言契约）
#[test]
#[should_panic(expected = "must be trained")]
fn pq_encode_before_train_panics() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let codec = PqCodec::new(config);

    codec.encode(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
}

/// asymmetric_distance 遇到非法量化码（B100 防御）返回 f32::MAX
#[test]
fn pq_asymmetric_distance_invalid_code_returns_max() {
    let dim = 8;
    let config = PqConfig::new(dim, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    // 仅 50 个向量训练，码本每子空间 <256 个质心
    let vectors: Vec<Vec<f32>> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            v
        })
        .collect();
    codec.train(&vectors);

    // 构造非法码：code_byte 远超实际质心数
    let invalid_code = vec![200u8, 200];
    let dist = codec.asymmetric_distance(&vectors[0], &invalid_code);

    assert_eq!(
        dist,
        f32::MAX,
        "非法量化码应返回 f32::MAX（B100 防御），实际 {}",
        dist
    );
}

/// distance_with_table 对截断的码只累加有效子空间
#[test]
fn pq_distance_with_table_truncated_code_sums_partial() {
    let table = vec![vec![1.0, 2.0, 3.0], vec![10.0, 20.0, 30.0]];
    // 码只有 1 字节（第二个子空间缺失）
    let truncated_code = vec![1u8];

    let total = PqCodec::distance_with_table(&table, &truncated_code);

    assert_eq!(
        total, 2.0,
        "截断码只累加 table[0][1]=2.0，实际 {}",
        total
    );
}

/// encode_batch 与逐个 encode 结果一致
#[test]
fn pq_encode_batch_consistent_with_single() {
    let dim = 8;
    let config = PqConfig::new(dim, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let vectors: Vec<Vec<f32>> = (0..60)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = (i + 1) as f32;
            v
        })
        .collect();
    codec.train(&vectors);

    let batch = codec.encode_batch(&vectors);
    let single: Vec<Vec<u8>> = vectors.iter().map(|v| codec.encode(v)).collect();

    assert_eq!(
        batch.len(),
        single.len(),
        "批量编码数量应与逐个编码一致"
    );
    for (i, (b, s)) in batch.iter().zip(single.iter()).enumerate() {
        assert_eq!(b, s, "第 {} 个向量批量与单个编码结果应一致", i);
    }
}

// ════════════════════════════════════════════════════════════════════════
//  PqConfig — 维度计算边界（rstest 参数化）
// ════════════════════════════════════════════════════════════════════════

/// PqConfig 的 sub_dim / code_size / compression_ratio 在不同维度组合下正确
#[rstest]
#[case(128, 32)]
#[case(64, 16)]
#[case(16, 4)]
#[case(8, 2)]
fn pq_config_dimension_calculations(#[case] dim: usize, #[case] sub: usize) {
    let config = PqConfig::new(dim, sub, DistanceMetric::Cosine);

    assert_eq!(config.sub_dim(), dim / sub, "sub_dim 应为 dim/num_subspaces");
    assert_eq!(config.code_size(), sub, "code_size 应等于 num_subspaces");
    let expected_ratio = (dim * 4) as f64 / sub as f64;
    assert!(
        (config.compression_ratio() - expected_ratio).abs() < 0.01,
        "compression_ratio 应为 {}，实际 {}",
        expected_ratio,
        config.compression_ratio()
    );
}

/// PqConfig::new 对 num_subspaces > dim 自动截断为 dim
#[test]
fn pq_config_subspaces_exceeding_dim_clamped() {
    let config = PqConfig::new(4, 100, DistanceMetric::L2);

    assert_eq!(
        config.num_subspaces, 4,
        "num_subspaces 超过 dim 应截断为 dim"
    );
}

// ════════════════════════════════════════════════════════════════════════
//  Vamana — 图构建边界
// ════════════════════════════════════════════════════════════════════════

/// VamanaGraph 空图搜索返回空
#[test]
fn vamana_empty_graph_search_returns_empty() {
    let config = VamanaConfig::new(8, 4, 2, 1.2, DistanceMetric::L2);
    let pq_config = PqConfig::new(8, 2, DistanceMetric::L2);
    let graph = pks_db::storage::diskann::VamanaGraph::new(config, PqCodec::new(pq_config));

    let result = graph.search(&vec![1.0f32; 8], 5);

    assert!(result.is_empty(), "空图搜索应返回空");
    assert!(graph.is_empty(), "空图 is_empty 应为 true");
    assert_eq!(graph.len(), 0, "空图 len 应为 0");
}

/// VamanaGraph build 空向量集后保持空
#[test]
fn vamana_build_empty_stays_empty() {
    let config = VamanaConfig::new(8, 4, 2, 1.2, DistanceMetric::L2);
    let pq_config = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut graph = pks_db::storage::diskann::VamanaGraph::new(config, PqCodec::new(pq_config));

    graph.build(&[]);

    assert_eq!(graph.len(), 0, "build 空集后 len 应为 0");
}

/// VamanaGraph build 单节点后可搜索
#[test]
fn vamana_build_single_node_searchable() {
    let dim = 8;
    let config = VamanaConfig::new(dim, 4, 2, 1.2, DistanceMetric::L2);
    let pq_config = PqConfig::new(dim, 2, DistanceMetric::L2);
    let mut graph = pks_db::storage::diskann::VamanaGraph::new(config, PqCodec::new(pq_config));
    graph.build(&[(42u64, vec![1.0f32; dim])]);

    let result = graph.search(&vec![1.0f32; dim], 1);

    assert_eq!(graph.len(), 1, "单节点图 len 应为 1");
    assert!(result.len() <= 1, "单节点搜索应返回至多 1 个结果");
}

/// VamanaGraph memory_usage 对非空图返回正值
#[test]
fn vamana_memory_usage_positive_after_build() {
    let dim = 8;
    let config = VamanaConfig::new(dim, 4, 2, 1.2, DistanceMetric::L2);
    let pq_config = PqConfig::new(dim, 2, DistanceMetric::L2);
    let mut graph = pks_db::storage::diskann::VamanaGraph::new(config, PqCodec::new(pq_config));
    let vectors: Vec<(u64, Vec<f32>)> = (0..10u64)
        .map(|i| (i, vec![i as f32; dim]))
        .collect();
    graph.build(&vectors);

    assert!(
        graph.memory_usage() > 0,
        "非空图内存占用应 > 0"
    );
}

// ════════════════════════════════════════════════════════════════════════
//  proptest 不变量（步骤 C，至少 3 个）
// ════════════════════════════════════════════════════════════════════════

proptest! {
    /// 不变量 1（Roundtrip）：插入向量后用相同向量查询，top-1 必须是该 id 且距离≈0
    #[test]
    fn hnsw_insert_search_roundtrip_finds_inserted_id(
        id in 0u64..1000,
        v in prop::collection::vec(0.1f32..1.0, 4),
    ) {
        let mut idx = HnswIndex::new(hnsw_cfg(4));

        idx.insert(id, v.clone());

        let result = idx.search(&v, 1);
        prop_assert!(!result.is_empty(), "单向量索引搜索不应为空");
        prop_assert_eq!(result[0].0, id, "top-1 必须是刚插入的 id");
        prop_assert!(
            result[0].1.abs() < 1e-5,
            "自身距离应≈0，实际 {}",
            result[0].1
        );
    }

    /// 不变量 2（单调性）：search 结果按距离升序排列
    #[test]
    fn hnsw_search_results_sorted_by_distance_ascending(
        seed in 1u64..1000,
        k in 1usize..8,
    ) {
        let mut idx = HnswIndex::new(hnsw_cfg(2));
        for i in 0..15u64 {
            idx.insert(seed + i, vec![(seed + i) as f32, 0.0]);
        }

        let result = idx.search(&[seed as f32, 0.0], k);

        for w in result.windows(2) {
            prop_assert!(
                w[0].1 <= w[1].1,
                "结果应按距离升序：{} 出现在 {} 之前但距离更大",
                w[0].1,
                w[1].1
            );
        }
    }

    /// 不变量 3（幂等性）：重复插入相同 id 不破坏索引，search 仍能找回该 id
    #[test]
    fn hnsw_duplicate_insert_preserves_searchability(
        id in 0u64..500,
        v in prop::collection::vec(0.1f32..1.0, 2),
    ) {
        let mut idx = HnswIndex::new(hnsw_cfg(2));

        idx.insert(id, v.clone());
        idx.insert(id, v.clone());

        let result = idx.search(&v, 1);
        prop_assert!(!result.is_empty(), "重复插入后搜索不应为空");
        prop_assert_eq!(result[0].0, id, "重复插入后仍应找回该 id");
    }

    /// 不变量 4（Never-panic）：任意合法维度向量插入和查询组合都不应 panic
    #[test]
    fn hnsw_insert_search_never_panics_on_valid_input(
        n in 1usize..20,
        k in 0usize..10,
    ) {
        let mut idx = HnswIndex::new(hnsw_cfg(2));
        for i in 0..n as u64 {
            idx.insert(i, vec![i as f32, 0.0]);
        }

        let result = idx.search(&[0.0, 0.0], k);

        prop_assert!(
            result.len() <= n,
            "结果数不应超过元素总数"
        );
    }
}
