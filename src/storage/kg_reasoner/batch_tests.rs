//! kg_reasoner::batch execute_op 算子臂单元测试（铁律 16：pub(crate) src/ 内嵌）。
//!
//! 覆盖 execute_op 的 5 个 ReasoningOp 臂（Match/PathQuery/TransitiveClosure/BackwardChain/
//! Aggregate）含 Aggregate 的 3 个子类型（Count/CountDistinct/Collect）。
//! execute_op 是 pub(crate)，tests/ 不可达。mod tests 挂在 batch.rs（super=batch）。

use super::{BatchOp, OpBatchProcessor};
use crate::storage::kg_reasoner::graph::KnowledgeGraph;
use crate::storage::kg_reasoner::types::*;

/// 构造 a knows b, b knows c 的图谱。
fn kg_chain() -> KnowledgeGraph {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "knows", "b"));
    kg.add_triple(Triple::new("b", "knows", "c"));
    kg
}

fn now() -> std::time::Instant {
    std::time::Instant::now()
}

// ===== Match =====

#[test]
fn execute_op_match_returns_matching_triples() {
    let mut kg = kg_chain();
    let pattern = TriplePattern {
        subject: Some("a".into()),
        predicate: Some("knows".into()),
        object: None,
    };

    let result = OpBatchProcessor::execute_op(&mut kg, &ReasoningOp::Match(pattern), now());

    assert_eq!(result.operator, "match");
    assert!(!result.triples.is_empty(), "a knows ? 应匹配三元组");
}

// ===== PathQuery =====

#[test]
fn execute_op_path_query_returns_terminal_targets() {
    let mut kg = kg_chain();
    let op = ReasoningOp::PathQuery {
        subject: "a".into(),
        predicates: vec!["knows".into(), "knows".into()],
    };

    let result = OpBatchProcessor::execute_op(&mut kg, &op, now());

    assert_eq!(result.operator, "path_query");
    assert_eq!(
        result.aggregate_value.as_ref().and_then(|v| v.as_u64()),
        Some(1),
        "a knows b knows c → 1 个终点 c"
    );
}

// ===== TransitiveClosure =====

#[test]
fn execute_op_transitive_closure_returns_reachable() {
    let mut kg = kg_chain();
    let op = ReasoningOp::TransitiveClosure {
        subject: "a".into(),
        predicate: "knows".into(),
        max_depth: 5,
    };

    let result = OpBatchProcessor::execute_op(&mut kg, &op, now());

    assert_eq!(result.operator, "transitive_closure");
    let count = result.aggregate_value.as_ref().and_then(|v| v.as_u64());
    assert!(
        count.map_or(false, |n| n >= 1),
        "传递闭包应至少含 1 个可达节点，实际: {:?}",
        count
    );
}

// ===== BackwardChain =====

#[test]
fn execute_op_backward_chain_returns_result() {
    let mut kg = kg_chain();
    let target = TriplePattern {
        subject: None,
        predicate: Some("knows".into()),
        object: Some("c".into()),
    };
    let op = ReasoningOp::BackwardChain {
        target,
        max_steps: 3,
    };

    let result = OpBatchProcessor::execute_op(&mut kg, &op, now());

    assert_eq!(result.operator, "backward_chain");
    assert!(result.aggregate_value.is_some(), "应返回 aggregate_value");
}

// ===== Aggregate =====

#[test]
fn execute_op_aggregate_count() {
    let mut kg = kg_chain();
    let pattern = TriplePattern {
        subject: None,
        predicate: Some("knows".into()),
        object: None,
    };
    let op = ReasoningOp::Aggregate {
        pattern,
        agg_type: AggType::Count,
    };

    let result = OpBatchProcessor::execute_op(&mut kg, &op, now());

    assert_eq!(result.operator, "aggregate");
    assert_eq!(
        result.aggregate_value.as_ref().and_then(|v| v.as_u64()),
        Some(2),
        "knows 谓词有 2 条三元组"
    );
}

#[test]
fn execute_op_aggregate_count_distinct_by_object() {
    let mut kg = kg_chain();
    let pattern = TriplePattern {
        subject: None,
        predicate: Some("knows".into()),
        object: None,
    };
    let op = ReasoningOp::Aggregate {
        pattern,
        agg_type: AggType::CountDistinct {
            field: "object".into(),
        },
    };

    let result = OpBatchProcessor::execute_op(&mut kg, &op, now());

    assert_eq!(
        result.aggregate_value.as_ref().and_then(|v| v.as_u64()),
        Some(2),
        "object 去重：b、c → 2"
    );
}

#[test]
fn execute_op_aggregate_collect_objects() {
    let mut kg = kg_chain();
    let pattern = TriplePattern {
        subject: None,
        predicate: Some("knows".into()),
        object: None,
    };
    let op = ReasoningOp::Aggregate {
        pattern,
        agg_type: AggType::Collect {
            field: "object".into(),
        },
    };

    let result = OpBatchProcessor::execute_op(&mut kg, &op, now());

    let collected = result
        .aggregate_value
        .as_ref()
        .and_then(|v| v.as_array())
        .expect("Collect 应返回数组");
    assert_eq!(collected.len(), 2, "应收集 2 个 object 值");
}

// ===== process_all 串联多算子 =====

#[test]
fn process_all_handles_mixed_ops() {
    let mut kg = kg_chain();
    let mut proc = OpBatchProcessor::new(4);
    proc.submit(BatchOp {
        op: ReasoningOp::Match(TriplePattern {
            subject: Some("a".into()),
            predicate: Some("knows".into()),
            object: None,
        }),
        id: 1,
    });
    proc.submit(BatchOp {
        op: ReasoningOp::Aggregate {
            pattern: TriplePattern {
                subject: None,
                predicate: Some("knows".into()),
                object: None,
            },
            agg_type: AggType::Count,
        },
        id: 2,
    });

    let results = proc.process_all(&mut kg);

    assert_eq!(results.len(), 2, "应处理 2 个 op");
    let ids: Vec<usize> = results.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&1) && ids.contains(&2), "结果应含两个 id");
}
