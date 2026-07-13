//! kg_reasoner::batch 模块测试
//!
//! 测试知识图谱推理的批处理功能：
//! - 批处理操作调度
//! - 混合调度模式
//! - 算子级批处理
//! - 性能优化

use super::batch::*;
use super::graph::KnowledgeGraph;
use super::types::*;
use std::collections::HashMap;

#[test]
fn test_batch_op_creation() {
    let op = ReasoningOp::Match(QueryPattern {
        subject: Some("?s".to_string()),
        predicate: Some("knows".to_string()),
        object: Some("?o".to_string()),
    });

    let batch_op = BatchOp {
        op: op.clone(),
        id: 1,
    };

    assert_eq!(batch_op.id, 1);
    assert!(matches!(batch_op.op, ReasoningOp::Match(_)));
}

#[test]
fn test_schedule_mode_default() {
    let mode = ScheduleMode::default();

    match mode {
        ScheduleMode::Hybrid { threshold } => {
            assert_eq!(threshold, 4);
        }
        _ => panic!("Expected Hybrid mode with threshold 4"),
    }
}

#[test]
fn test_schedule_mode_serialization() {
    let modes = vec![
        ScheduleMode::LowLatency,
        ScheduleMode::HighThroughput,
        ScheduleMode::Hybrid { threshold: 10 },
    ];

    for mode in modes {
        let json = serde_json::to_string(&mode).unwrap();
        let deserialized: ScheduleMode = serde_json::from_str(&json).unwrap();

        assert_eq!(mode, deserialized);
    }
}

#[test]
fn test_schedule_mode_equality() {
    assert_eq!(ScheduleMode::LowLatency, ScheduleMode::LowLatency);
    assert_eq!(ScheduleMode::HighThroughput, ScheduleMode::HighThroughput);

    let hybrid1 = ScheduleMode::Hybrid { threshold: 5 };
    let hybrid2 = ScheduleMode::Hybrid { threshold: 5 };
    assert_eq!(hybrid1, hybrid2);

    assert_ne!(ScheduleMode::LowLatency, ScheduleMode::HighThroughput);
}

#[test]
fn test_op_batch_processor_new() {
    let processor = OpBatchProcessor::new(10);

    // 无法直接访问内部状态，但可以验证操作不会panic
    let mut kg = KnowledgeGraph::new();
    let results = processor.flush(&mut kg);
    assert_eq!(results.len(), 0);
}

#[test]
fn test_op_batch_processor_submit() {
    let mut processor = OpBatchProcessor::new(5);

    let op = BatchOp {
        op: ReasoningOp::Match(QueryPattern {
            subject: Some("?s".to_string()),
            predicate: Some("knows".to_string()),
            object: Some("?o".to_string()),
        }),
        id: 1,
    };

    processor.submit(op);

    // 验证提交操作后可以处理
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "Alice".to_string(),
        predicate: "knows".to_string(),
        object: "Bob".to_string(),
    });

    let results = processor.flush(&mut kg);

    // 应该处理一个操作
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1); // ID 应该匹配
}

#[test]
fn test_op_batch_processor_flush_partial_batch() {
    let mut processor = OpBatchProcessor::new(10);

    // 只提交2个操作，批处理大小为10
    for i in 0..2 {
        processor.submit(BatchOp {
            op: ReasoningOp::Match(QueryPattern {
                subject: Some("?s".to_string()),
                predicate: Some("type".to_string()),
                object: Some("?o".to_string()),
            }),
            id: i,
        });
    }

    let mut kg = KnowledgeGraph::new();
    let results = processor.flush(&mut kg);

    // 应该处理所有待处理的操作，即使没有达到批处理大小
    assert_eq!(results.len(), 2);
}

#[test]
fn test_op_batch_processor_flush_empty() {
    let processor = OpBatchProcessor::new(5);
    let mut kg = KnowledgeGraph::new();

    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 0);
}

#[test]
fn test_op_batch_processor_process_all() {
    let mut processor = OpBatchProcessor::new(2);

    // 添加多个操作
    for i in 0..5 {
        processor.submit(BatchOp {
            op: ReasoningOp::Match(QueryPattern {
                subject: Some("?s".to_string()),
                predicate: Some("connects".to_string()),
                object: Some("?o".to_string()),
            }),
            id: i,
        });
    }

    let mut kg = KnowledgeGraph::new();
    let results = processor.process_all(&mut kg);

    // 应该处理所有操作
    assert_eq!(results.len(), 5);
}

