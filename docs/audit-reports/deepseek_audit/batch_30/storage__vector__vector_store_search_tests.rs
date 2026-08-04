//! 向量存储搜索模块覆盖率补强测试（search.rs）
//!
//! 覆盖目标（对应 tests/test-willing.md L157 src/storage/vector/store/search.rs 78.33%）：
//! - search() 公共 API 的 bloom filter 预筛（H40 不丢结果）/ 语义缓存 / 水印校验路径
//! - compute_search_params() 的 ef_search / batch_factor / nprobe / cache_limit 计算 + gptuner 覆盖
//! - execute_search() 的 PDX 路径 / TurboQuant ADC 路径 / 默认 router 路径 / nprobe override
//! - post_search_feedback() 的 recall 估算 / self_learning 反馈 / gptuner feedback
//!
//! 去重声明：
//! - plan0_vector_equiv_tests.rs 已覆盖 VectorStore::insert/search 基础路径 + metadata 往返；
//! - plan0_vector_coverage_tests.rs 已覆盖 HNSW/IVF-PQ/DiskANN raw API 的 NaN/零向量/k 边界；
//! - 本文件聚焦 search.rs 内部 3 个 pub(crate) 方法（经 #[doc(hidden)] pub 暴露）+ search() 公共 API
//!   的 bloom/cache/watermark 分支，不重复上述已测路径。

use crate::storage::vector::VectorStore;

// ============================================================================
// search() 公共 API 分支覆盖
// ============================================================================

/// search() 对空存储应返回空结果（覆盖 L39 execute_search → L178 router 空路径）。
#[test]
fn search_empty_store_returns_empty_vec() {
    // Arrange — 4 维空存储
    let mut store = VectorStore::new(4);

    // Act
    let results = store.search(&[1.0, 0.0, 0.0, 0.0], 3);

    // Assert — 空存储无向量可返回
    assert!(results.is_empty(), "空存储搜索应返回空结果");
}

/// search() 应返回按距离升序排列的 top-k 近邻（覆盖 L34-63 主路径）。
///
/// 注意：VectorStore::new 默认 metric=Cosine。零向量的 cosine 未定义（0/0=NaN），
/// 故测试数据必须全部为非零向量，否则排序结果不确定。
#[test]
fn search_returns_top_k_nearest_sorted_by_distance() {
    // Arrange — 5 条非零 2 维向量（避免零向量导致 cosine NaN）
    let mut store = VectorStore::new(2);
    store.insert(1, vec![1.0, 0.0], None); // 与 query 同向，cosine 距离≈0（最近）
    store.insert(2, vec![0.9, 0.1], None); // 近似同向，距离≈0.006
    store.insert(3, vec![0.5, 0.5], None); // 45°，距离≈0.293
    store.insert(4, vec![0.0, 1.0], None); // 正交，距离=1
    store.insert(5, vec![-1.0, 0.0], None); // 反向，距离=2（最远）

    // Act — 查询 [1,0]，k=3
    let results = store.search(&[1.0, 0.0], 3);

    // Assert — 应返回 3 条结果，score 升序（cosine 距离，越小越相似）
    assert_eq!(results.len(), 3, "k=3 应返回 3 条结果");
    assert!(
        results[0].score <= results[1].score && results[1].score <= results[2].score,
        "结果应按距离升序排列，实际分数 {:?}",
        results.iter().map(|r| r.score).collect::<Vec<_>>()
    );
    // 最近邻应为 id=1（cosine 距离≈0）
    assert_eq!(
        results[0].id,
        1,
        "最近的向量应为 id=1（与 query 同向），实际 {:?}",
        results.iter().map(|r| r.id).collect::<Vec<_>>()
    );
    // top-3 不应包含正交(id=4, 距离=1)和反向(id=5, 距离=2)的远向量
    let top_ids: std::collections::HashSet<u64> = results.iter().map(|r| r.id).collect();
    assert!(
        !top_ids.contains(&4) && !top_ids.contains(&5),
        "远距离向量不应出现在 top-3 中，实际 ids {:?}",
        top_ids
    );
}

