//! vector::vector_stream 覆盖率驱动集成测试
//!
//! 对标源文件：src/storage/vector/vector_stream.rs
//!
//! 覆盖 VectorStreamEngine 全部分支：
//! - process: Insert / Delete / Query / Tick
//! - process_insert: Filter(Passed/Filtered) / TopK(空buffer/累积截断) / Dedup / Join(match/nomatch)
//! - process_query: TopK / Dedup / 其他→Noop
//! - stats

use pks_db::storage::vector::{
    DistanceMetric, StreamEvent, StreamOperator, StreamResult, VectorStreamConfig,
    VectorStreamEngine,
};
use std::collections::HashMap;

/// 构造 dim=2 的最小测试配置（Cosine 度量）。
fn cfg() -> VectorStreamConfig {
    VectorStreamConfig {
        metric: DistanceMetric::Cosine,
        dim: 2,
        default_threshold: 0.5,
        default_k: 2,
    }
}

// ====================================================================
// Filter 算子（process_insert → Filter 分支）
// ====================================================================

/// 距离 <= threshold → Passed。
#[test]
fn filter_close_vector_passes() {
    // Arrange — reference=[1,0]，threshold=0.5
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });

    // Act — [1,0] 与 reference 相同，Cosine 距离=0 <= 0.5
    let results = engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });

    // Assert
    assert_eq!(results.len(), 1);
    match &results[0] {
        StreamResult::Passed { id, dist } => {
            assert_eq!(*id, 1);
            assert!(dist.abs() < 1e-6, "相同向量距离应≈0，实际 {dist}");
        }
        other => panic!("期望 Passed，实际 {other:?}"),
    }
}

/// 距离 > threshold → Filtered。
#[test]
fn filter_distant_vector_filtered_out() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });

    // Act — [0,1] 与 [1,0] 正交，Cosine 距离=1.0 > 0.5
    let results = engine.process(StreamEvent::Insert {
        id: 2,
        vector: vec![0.0, 1.0],
    });

    // Assert
    match &results[0] {
        StreamResult::Filtered { id, dist } => {
            assert_eq!(*id, 2);
            assert!((dist - 1.0).abs() < 1e-5, "正交向量距离应≈1.0，实际 {dist}");
        }
        other => panic!("期望 Filtered，实际 {other:?}"),
    }
}

// ====================================================================
// TopK 算子（process_insert → TopK + process_query → TopK）
// ====================================================================

/// TopK 首次 insert（buffer 空）用自身做参考，dist=0。
#[test]
fn topk_first_insert_uses_self_reference() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::TopK {
        k: 3,
        buffer: Vec::new(),
    });

    // Act
    let results = engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });

    // Assert — buffer 空时 ref=自身，dist=0
    match &results[0] {
        StreamResult::TopKUpdate { top_k } => {
            assert_eq!(top_k.len(), 1);
            assert_eq!(top_k[0].0, 1);
            assert!(top_k[0].1.abs() < 1e-6, "自身距离应≈0");
        }
        other => panic!("期望 TopKUpdate，实际 {other:?}"),
    }
}

/// TopK 维护最近 K 个：超出 K 的最远项被截断。
#[test]
fn topk_truncates_to_k_nearest() {
    // Arrange — k=2
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::TopK {
        k: 2,
        buffer: Vec::new(),
    });

    // Act — insert 3 个；id=2 [0,1] 距离参考最远，应被淘汰
    engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });
    engine.process(StreamEvent::Insert {
        id: 2,
        vector: vec![0.0, 1.0],
    });
    let results = engine.process(StreamEvent::Insert {
        id: 3,
        vector: vec![0.9, 0.1],
    });

    // Assert — buffer 只保留 2 个最近邻
    match &results[0] {
        StreamResult::TopKUpdate { top_k } => {
            assert_eq!(top_k.len(), 2, "k=2 应截断为 2 项");
            let ids: Vec<_> = top_k.iter().map(|(id, _)| *id).collect();
            assert!(ids.contains(&1), "id=1 应保留");
            assert!(ids.contains(&3), "id=3 应保留");
            assert!(!ids.contains(&2), "id=2（最远）应被淘汰");
        }
        other => panic!("期望 TopKUpdate，实际 {other:?}"),
    }
}