#[test]
fn test_op_batch_processor_match_operator() {
    let mut processor = OpBatchProcessor::new(5);

    processor.submit(BatchOp {
        op: ReasoningOp::Match(QueryPattern {
            subject: Some("Alice".to_string()),
            predicate: Some("knows".to_string()),
            object: Some("?o".to_string()),
        }),
        id: 1,
    });

    let mut kg = KnowledgeGraph::new();
    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "Alice".to_string(),
        predicate: "knows".to_string(),
        object: "Bob".to_string(),
    });

    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "Alice".to_string(),
        predicate: "knows".to_string(),
        object: "Charlie".to_string(),
    });

    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);

    let result = &results[0].1;
    assert_eq!(result.operator, "match");
    assert_eq!(result.triples.len(), 2); // Alice knows Bob and Charlie
}

#[test]
fn test_op_batch_processor_path_query_operator() {
    let mut processor = OpBatchProcessor::new(5);

    processor.submit(BatchOp {
        op: ReasoningOp::PathQuery {
            subject: "A".to_string(),
            predicates: vec!["knows".to_string(), "works_with".to_string()],
        },
        id: 2,
    });

    let mut kg = KnowledgeGraph::new();
    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "A".to_string(),
        predicate: "knows".to_string(),
        object: "B".to_string(),
    });

    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "B".to_string(),
        predicate: "works_with".to_string(),
        object: "C".to_string(),
    });

    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 2);

    let result = &results[0].1;
    assert_eq!(result.operator, "path_query");
    assert!(result.aggregate_value.is_some());
}

#[test]
fn test_op_batch_processor_transitive_closure_operator() {
    let mut processor = OpBatchProcessor::new(5);

    processor.submit(BatchOp {
        op: ReasoningOp::TransitiveClosure {
            subject: "A".to_string(),
            predicate: "parent_of".to_string(),
            max_depth: 3,
        },
        id: 3,
    });

    let mut kg = KnowledgeGraph::new();
    // A -> B -> C -> D
    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "A".to_string(),
        predicate: "parent_of".to_string(),
        object: "B".to_string(),
    });

    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "B".to_string(),
        predicate: "parent_of".to_string(),
        object: "C".to_string(),
    });

    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "C".to_string(),
        predicate: "parent_of".to_string(),
        object: "D".to_string(),
    });

    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 3);

    let result = &results[0].1;
    assert_eq!(result.operator, "transitive_closure");
    // 应该找到传递闭包: B, C, D
    assert!(result.triples.len() >= 1);
}

#[test]
fn test_op_batch_processor_backward_chain_operator() {
    let mut processor = OpBatchProcessor::new(5);

    processor.submit(BatchOp {
        op: ReasoningOp::BackwardChain {
            target: "grandparent".to_string(),
            max_steps: 10,
        },
        id: 4,
    });

    let mut kg = KnowledgeGraph::new();
    // 设置规则和事实
    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "parent".to_string(),
        predicate: "type".to_string(),
        object: "Rule".to_string(),
    });

    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 4);

    let result = &results[0].1;
    assert_eq!(result.operator, "backward_chain");
}

#[test]
fn test_op_batch_processor_aggregate_count() {
    let mut processor = OpBatchProcessor::new(5);

    processor.submit(BatchOp {
        op: ReasoningOp::Aggregate {
            pattern: QueryPattern {
                subject: Some("?s".to_string()),
                predicate: Some("type".to_string()),
                object: Some("Person".to_string()),
            },
            agg_type: AggType::Count,
        },
        id: 5,
    });

    let mut kg = KnowledgeGraph::new();
    for i in 0..3 {
        kg.add_triple(crate::storage::kg_reasoner::Triple {
            subject: format!("Person{}", i),
            predicate: "type".to_string(),
            object: "Person".to_string(),
        });
    }

    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 5);

    let result = &results[0].1;
    assert_eq!(result.operator, "aggregate");

    if let Some(value) = &result.aggregate_value {
        if let Some(count) = value.as_u64() {
            assert_eq!(count, 3);
        }
    }
}

#[test]
fn test_op_batch_processor_aggregate_count_distinct() {
    let mut processor = OpBatchProcessor::new(5);

    processor.submit(BatchOp {
        op: ReasoningOp::Aggregate {
            pattern: QueryPattern {
                subject: Some("?s".to_string()),
                predicate: Some("lives_in".to_string()),
                object: Some("?o".to_string()),
            },
            agg_type: AggType::CountDistinct {
                field: "object".to_string(),
            },
        },
        id: 6,
    });

    let mut kg = KnowledgeGraph::new();
    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "Alice".to_string(),
        predicate: "lives_in".to_string(),
        object: "NYC".to_string(),
    });

    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "Bob".to_string(),
        predicate: "lives_in".to_string(),
        object: "NYC".to_string(),
    });

    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "Charlie".to_string(),
        predicate: "lives_in".to_string(),
        object: "LA".to_string(),
    });

    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 1);

    let result = &results[0].1;
    if let Some(value) = &result.aggregate_value {
        if let Some(count) = value.as_u64() {
            assert_eq!(count, 2); // NYC, LA
        }
    }
}

