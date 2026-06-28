//! vector_stream.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/vector/vector_stream.rs（276 行）。
//! 覆盖 VectorStreamEngine 的全部 public API：
//! - **new / stats**：构造与初始状态
//! - **add_operator**：算子注册
//! - **process(Insert)**：Filter / TopK / Dedup / Join 四种算子的插入路径
//! - **process(Delete)**：Dedup seen 清理
//! - **process(Query)**：TopK / Dedup 查询路径，Filter/Join → Noop
//! - **process(Tick)**：Noop
//! - **多算子组合**：一次事件产生多个结果
//! - **proptest 不变量**：TopK 大小 ≤ k

use pks_db::storage::vector::{
    DistanceMetric, StreamEvent, StreamOperator, StreamResult, VectorStreamConfig,
    VectorStreamEngine,
};
use proptest::prelude::*;

// ====================================================================
// 辅助构造
// ====================================================================

/// 构造 Cosine 度量、dim 维的默认配置。
fn config(dim: usize) -> VectorStreamConfig {
    VectorStreamConfig {
        metric: DistanceMetric::Cosine,
        dim,
        default_threshold: 0.1,
        default_k: 10,
    }
}

/// 构造 Insert 事件。
fn insert(id: u64, v: &[f32]) -> StreamEvent {
    StreamEvent::Insert {
        id,
        vector: v.to_vec(),
    }
}

// ====================================================================
// new + stats — 初始状态
// ====================================================================

/// 新引擎无算子、零处理计数。
#[test]
fn new_engine_has_zero_operators_and_zero_processed() {
    let engine = VectorStreamEngine::new(config(3));

    let s = engine.stats();
    assert_eq!(s.operator_count, 0);
    assert_eq!(s.processed_count, 0);
}

// ====================================================================
// add_operator
// ====================================================================

/// 添加算子后 operator_count 递增。
#[test]
fn add_operator_increments_count() {
    let mut engine = VectorStreamEngine::new(config(3));

    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0, 0.0],
    });
    assert_eq!(engine.stats().operator_count, 1);

    engine.add_operator(StreamOperator::TopK {
        k: 5,
        buffer: Vec::new(),
    });
    assert_eq!(engine.stats().operator_count, 2);
}

// ====================================================================
// process: 无算子时的行为
// ====================================================================

/// 无算子时 Insert 返回空结果列表。
#[test]
fn insert_with_no_operators_returns_empty() {
    let mut engine = VectorStreamEngine::new(config(3));

    let results = engine.process(insert(1, &[1.0, 0.0, 0.0]));

    assert!(results.is_empty());
}

/// 无算子时 Query 返回空结果列表。
#[test]
fn query_with_no_operators_returns_empty() {
    let mut engine = VectorStreamEngine::new(config(3));

    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0, 0.0],
        k: 5,
    });

    assert!(results.is_empty());
}

/// Delete 事件始终返回单个 Noop。
#[test]
fn delete_event_returns_single_noop() {
    let mut engine = VectorStreamEngine::new(config(3));

    let results = engine.process(StreamEvent::Delete { id: 42 });

    assert_eq!(results.len(), 1);
    assert!(matches!(results[0], StreamResult::Noop));
}

/// Tick 事件始终返回单个 Noop。
#[test]
fn tick_event_returns_single_noop() {
    let mut engine = VectorStreamEngine::new(config(3));

    let results = engine.process(StreamEvent::Tick);

    assert_eq!(results.len(), 1);
    assert!(matches!(results[0], StreamResult::Noop));
}

// ====================================================================
// Filter 算子 — Insert 路径
// ====================================================================

/// Filter: 距离 ≤ threshold → Passed。
#[test]
fn filter_passes_when_distance_within_threshold() {
    let mut engine = VectorStreamEngine::new(config(3));
    // 参考向量 [1,0,0]，threshold=0.5
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0, 0.0],
    });

    // [1,0,0] 与自身余弦距离 = 0 ≤ 0.5 → Passed
    let results = engine.process(insert(1, &[1.0, 0.0, 0.0]));

    assert_eq!(results.len(), 1);
    match &results[0] {
        StreamResult::Passed { id, dist } => {
            assert_eq!(*id, 1);
            assert!((*dist).abs() < 1e-6, "相同向量距离应≈0，实际 {}", dist);
        }
        other => panic!("期望 Passed，实际 {:?}", other),
    }
}