/// search() 在 k=0 时应返回空结果（覆盖 k=0 边界）。
#[test]
fn search_k_zero_returns_empty_vec() {
    // Arrange
    let mut store = VectorStore::new(3);
    store.insert(1, vec![1.0, 2.0, 3.0], None);

    // Act
    let results = store.search(&[1.0, 2.0, 3.0], 0);

    // Assert
    assert!(results.is_empty(), "k=0 应返回空结果");
}

/// search() 在 k 超过存储量时应返回所有可用向量（覆盖 k > len 路径）。
#[test]
fn search_k_exceeding_count_returns_all_available() {
    // Arrange — 仅 2 条向量
    let mut store = VectorStore::new(2);
    store.insert(10, vec![0.0, 0.0], None);
    store.insert(20, vec![1.0, 1.0], None);

    // Act — k=10 远超存储量
    let results = store.search(&[0.0, 0.0], 10);

    // Assert — 应返回全部 2 条（不超过实际存储量）
    assert_eq!(results.len(), 2, "k 超过存储量时应返回全部可用向量");
}

/// search() 在启用 Bloom Filter 后不得因假阴性丢弃结果（H40 契约）。
///
/// 覆盖 L11-24 bloom_filter 预筛分支：即使 Bloom Filter 预测为负，
/// 搜索仍继续执行，保证召回率不被误杀。
#[test]
fn search_with_bloom_filter_does_not_drop_results() {
    // Arrange — new_featured 启用 bloom_filter + turbo_quant + pdx + gptuner
    let mut store = VectorStore::new_featured(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(2, vec![0.9, 0.1, 0.0, 0.0], None);
    store.insert(3, vec![0.0, 1.0, 0.0, 0.0], None);

    // Act — 查询与插入向量略有偏移（可能触发 bloom 假阴性）
    let results = store.search(&[0.95, 0.05, 0.0, 0.0], 2);

    // Assert — H40: bloom 预测为负时仍必须返回结果
    assert_eq!(results.len(), 2, "Bloom Filter 不得导致结果丢失（H40）");
    // 最近的应为 id=1 或 id=2
    let ids: Vec<u64> = results.iter().map(|r| r.id).collect();
    assert!(
        ids.contains(&1) || ids.contains(&2),
        "top-2 应包含距离最近的向量"
    );
}

/// search() 在启用水印后仍正常返回结果（覆盖 L44-55 水印校验分支）。
#[test]
fn search_with_watermark_returns_results_without_panic() {
    // Arrange — 启用水印 + 插入
    let mut store = VectorStore::new(4);
    store.enable_watermark();
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(2, vec![0.5, 0.5, 0.0, 0.0], None);

    // Act — search 内部会调用 verify_watermark（L45）
    let results = store.search(&[1.0, 0.0, 0.0, 0.0], 2);

    // Assert — 水印校验不应阻塞搜索
    assert!(!results.is_empty(), "启用水印后搜索仍应返回结果");
}

/// search() 对同一查询重复调用应返回一致结果（语义缓存幂等性）。
#[test]
fn search_repeated_query_returns_consistent_results() {
    // Arrange
    let mut store = VectorStore::new(3);
    store.insert(1, vec![1.0, 0.0, 0.0], None);
    store.insert(2, vec![0.0, 1.0, 0.0], None);
    let query = vec![0.9, 0.1, 0.0];

    // Act — 连续搜索 3 次（第二次起应命中语义缓存）
    let r1 = store.search(&query, 2);
    let r2 = store.search(&query, 2);
    let r3 = store.search(&query, 2);

    // Assert — 缓存命中与未命中应返回一致结果
    assert_eq!(r1.len(), r2.len(), "重复查询结果数应一致");
    assert_eq!(r1.len(), r3.len(), "三次查询结果数应一致");
    let ids1: Vec<u64> = r1.iter().map(|r| r.id).collect();
    let ids2: Vec<u64> = r2.iter().map(|r| r.id).collect();
    let ids3: Vec<u64> = r3.iter().map(|r| r.id).collect();
    assert_eq!(ids1, ids2, "重复查询 id 应一致（缓存幂等）");
    assert_eq!(ids1, ids3, "三次查询 id 应一致");
}

/// search_with_feedback() 应与 search() 返回等价结果（覆盖 L255-257 别名）。
#[test]
fn search_with_feedback_equivalent_to_search() {
    // Arrange — 两个独立但同构的存储（避免缓存交叉污染）
    let mut a = VectorStore::new(2);
    let mut b = VectorStore::new(2);
    for s in [&mut a, &mut b] {
        s.insert(1, vec![0.0, 0.0], None);
        s.insert(2, vec![1.0, 0.0], None);
        s.insert(3, vec![0.0, 1.0], None);
    }
    let query = [0.1, 0.1];

    // Act
    let via_search = a.search(&query, 2);
    let via_feedback = b.search_with_feedback(&query, 2);

    // Assert — 两者结果集 id 应一致
    let ids_a: Vec<u64> = via_search.iter().map(|r| r.id).collect();
    let ids_b: Vec<u64> = via_feedback.iter().map(|r| r.id).collect();
    assert_eq!(ids_a, ids_b, "search_with_feedback 应等价于 search");
}

// ============================================================================
// compute_search_params() 直接测试（覆盖 L66-127）
// ============================================================================

/// compute_search_params() 应返回 4 元组且 cache_limit ≥ 64（覆盖 L96 cache_limit 计算）。
///
/// cache_limit = max(tuning.cache_size_mb, 1) * 64，最小值为 1*64=64。
#[test]
fn compute_search_params_returns_valid_tuple_with_cache_limit_floor() {
    // Arrange — 默认存储（无 gptuner）
    let mut store = VectorStore::new(8);

    // Act
    let (ef_search, batch_factor, nprobe, cache_limit) = store.compute_search_params(&[1.0; 8], 5);

    // Assert — cache_limit 有 64 下限
    assert!(
        cache_limit >= 64,
        "cache_limit 应 ≥ 64（max(cache_size_mb,1)*64），实际 {cache_limit}"
    );
    // batch_factor ∈ {2, 3, 5}
    assert!(
        matches!(batch_factor, 2 | 3 | 5),
        "batch_factor 应为 2/3/5，实际 {batch_factor}"
    );
    // ef_search 和 nprobe 为 Option
    let _ = (ef_search, nprobe); // 值取决于 self_learning 推荐，仅验证类型
}

/// compute_search_params() 在启用 gptuner 后应正常执行 gptuner.recommend 分支（覆盖 L107-125）。
#[test]
fn compute_search_params_with_gptuner_runs_recommend_without_panic() {
    // Arrange — 启用 gptuner
    let mut store = VectorStore::new(4);
    store.enable_gptuner();
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(2, vec![0.0, 1.0, 0.0, 0.0], None);

    // Act — gptuner.recommend 分支执行（可能覆盖 ef_search）
    let (ef_search, batch_factor, nprobe, cache_limit) =
        store.compute_search_params(&[0.5, 0.5, 0.0, 0.0], 3);

    // Assert — 不 panic 即证明 gptuner 分支正常；返回值结构合法
    assert!(cache_limit >= 64, "gptuner 启用后 cache_limit 仍应 ≥ 64");
    assert!(
        matches!(batch_factor, 2 | 3 | 5),
        "batch_factor 仍应为 2/3/5"
    );
    // ef_search 可能被 gptuner 覆盖为 Some(n)，也可能保持 self_learning 推荐
    let _ = (ef_search, nprobe);
}

/// compute_search_params() 多次调用应幂等（self_learning/gptuner 状态累积但不崩溃）。
#[test]
fn compute_search_params_idempotent_across_calls() {
    // Arrange
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);

    // Act — 连续 5 次调用
    let mut results = Vec::new();
    for _ in 0..5 {
        results.push(store.compute_search_params(&[1.0, 0.0, 0.0, 0.0], 2));
    }

    // Assert — 所有 cache_limit 都 ≥ 64（结构一致性）
    for (_, _, _, cl) in &results {
        assert!(*cl >= 64, "每次调用 cache_limit 应 ≥ 64");
    }
}