/// TopK 算子的 Query 事件返回最近邻。
#[test]
fn topk_query_returns_nearest() {
    // Arrange — 先 insert 2 个向量
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::TopK {
        k: 5,
        buffer: Vec::new(),
    });
    engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });
    engine.process(StreamEvent::Insert {
        id: 2,
        vector: vec![0.0, 1.0],
    });

    // Act — 查询 [1,0] 的 k=1 最近邻
    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0],
        k: 1,
    });

    // Assert
    match &results[0] {
        StreamResult::QueryResult { results } => {
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].0, 1, "最近邻应为 id=1");
        }
        other => panic!("期望 QueryResult，实际 {other:?}"),
    }
}

// ====================================================================
// Dedup 算子（process_insert → Dedup + Delete + process_query）
// ====================================================================

/// Dedup 首次 insert：非重复，加入 seen。
#[test]
fn dedup_first_vector_not_duplicate() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.1,
        seen: HashMap::new(),
    });

    // Act
    let results = engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });

    // Assert
    match &results[0] {
        StreamResult::DedupResult {
            id,
            is_duplicate,
            nearest_id,
        } => {
            assert_eq!(*id, 1);
            assert!(!is_duplicate, "首次 insert 不应是重复");
            assert!(nearest_id.is_none(), "seen 为空时无最近邻");
        }
        other => panic!("期望 DedupResult，实际 {other:?}"),
    }
}

/// Dedup 重复检测：相同向量标记为重复，不加入 seen。
#[test]
fn dedup_duplicate_detected_and_not_inserted() {
    // Arrange — 先 insert id=1
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.1,
        seen: HashMap::new(),
    });
    engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });

    // Act — insert 相同向量 id=2
    let results = engine.process(StreamEvent::Insert {
        id: 2,
        vector: vec![1.0, 0.0],
    });

    // Assert
    match &results[0] {
        StreamResult::DedupResult {
            id,
            is_duplicate,
            nearest_id,
        } => {
            assert_eq!(*id, 2);
            assert!(is_duplicate, "相同向量应标记为重复");
            assert_eq!(*nearest_id, Some(1), "最近邻应为 id=1");
        }
        other => panic!("期望 DedupResult，实际 {other:?}"),
    }
}

/// Dedup Delete 事件移除 seen 中的向量。
#[test]
fn dedup_delete_removes_from_seen() {
    // Arrange — insert 后 seen 有 id=1
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.1,
        seen: HashMap::new(),
    });
    engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });

    // Act — 删除 id=1
    let results = engine.process(StreamEvent::Delete { id: 1 });

    // Assert — Delete 返回 Noop
    assert!(matches!(results[0], StreamResult::Noop));

    // 再 insert 相同向量应不再判重（seen 中已无 id=1）
    let results2 = engine.process(StreamEvent::Insert {
        id: 2,
        vector: vec![1.0, 0.0],
    });
    match &results2[0] {
        StreamResult::DedupResult { is_duplicate, .. } => {
            assert!(!is_duplicate, "Delete 后再 insert 不应判重");
        }
        other => panic!("期望 DedupResult，实际 {other:?}"),
    }
}

/// Dedup 算子的 Query 返回最近邻。
#[test]
fn dedup_query_returns_nearest() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Dedup {
        threshold: 0.9,
        seen: HashMap::new(),
    });
    engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });
    engine.process(StreamEvent::Insert {
        id: 3,
        vector: vec![0.0, 1.0],
    });

    // Act
    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0],
        k: 2,
    });

    // Assert
    match &results[0] {
        StreamResult::QueryResult { results } => {
            assert_eq!(results.len(), 2);
            assert_eq!(results[0].0, 1, "[1,0] 最近邻应为 id=1");
        }
        other => panic!("期望 QueryResult，实际 {other:?}"),
    }
}