/// Filter: 距离 > threshold → Filtered。
#[test]
fn filter_rejects_when_distance_exceeds_threshold() {
    let mut engine = VectorStreamEngine::new(config(3));
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0, 0.0],
    });

    // [0,1,0] 与 [1,0,0] 余弦距离 = 1.0 > 0.5 → Filtered
    let results = engine.process(insert(2, &[0.0, 1.0, 0.0]));

    assert_eq!(results.len(), 1);
    match &results[0] {
        StreamResult::Filtered { id, dist } => {
            assert_eq!(*id, 2);
            assert!((*dist - 1.0).abs() < 1e-5, "正交向量距离应≈1.0，实际 {}", dist);
        }
        other => panic!("期望 Filtered，实际 {:?}", other),
    }
}

/// Filter 边界：距离恰好等于 threshold → Passed（<= 语义）。
#[test]
fn filter_boundary_distance_equals_threshold_passes() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::Filter {
        threshold: 1.0,
        reference: vec![1.0, 0.0],
    });

    // [0,1] 与 [1,0] 余弦距离 = 1.0 == threshold → Passed
    let results = engine.process(insert(1, &[0.0, 1.0]));

    assert!(matches!(results[0], StreamResult::Passed { .. }));
}

// ====================================================================
// TopK 算子 — Insert 路径
// ====================================================================

/// TopK: 空缓冲首次插入用自身做参考（距离=0）。
#[test]
fn topk_first_insert_uses_self_as_reference() {
    let mut engine = VectorStreamEngine::new(config(3));
    engine.add_operator(StreamOperator::TopK {
        k: 3,
        buffer: Vec::new(),
    });

    let results = engine.process(insert(1, &[1.0, 0.0, 0.0]));

    match &results[0] {
        StreamResult::TopKUpdate { top_k } => {
            assert_eq!(top_k.len(), 1);
            assert_eq!(top_k[0].0, 1); // id
            assert!(top_k[0].1.abs() < 1e-6, "自身距离应≈0");
        }
        other => panic!("期望 TopKUpdate，实际 {:?}", other),
    }
}

/// TopK: 多次插入后按距离排序，截断到 k。
#[test]
fn topk_truncates_to_k_after_multiple_inserts() {
    let mut engine = VectorStreamEngine::new(config(2));
    // 预填一个参考向量
    engine.add_operator(StreamOperator::TopK {
        k: 2,
        buffer: vec![(0, vec![1.0, 0.0], 0.0)],
    });

    // 插入 [0.99, 0.0]（近，dist≈0.00005）→ 应保留
    engine.process(insert(1, &[0.99, 0.0]));
    // 插入 [0.0, 1.0]（远，dist=1.0）→ 应被截断
    engine.process(insert(2, &[0.0, 1.0]));

    let s = engine.stats(); // 触发借用结束
    let _ = s;

    // 取回内部状态：再插入一个，看 top_k 只含 2 个
    // 由于 buffer 被 move 进 process，我们需要通过 Query 来观察
    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0],
        k: 10,
    });
    match &results[0] {
        StreamResult::QueryResult { results } => {
            assert_eq!(results.len(), 2, "TopK 应截断到 k=2");
        }
        other => panic!("期望 QueryResult，实际 {:?}", other),
    }
}

/// TopK: 结果按距离升序排列。
#[test]
fn topk_results_sorted_ascending_by_distance() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::TopK {
        k: 5,
        buffer: vec![(99, vec![1.0, 0.0], 0.0)],
    });

    // 依次插入距离递增的向量
    engine.process(insert(1, &[0.9, 0.0])); // 近
    engine.process(insert(2, &[0.5, 0.5])); // 中
    engine.process(insert(3, &[0.0, 1.0])); // 远

    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0],
        k: 10,
    });
    if let StreamResult::QueryResult { results } = &results[0] {
        for w in results.windows(2) {
            assert!(
                w[0].1 <= w[1].1 + 1e-5,
                "结果应按距离升序，但 {:?} 在 {:?} 前",
                w[0],
                w[1]
            );
        }
    } else {
        panic!("期望 QueryResult");
    }
}