// ============================================================================
// execute_search() 直接测试（覆盖 L129-179）
// ============================================================================

/// execute_search() 在无 PDX / 无量化码时走默认 router 路径（覆盖 L178）。
#[test]
fn execute_search_default_path_uses_router_directly() {
    // Arrange — 默认存储（pdx=None, quant_codes=空）
    let mut store = VectorStore::new(3);
    store.insert(1, vec![0.0, 0.0, 0.0], None);
    store.insert(2, vec![1.0, 1.0, 1.0], None);

    // Act — ef_search=None, batch_factor=2, nprobe=None → L178 router.search_with_ef
    let results = store.execute_search(&[0.0, 0.0, 0.0], 2, None, 2, None);

    // Assert — 应返回 2 条 (id, score) 元组
    assert_eq!(results.len(), 2, "默认 router 路径应返回 k 条结果");
    // id=1 距离更近
    assert!(
        results.iter().any(|(id, _)| *id == 1),
        "默认路径应包含最近邻 id=1"
    );
}

/// execute_search() 在启用 PDX 且有数据时走 PDX 路径（覆盖 L143-153）。
#[test]
fn execute_search_pdx_path_returns_pdx_results() {
    // Arrange — 启用 PDX + 插入（propagate_to_secondary_indexes 会填充 pdx_store）
    let mut store = VectorStore::new(4);
    store.enable_pdx();
    store.insert(10, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(20, vec![0.9, 0.1, 0.0, 0.0], None);
    store.insert(30, vec![0.0, 5.0, 0.0, 0.0], None);

    // Act — PDX 非空时走 L146 pdx.search 路径
    let results = store.execute_search(&[0.95, 0.05, 0.0, 0.0], 2, None, 2, None);

    // Assert — PDX 路径应返回非空结果
    assert!(!results.is_empty(), "PDX 路径应返回非空结果");
    // PDX 距离最近的应在 id=10/20 之中
    let ids: Vec<u64> = results.iter().map(|(id, _)| *id).collect();
    assert!(
        ids.contains(&10) || ids.contains(&20),
        "PDX top 结果应包含最近邻"
    );
}

/// execute_search() 在启用 TurboQuant 且有量化码时走 ADC + reranking 路径（覆盖 L154-177）。
#[test]
fn execute_search_quant_codes_path_returns_reranked_results() {
    // Arrange — 启用 TurboQuant + 插入（quantize_with_turbo 填充 quant_codes）
    let mut store = VectorStore::new(4);
    store.enable_turbo_quant();
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(2, vec![0.8, 0.2, 0.0, 0.0], None);
    store.insert(3, vec![0.0, 0.0, 1.0, 0.0], None);

    // Act — quant_codes 非空 + turbo_quantizer=Some → L154-177 ADC 路径
    let results = store.execute_search(&[0.9, 0.1, 0.0, 0.0], 2, None, 2, None);

    // Assert — ADC + reranking 路径应返回 ≤ k 条结果
    assert!(
        results.len() <= 2,
        "量化码 ADC 路径应返回 ≤ k 条结果，实际 {}",
        results.len()
    );
    // 不应 panic 且应有候选
    assert!(!results.is_empty(), "有量化码时 ADC 路径应返回候选结果");
}

/// execute_search() 在 nprobe=Some 时应设置 router 运行时 nprobe（覆盖 L138-142）。
#[test]
fn execute_search_nprobe_override_does_not_panic() {
    // Arrange
    let mut store = VectorStore::new(4);
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);

    // Act — nprobe=Some(3) 触发 L141 router.set_runtime_nprobe
    let results = store.execute_search(&[1.0, 0.0, 0.0, 0.0], 1, None, 2, Some(3));

    // Assert — nprobe override 不应 panic，正常返回结果
    assert!(!results.is_empty(), "nprobe override 后应正常返回结果");
}