// ====================================================================
// Join 算子（process_insert → Join 分支）
// ====================================================================

/// Join：距离 <= threshold 的匹配被收集。
#[test]
fn join_collects_matching_pairs() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Join {
        threshold: 0.5,
        other_stream: vec![(100, vec![1.0, 0.0]), (200, vec![0.0, 1.0])],
        matches: Vec::new(),
    });

    // Act — insert [1,0] 与 other[0]=[1,0] 距离=0 <= 0.5（match）
    let results = engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });

    // Assert
    match &results[0] {
        StreamResult::JoinResult { matches } => {
            assert_eq!(matches.len(), 1, "只有 id=100 匹配（id=200 正交太远）");
            assert_eq!(matches[0].0, 1);
            assert_eq!(matches[0].1, 100);
            assert!(matches[0].2.abs() < 1e-6, "距离应≈0");
        }
        other => panic!("期望 JoinResult，实际 {other:?}"),
    }
}

/// Join：所有向量都太远时无匹配。
#[test]
fn join_no_match_when_too_far() {
    // Arrange — threshold 很严格，other_stream 正交
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Join {
        threshold: 0.1,
        other_stream: vec![(100, vec![0.0, 1.0])],
        matches: Vec::new(),
    });

    // Act — [1,0] 与 [0,1] 正交，距离=1.0 > 0.1
    let results = engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });

    // Assert
    match &results[0] {
        StreamResult::JoinResult { matches } => {
            assert!(matches.is_empty(), "正交向量不应匹配");
        }
        other => panic!("期望 JoinResult，实际 {other:?}"),
    }
}

// ====================================================================
// 事件分支（Delete/Tick/Query-Noop）
// ====================================================================

/// Tick 事件返回 Noop。
#[test]
fn tick_event_returns_noop() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });

    // Act
    let results = engine.process(StreamEvent::Tick);

    // Assert
    assert!(matches!(results[0], StreamResult::Noop));
}

/// Delete 对非 Dedup 算子返回 Noop。
#[test]
fn delete_on_filter_returns_noop() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });

    // Act
    let results = engine.process(StreamEvent::Delete { id: 1 });

    // Assert — Filter 算子不处理 Delete
    assert!(matches!(results[0], StreamResult::Noop));
}

/// Query 对 Filter 算子返回 Noop（process_query 的 fallback 分支）。
#[test]
fn query_on_filter_returns_noop() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });

    // Act
    let results = engine.process(StreamEvent::Query {
        vector: vec![1.0, 0.0],
        k: 1,
    });

    // Assert — Filter 不支持 query，走 _ => Noop
    assert!(
        matches!(results[0], StreamResult::Noop),
        "Filter query 应返回 Noop"
    );
}

// ====================================================================
// stats + 多算子组合
// ====================================================================

/// stats 反映算子数和已处理事件数。
#[test]
fn stats_reports_operator_and_processed_counts() {
    // Arrange
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });

    // Act — 处理 2 个事件
    engine.process(StreamEvent::Tick);
    engine.process(StreamEvent::Tick);
    let s = engine.stats();

    // Assert
    assert_eq!(s.operator_count, 1);
    assert_eq!(s.processed_count, 2);
}

/// 多算子组合：每个算子各产生一个结果。
#[test]
fn multiple_operators_each_produce_result() {
    // Arrange — Filter + TopK 两个算子
    let mut engine = VectorStreamEngine::new(cfg());
    engine.add_operator(StreamOperator::Filter {
        threshold: 0.5,
        reference: vec![1.0, 0.0],
    });
    engine.add_operator(StreamOperator::TopK {
        k: 3,
        buffer: Vec::new(),
    });

    // Act
    let results = engine.process(StreamEvent::Insert {
        id: 1,
        vector: vec![1.0, 0.0],
    });

    // Assert — 2 个算子应产生 2 个结果
    assert_eq!(results.len(), 2, "2 个算子应各产生 1 个结果");
}