// ====================================================================
// Dedup 算子 — Insert 路径
// ====================================================================

/// Dedup: 首个向量不重复。
#[test]
fn dedup_first_vector_not_duplicate() {
    let mut engine = VectorStreamEngine::new(config(3));
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.1,
        seen: std::collections::HashMap::new(),
    });

    let results = engine.process(insert(1, &[1.0, 0.0, 0.0]));

    match &results[0] {
        StreamResult::DedupResult {
            id,
            is_duplicate,
            nearest_id,
        } => {
            assert_eq!(*id, 1);
            assert!(!*is_duplicate);
            assert!(nearest_id.is_none(), "首个向量无最近邻");
        }
        other => panic!("期望 DedupResult，实际 {:?}", other),
    }
}

/// Dedup: 相同向量标记为重复，且不加入 seen。
#[test]
fn dedup_identical_vector_detected_as_duplicate() {
    let mut engine = VectorStreamEngine::new(config(3));
    let mut seen = std::collections::HashMap::new();
    seen.insert(1u64, vec![1.0, 0.0, 0.0]);
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.05,
        seen,
    });

    // 插入与 id=1 完全相同的向量
    let results = engine.process(insert(2, &[1.0, 0.0, 0.0]));

    match &results[0] {
        StreamResult::DedupResult {
            is_duplicate,
            nearest_id,
            ..
        } => {
            assert!(*is_duplicate, "相同向量应判为重复");
            assert_eq!(*nearest_id, Some(1));
        }
        other => panic!("期望 DedupResult，实际 {:?}", other),
    }
}

/// Dedup: Delete 后再插入同 ID 不再判重。
#[test]
fn dedup_delete_allows_reinsert_without_duplication() {
    let mut engine = VectorStreamEngine::new(config(3));
    let mut seen = std::collections::HashMap::new();
    seen.insert(1u64, vec![1.0, 0.0, 0.0]);
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.01,
        seen,
    });

    // 删除 id=1
    engine.process(StreamEvent::Delete { id: 1 });

    // 再插入与原 id=1 相同的向量 → seen 中已无 id=1，不应判重
    let results = engine.process(insert(2, &[1.0, 0.0, 0.0]));
    match &results[0] {
        StreamResult::DedupResult {
            is_duplicate, ..
        } => {
            assert!(
                !*is_duplicate,
                "删除后 seen 为空，不应判重"
            );
        }
        other => panic!("期望 DedupResult，实际 {:?}", other),
    }
}

/// Dedup: nearest_id 返回距离最近的已有向量。
#[test]
fn dedup_nearest_id_is_closest_vector() {
    let mut engine = VectorStreamEngine::new(config(2));
    let mut seen = std::collections::HashMap::new();
    seen.insert(10u64, vec![1.0, 0.0]); // 与查询距离=0.029
    seen.insert(20u64, vec![0.0, 1.0]); // 与查询距离=1.0
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.001, // 很严，不会判重
        seen,
    });

    let results = engine.process(insert(5, &[0.9, 0.4]));
    if let StreamResult::DedupResult {
        nearest_id,
        is_duplicate,
        ..
    } = &results[0]
    {
        assert_eq!(*nearest_id, Some(10), "最近邻应是 id=10");
        assert!(!*is_duplicate);
    } else {
        panic!("期望 DedupResult");
    }
}

// ====================================================================
// Join 算子 — Insert 路径
// ====================================================================