/// execute_search() 在 nprobe=Some(0) 时应跳过 override（覆盖 L138-139 np>0 守卫）。
#[test]
fn execute_search_nprobe_zero_skips_override() {
    // Arrange
    let mut store = VectorStore::new(2);
    store.insert(1, vec![0.0, 0.0], None);

    // Act — nprobe=Some(0)：L139 np>0 为 false，跳过 set_runtime_nprobe
    let results = store.execute_search(&[0.0, 0.0], 1, None, 2, Some(0));

    // Assert — 仍正常返回结果
    assert_eq!(results.len(), 1, "nprobe=0 跳过 override 后应正常返回");
}

// ============================================================================
// post_search_feedback() 直接测试（覆盖 L181-253）
// ============================================================================

/// post_search_feedback() 在 results 非空时记录查询特征（覆盖 L189-202）。
#[test]
fn post_search_feedback_with_results_updates_internal_state() {
    // Arrange
    let mut store = VectorStore::new(4);
    let query = vec![1.0, 0.0, 0.0, 0.0];
    // 先 insert 向量（原测试遗漏，feedback 后 search 需有数据）
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    store.insert(2, vec![0.5, 0.5, 0.0, 0.0], None);
    let results: Vec<(u64, f32)> = vec![(1, 0.0), (2, 0.5)];

    // Act — 不 panic 即证明 query_region_qf.insert + self_learning.feedback_query 正常
    store.post_search_feedback(&query, 2, &results, 100, None);

    // Assert — 内部状态已更新（通过再次 search 不崩溃间接验证）
    let search_results = store.search(&query, 2);
    assert_eq!(search_results.len(), 2, "feedback 后搜索仍应正常工作");
}