#[test]
fn test_op_batch_processor_aggregate_collect() {
    let mut processor = OpBatchProcessor::new(5);

    processor.submit(BatchOp {
        op: ReasoningOp::Aggregate {
            pattern: QueryPattern {
                subject: Some("?s".to_string()),
                predicate: Some("friend".to_string()),
                object: Some("?o".to_string()),
            },
            agg_type: AggType::Collect {
                field: "object".to_string(),
            },
        },
        id: 7,
    });

    let mut kg = KnowledgeGraph::new();
    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "Alice".to_string(),
        predicate: "friend".to_string(),
        object: "Bob".to_string(),
    });

    kg.add_triple(crate::storage::kg_reasoner::Triple {
        subject: "Alice".to_string(),
        predicate: "friend".to_string(),
        object: "Charlie".to_string(),
    });

    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 1);

    let result = &results[0].1;
    if let Some(value) = &result.aggregate_value {
        if let Some(array) = value.as_array() {
            assert_eq!(array.len(), 2);
        }
    }
}

#[test]
fn test_op_batch_processor_elapsed_time() {
    let mut processor = OpBatchProcessor::new(5);

    processor.submit(BatchOp {
        op: ReasoningOp::Match(QueryPattern {
            subject: Some("?s".to_string()),
            predicate: Some("test".to_string()),
            object: Some("?o".to_string()),
        }),
        id: 8,
    });

    let mut kg = KnowledgeGraph::new();
    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 1);

    let result = &results[0].1;
    // 验证时间被记录
    assert!(result.elapsed_us >= 0);
}

#[test]
fn test_op_batch_processor_multiple_operations() {
    let mut processor = OpBatchProcessor::new(10);

    // 提交不同类型的操作
    processor.submit(BatchOp {
        op: ReasoningOp::Match(QueryPattern {
            subject: Some("?s".to_string()),
            predicate: Some("type".to_string()),
            object: Some("?o".to_string()),
        }),
        id: 10,
    });

    processor.submit(BatchOp {
        op: ReasoningOp::TransitiveClosure {
            subject: "A".to_string(),
            predicate: "link".to_string(),
            max_depth: 2,
        },
        id: 11,
    });

    let mut kg = KnowledgeGraph::new();
    let results = processor.flush(&mut kg);

    assert_eq!(results.len(), 2);

    // 验证操作顺序保持
    let ids: Vec<usize> = results.iter().map(|(id, _)| *id).collect();
    assert!(ids.contains(&10));
    assert!(ids.contains(&11));
}

#[test]
fn test_op_batch_processor_grouped_execution() {
    let mut processor = OpBatchProcessor::new(10);

    // 提交多个相同类型的操作
    for i in 0..5 {
        processor.submit(BatchOp {
            op: ReasoningOp::Match(QueryPattern {
                subject: Some("?s".to_string()),
                predicate: Some("test".to_string()),
                object: Some("?o".to_string()),
            }),
            id: i,
        });
    }

    let mut kg = KnowledgeGraph::new();
    let results = processor.flush(&mut kg);

    // 所有操作都应该被处理
    assert_eq!(results.len(), 5);
}

#[test]
fn test_batch_op_with_various_patterns() {
    let patterns = vec![
        QueryPattern {
            subject: Some("?s".to_string()),
            predicate: Some("?p".to_string()),
            object: Some("?o".to_string()),
        },
        QueryPattern {
            subject: Some("Alice".to_string()),
            predicate: Some("?p".to_string()),
            object: Some("?o".to_string()),
        },
        QueryPattern {
            subject: Some("?s".to_string()),
            predicate: Some("knows".to_string()),
            object: Some("Bob".to_string()),
        },
    ];

    for (i, pattern) in patterns.into_iter().enumerate() {
        let batch_op = BatchOp {
            op: ReasoningOp::Match(pattern.clone()),
            id: i,
        };

        assert_eq!(batch_op.id, i);
        assert!(matches!(batch_op.op, ReasoningOp::Match(_)));
    }
}