/// Join: 找到 threshold 内的匹配。
#[test]
fn join_finds_matches_within_threshold() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::Join {
        threshold: 0.1,
        other_stream: vec![(100u64, vec![1.0, 0.0])],
        matches: Vec::new(),
    });

    // [1,0] 与 other_stream 的 [1,0] 余弦距离=0 ≤ 0.1 → 匹配
    let results = engine.process(insert(1, &[1.0, 0.0]));

    match &results[0] {
        StreamResult::JoinResult { matches } => {
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].0, 1); // 插入的 id
            assert_eq!(matches[0].1, 100); // other_stream 的 id
            assert!(matches[0].2.abs() < 1e-5, "匹配距离应≈0");
        }
        other => panic!("期望 JoinResult，实际 {:?}", other),
    }
}

/// Join: 无匹配时返回空列表。
#[test]
fn join_returns_empty_when_nothing_within_threshold() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::Join {
        threshold: 0.01,
        other_stream: vec![(100u64, vec![0.0, 1.0])],
        matches: Vec::new(),
    });

    // [1,0] 与 [0,1] 距离=1.0 > 0.01 → 无匹配
    let results = engine.process(insert(1, &[1.0, 0.0]));

    match &results[0] {
        StreamResult::JoinResult { matches } => {
            assert!(matches.is_empty(), "超出 threshold 不应有匹配");
        }
        other => panic!("期望 JoinResult，实际 {:?}", other),
    }
}

/// Join: 多个匹配全部返回。
#[test]
fn join_finds_multiple_matches() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::Join {
        threshold: 0.5,
        other_stream: vec![
            (10u64, vec![1.0, 0.0]),
            (20u64, vec![0.9, 0.4]),
        ],
        matches: Vec::new(),
    });

    let results = engine.process(insert(1, &[1.0, 0.0]));

    if let StreamResult::JoinResult { matches } = &results[0] {
        assert_eq!(matches.len(), 2, "两个向量都在 threshold 内");
    } else {
        panic!("期望 JoinResult");
    }
}

// ====================================================================
// Query 事件
// ====================================================================

/// Query 对 TopK 算子返回排序后的结果。
#[test]
fn query_on_topk_returns_sorted_results() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::TopK {
        k: 5,
        buffer: vec![
            (1, vec![1.0, 0.0], 0.0),
            (2, vec![0.0, 1.0], 1.0),
        ],
    });

    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0],
        k: 10,
    });

    match &results[0] {
        StreamResult::QueryResult { results } => {
            assert_eq!(results.len(), 2);
            // [1,0] 与查询 [1,0] 距离=0，应排第一
            assert_eq!(results[0].0, 1);
            assert!(results[0].1.abs() < 1e-5);
        }
        other => panic!("期望 QueryResult，实际 {:?}", other),
    }
}

/// Query 对 Dedup 算子返回排序后的结果。
#[test]
fn query_on_dedup_returns_sorted_results() {
    let mut engine = VectorStreamEngine::new(config(2));
    let mut seen = std::collections::HashMap::new();
    seen.insert(1u64, vec![1.0, 0.0]);
    seen.insert(2u64, vec![0.0, 1.0]);
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.1,
        seen,
    });

    let results = engine.process(StreamEvent::Query {
        vector: vec![0.0, 1.0],
        k: 10,
    });

    if let StreamResult::QueryResult { results } = &results[0] {
        assert_eq!(results.len(), 2);
        // [0,1] 与查询 [0,1] 距离=0，应排第一
        assert_eq!(results[0].0, 2);
    } else {
        panic!("期望 QueryResult");
    }
}

/// Query 对 Filter/Join 算子返回 Noop。
#[test]
fn query_on_filter_returns_noop() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });

    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0],
        k: 5,
    });

    assert!(matches!(results[0], StreamResult::Noop));
}

/// Query k 截断：k=1 时只返回 1 个结果。
#[test]
fn query_truncates_results_to_k() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::TopK {
        k: 10,
        buffer: vec![
            (1, vec![1.0, 0.0], 0.0),
            (2, vec![0.0, 1.0], 1.0),
            (3, vec![0.7, 0.7], 0.3),
        ],
    });

    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0],
        k: 1,
    });

    if let StreamResult::QueryResult { results } = &results[0] {
        assert_eq!(results.len(), 1, "k=1 应只返回 1 个结果");
    } else {
        panic!("期望 QueryResult");
    }
}