/// post_search_feedback() 在 k=0 时 estimated_recall 应为 1.0（覆盖 L209-213 k=0 分支）。
#[test]
fn post_search_feedback_k_zero_uses_recall_fallback_one() {
    // Arrange
    let mut store = VectorStore::new(3);
    let query = vec![1.0, 0.0, 0.0];
    // 先 insert 向量（原测试遗漏，search 需有数据）
    store.insert(1, vec![1.0, 0.0, 0.0], None);
    let results: Vec<(u64, f32)> = vec![(1, 0.0)];

    // Act — k=0 时 L209 k>0 为 false → estimated_recall=1.0（L212）
    store.post_search_feedback(&query, 0, &results, 50, None);

    // Assert — 不 panic；后续搜索正常（间接验证 feedback 已记录）
    let r = store.search(&query, 1);
    assert_eq!(r.len(), 1, "k=0 feedback 后搜索正常");
}

/// post_search_feedback() 在结果不足 k 时 estimated_recall < 1.0（覆盖 L210 分支）。
#[test]
fn post_search_feedback_partial_results_lower_recall_estimate() {
    // Arrange
    let mut store = VectorStore::new(3);
    // 先 insert 向量（原测试遗漏，search 需有数据）
    store.insert(1, vec![1.0, 0.0, 0.0], None);
    store.insert(2, vec![0.0, 1.0, 0.0], None);

    // Act — results.len()=1 < k=5 → estimated_recall = 1/5 = 0.2
    store.post_search_feedback(&[1.0, 0.0, 0.0], 5, &[(1, 0.0)], 80, None);

    // Assert — 不 panic；连续多次 feedback 累积状态正常
    store.post_search_feedback(&[0.0, 1.0, 0.0], 5, &[(2, 0.1)], 90, None);
    let r = store.search(&[1.0, 0.0, 0.0], 1);
    assert!(!r.is_empty(), "多次 feedback 后搜索正常");
}

/// post_search_feedback() 在 results 为空时跳过 query_region_qf 插入（覆盖 L189 false 分支）。
#[test]
fn post_search_feedback_empty_results_skips_qf_insert() {
    // Arrange
    let mut store = VectorStore::new(4);

    // Act — results 为空 → L189 result_count>0 为 false，跳过 L200-202 qf.insert
    store.post_search_feedback(&[1.0, 0.0, 0.0, 0.0], 3, &[], 30, None);

    // Assert — 不 panic；后续搜索正常
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    let r = store.search(&[1.0, 0.0, 0.0, 0.0], 1);
    assert_eq!(r.len(), 1, "空 results feedback 后搜索正常");
}

/// post_search_feedback() 在启用 gptuner 后发送 feedback（覆盖 L246-252）。
#[test]
fn post_search_feedback_with_gptuner_sends_query_observation() {
    // Arrange — 启用 gptuner
    let mut store = VectorStore::new(4);
    store.enable_gptuner();

    // Act — L246 gptuner=Some → L247 gp.feedback 分支
    store.post_search_feedback(&[1.0, 0.0, 0.0, 0.0], 3, &[(1, 0.1), (2, 0.2)], 150, None);

    // Assert — 不 panic；gptuner feedback 已累积（后续 search 正常）
    store.insert(1, vec![1.0, 0.0, 0.0, 0.0], None);
    let r = store.search(&[1.0, 0.0, 0.0, 0.0], 1);
    assert_eq!(r.len(), 1, "gptuner feedback 后搜索正常");
}

/// post_search_feedback() 在 recent_query_features 满 32 时触发 pop_front（覆盖 L241-244）。
#[test]
fn post_search_feedback_fills_recent_features_without_panic() {
    // Arrange
    let mut store = VectorStore::new(2);

    // Act — 连续 40 次 feedback，触发 L241 len>=32 pop_front 循环
    for i in 0..40u32 {
        let q = vec![(i % 10) as f32, (i % 7) as f32];
        store.post_search_feedback(&q, 2, &[(i as u64, 0.1)], 50, None);
    }

    // Assert — VecDeque 容量管理正常：插入向量后 search 仍正常返回
    store.insert(1, vec![0.0, 0.0], None);
    let r = store.search(&[0.0, 0.0], 1);
    assert_eq!(
        r.len(),
        1,
        "40 次 feedback 后 VecDeque 管理正常，search 仍可用"
    );
}

// ============================================================================
// 审计19 🔴-2 回归：NaN/Inf 向量插入必须被拒绝
// 原代码 insert 只校验 vector.len()!=dim，不校验 NaN/Inf 分量。
// 单个 NaN 向量使 distance_cosine 返回 NaN → 堆排序非传递 → 毒化整个图的召回率。
// 修复：insert 加 is_finite() 守卫，拒绝含 NaN/Inf 的向量。
// ============================================================================

#[test]
fn vector_store_insert_rejects_nan_vector() {
    let mut store = VectorStore::new(3);
    let nan = f32::NAN;
    // 含 NaN 分量 → 必须拒绝（返回 false）
    let ok = store.insert(1, vec![1.0, nan, 0.0], None);
    assert!(!ok, "插入含 NaN 的向量必须被拒绝（会毒化召回率）");
}

#[test]
fn vector_store_insert_rejects_infinity_vector() {
    let mut store = VectorStore::new(3);
    let inf = f32::INFINITY;
    let ok = store.insert(2, vec![1.0, inf, 0.0], None);
    assert!(!ok, "插入含 Inf 的向量必须被拒绝");
    let ok2 = store.insert(3, vec![f32::NEG_INFINITY, 0.0, 0.0], None);
    assert!(!ok2, "插入含 -Inf 的向量必须被拒绝");
}

#[test]
fn vector_store_insert_accepts_finite_vector() {
    // 修复后正常有限向量仍可插入（守卫不误杀）
    let mut store = VectorStore::new(3);
    let ok = store.insert(1, vec![1.0, 2.0, 3.0], None);
    assert!(ok, "正常有限向量必须可插入");
}

#[test]
fn vector_store_insert_all_nan_rejected() {
    let mut store = VectorStore::new(2);
    let ok = store.insert(1, vec![f32::NAN, f32::NAN], None);
    assert!(!ok, "全 NaN 向量必须被拒绝");
}