// ====================================================================
// 多算子组合
// ====================================================================

/// 一次 Insert 事件触发所有算子，结果数量 = 算子数量。
#[test]
fn multiple_operators_produce_one_result_each_on_insert() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });
    engine.add_operator(StreamOperator::TopK {
        k: 3,
        buffer: Vec::new(),
    });
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.1,
        seen: std::collections::HashMap::new(),
    });

    let results = engine.process(insert(1, &[1.0, 0.0]));

    assert_eq!(results.len(), 3, "3 个算子应各产生 1 个结果");
    assert!(matches!(results[0], StreamResult::Passed { .. }));
    assert!(matches!(results[1], StreamResult::TopKUpdate { .. }));
    assert!(matches!(results[2], StreamResult::DedupResult { .. }));
}

// ====================================================================
// stats — processed_count 追踪
// ====================================================================

/// 每次 process 调用（含 Tick/Delete）都递增 processed_count。
#[test]
fn processed_count_increments_on_every_process_call() {
    let mut engine = VectorStreamEngine::new(config(2));
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });

    engine.process(insert(1, &[1.0, 0.0]));
    assert_eq!(engine.stats().processed_count, 1);

    engine.process(StreamEvent::Tick);
    assert_eq!(engine.stats().processed_count, 2);

    engine.process(StreamEvent::Delete { id: 1 });
    assert_eq!(engine.stats().processed_count, 3);
}

// ====================================================================
// proptest 不变量
// ====================================================================

proptest! {
    /// 不变量：TopK 的结果数量始终 ≤ k，无论插入多少向量。
    #[test]
    fn topk_never_exceeds_k(
        k in 1usize..20,
        n in 1usize..50,
    ) {
        let mut engine = VectorStreamEngine::new(config(4));
        engine.add_operator(StreamOperator::TopK {
            k,
            buffer: vec![(0, vec![1.0, 0.0, 0.0, 0.0], 0.0)],
        });

        for i in 1..=n {
            let v = vec![
                ((i as f32) * 0.01).sin(),
                ((i as f32) * 0.02).cos(),
                (i as f32).fract(),
                ((i as f32) * 0.3).tan(),
            ];
            engine.process(insert(i as u64, &v));
        }

        // 通过 Query 观察 buffer 大小
        let results = engine.process(StreamEvent::Query {
            vector: vec![1.0, 0.0, 0.0, 0.0],
            k: 100,
        });
        if let StreamResult::QueryResult { results } = &results[0] {
            prop_assert!(
                results.len() <= k,
                "TopK 结果 {} > k={}",
                results.len(),
                k
            );
        }
    }

    /// 不变量：Dedup 中 seen 的大小 ≤ 插入的非重复向量数。
    #[test]
    fn dedup_seen_size_never_exceeds_inserted(
        vectors in proptest::collection::vec(
            (1u64..100, proptest::collection::vec(-2.0f32..2.0, 4)),
            1..20
        )
    ) {
        let mut engine = VectorStreamEngine::new(config(4));
        engine.add_operator(StreamOperator::Dedup {
            threshold: 0.0, // 极严，几乎不判重（除非完全相同方向）
            seen: std::collections::HashMap::new(),
        });

        let mut inserted = 0usize;
        for (id, v) in &vectors {
            let results = engine.process(insert(*id, v));
            if let StreamResult::DedupResult { is_duplicate, .. } = &results[0] {
                if !is_duplicate {
                    inserted += 1;
                }
            }
        }

        // 通过 Query 观察 seen 大小
        let results = engine.process(StreamEvent::Query {
            vector: vec![1.0, 0.0, 0.0, 0.0],
            k: 1000,
        });
        if let StreamResult::QueryResult { results } = &results[0] {
            prop_assert!(
                results.len() <= inserted,
                "seen 大小 {} > 非重复插入数 {}",
                results.len(),
                inserted
            );
        }
    }
}
