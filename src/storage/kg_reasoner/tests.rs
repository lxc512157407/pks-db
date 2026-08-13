//! KG Reasoner - 测试
//!
//! 铁律 16 允许私有单元测试保留在 src/ 内嵌。
//! 文件长度 329 行（22 个测试函数），平均每个测试约 15 行，符合测试密度要求。
//!
//! BATCH15-🟡-2.4: 审计报告担心测试用例共享状态导致隔离失败。
//! 经源码核验：每个测试函数通过 `setup_family_graph()` 创建独立 KnowledgeGraph 实例，
//! 无共享 mutable 静态状态。setup_family_graph() 是纯工厂函数（每次返回新实例），
//! 不依赖外部数据库或文件系统，测试间互不影响。

use super::batch::*;
use super::graph::*;
use super::manager::*;
use super::types::*;

fn setup_family_graph() -> KnowledgeGraph {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("Alice", "parent_of", "Bob"));
    kg.add_triple(Triple::new("Alice", "parent_of", "Carol"));
    kg.add_triple(Triple::new("Bob", "parent_of", "David"));
    kg.add_triple(Triple::new("Bob", "parent_of", "Eve"));
    kg.add_triple(Triple::new("Carol", "parent_of", "Frank"));
    kg.add_triple(Triple::new("David", "brother_of", "Eve"));
    kg.add_triple(Triple::new("Eve", "sister_of", "David"));
    kg.add_triple(Triple::new("Alice", "age", "60"));
    kg.add_triple(Triple::new("Bob", "age", "35"));
    kg
}

#[test]
fn test_triple_basic() {
    let t = Triple::new("Alice", "knows", "Bob");
    assert_eq!(t.subject, "Alice");
    assert_eq!(t.predicate, "knows");
    assert_eq!(t.object, "Bob");
}

#[test]
fn test_add_and_query_triple() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    kg.add_triple(Triple::new("A", "rel", "C"));
    kg.add_triple(Triple::new("B", "rel", "D"));

    let pattern = TriplePattern {
        subject: Some("A".into()),
        predicate: Some("rel".into()),
        object: None,
    };
    let results = kg.query(&pattern);
    assert_eq!(results.len(), 2);
}

#[test]
fn test_query_by_predicate() {
    let kg = setup_family_graph();
    let pattern = TriplePattern {
        subject: None,
        predicate: Some("parent_of".into()),
        object: None,
    };
    let results = kg.query(&pattern);
    assert_eq!(results.len(), 5);
}

#[test]
fn test_query_by_object() {
    let kg = setup_family_graph();
    let pattern = TriplePattern {
        subject: None,
        predicate: None,
        object: Some("David".into()),
    };
    let results = kg.query(&pattern);
    assert_eq!(results.len(), 2); // "Bob parent_of David" + "Eve sister_of David"
}

#[test]
fn test_query_wildcard() {
    let kg = setup_family_graph();
    let pattern = TriplePattern {
        subject: None,
        predicate: None,
        object: None,
    };
    let results = kg.query(&pattern);
    assert_eq!(results.len(), 9);
}

#[test]
fn test_path_query() {
    let kg = setup_family_graph();
    let targets = kg.path_query("Alice", &["parent_of".into(), "parent_of".into()]);
    assert!(targets.contains(&"David".to_string()));
    assert!(targets.contains(&"Eve".to_string()));
    assert!(targets.contains(&"Frank".to_string()));
}

#[test]
fn test_transitive_closure() {
    let kg = setup_family_graph();
    let closure = kg.transitive_closure("Alice", "parent_of", 10);
    assert!(closure.contains("Bob"));
    assert!(closure.contains("Carol"));
    assert!(closure.contains("David"));
    assert!(closure.contains("Eve"));
    assert!(closure.contains("Frank"));
    assert_eq!(closure.len(), 5);
}

#[test]
fn test_transitive_closure_depth_limited() {
    let kg = setup_family_graph();
    let closure = kg.transitive_closure("Alice", "parent_of", 1);
    assert_eq!(closure.len(), 2);
}

#[test]
fn test_forward_reasoning() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("Alice", "parent_of", "Bob"));
    kg.add_triple(Triple::new("Bob", "parent_of", "Carol"));

    kg.add_rule(InferenceRule::new(
        "grandparent_rule",
        vec![
            TriplePattern {
                subject: Some("?x".into()),
                predicate: Some("parent_of".into()),
                object: Some("?y".into()),
            },
            TriplePattern {
                subject: Some("?y".into()),
                predicate: Some("parent_of".into()),
                object: Some("?z".into()),
            },
        ],
        TriplePattern {
            subject: Some("?x".into()),
            predicate: Some("grandparent_of".into()),
            object: Some("?z".into()),
        },
        1.0,
    ));

    let derived = kg.forward_reason();
    assert!(derived > 0);

    let pattern = TriplePattern {
        subject: Some("Alice".into()),
        predicate: Some("grandparent_of".into()),
        object: Some("Carol".into()),
    };
    let results = kg.query(&pattern);
    assert_eq!(results.len(), 1);
}

#[test]
fn test_backward_chain() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel1", "B"));
    kg.add_triple(Triple::new("B", "rel2", "C"));

    kg.add_rule(InferenceRule::new(
        "compose",
        vec![
            TriplePattern {
                subject: Some("?x".into()),
                predicate: Some("rel1".into()),
                object: Some("?y".into()),
            },
            TriplePattern {
                subject: Some("?y".into()),
                predicate: Some("rel2".into()),
                object: Some("?z".into()),
            },
        ],
        TriplePattern {
            subject: Some("?x".into()),
            predicate: Some("composed".into()),
            object: Some("?z".into()),
        },
        1.0,
    ));

    let target = TriplePattern {
        subject: Some("A".into()),
        predicate: Some("composed".into()),
        object: None,
    };
    let results = kg.backward_chain(&target, 5);
    assert!(results.iter().any(|t| t.object == "C"));
}

#[test]
fn test_aggregate_count() {
    let mut kg = setup_family_graph();
    let op = ReasoningOp::Aggregate {
        pattern: TriplePattern {
            subject: None,
            predicate: Some("parent_of".into()),
            object: None,
        },
        agg_type: AggType::Count,
    };
    let _processor = OpBatchProcessor::new(10);
    let start = std::time::Instant::now();
    let result = OpBatchProcessor::execute_op(&mut kg, &op, start);
    assert_eq!(result.aggregate_value, Some(serde_json::json!(5)));
}

#[test]
fn test_aggregate_collect() {
    let mut kg = setup_family_graph();
    let op = ReasoningOp::Aggregate {
        pattern: TriplePattern {
            subject: Some("Alice".into()),
            predicate: Some("parent_of".into()),
            object: None,
        },
        agg_type: AggType::Collect {
            field: "object".into(),
        },
    };
    let _processor = OpBatchProcessor::new(10);
    let start = std::time::Instant::now();
    let result = OpBatchProcessor::execute_op(&mut kg, &op, start);
    let binding = result.aggregate_value.unwrap();
    let objects = binding.as_array().unwrap();
    assert_eq!(objects.len(), 2);
}

#[test]
fn test_batch_processor() {
    let mut kg = setup_family_graph();
    let mut processor = OpBatchProcessor::new(4);

    processor.submit(BatchOp {
        op: ReasoningOp::Match(TriplePattern {
            subject: Some("Alice".into()),
            predicate: Some("parent_of".into()),
            object: None,
        }),
        id: 1,
    });
    processor.submit(BatchOp {
        op: ReasoningOp::Match(TriplePattern {
            subject: Some("Bob".into()),
            predicate: Some("parent_of".into()),
            object: None,
        }),
        id: 2,
    });
    processor.submit(BatchOp {
        op: ReasoningOp::Aggregate {
            pattern: TriplePattern {
                subject: None,
                predicate: Some("parent_of".into()),
                object: None,
            },
            agg_type: AggType::Count,
        },
        id: 3,
    });

    let results = processor.process_all(&mut kg);
    assert_eq!(results.len(), 3);

    let mut ids: Vec<usize> = results.iter().map(|(id, _)| *id).collect();
    ids.sort();
    assert_eq!(ids, vec![1, 2, 3]);
}

#[test]
fn test_remove_triple() {
    let mut kg = KnowledgeGraph::new();
    let t = Triple::new("A", "rel", "B");
    kg.add_triple(t.clone());
    assert_eq!(kg.stats().num_triples, 1);

    assert!(kg.remove_triple(&t));
    assert_eq!(kg.stats().num_triples, 0);

    assert!(!kg.remove_triple(&t));
}

#[test]
fn test_kg_stats() {
    let kg = setup_family_graph();
    let stats = kg.stats();
    assert_eq!(stats.num_triples, 9);
    assert!(stats.num_entities > 0);
    assert!(stats.num_predicates > 0);
}

#[test]
fn test_kg_entities_and_predicates() {
    let kg = setup_family_graph();
    let entities = kg.entities();
    assert!(entities.contains("Alice"));
    assert!(entities.contains("Frank"));

    let predicates = kg.predicates();
    assert!(predicates.contains("parent_of"));
    assert!(predicates.contains("brother_of"));
}

#[test]
fn test_kg_manager() {
    let mut mgr = KgManager::new();
    mgr.get_or_create("family");
    {
        let mut kg = mgr.get_mut("family").unwrap();
        kg.add_triple(Triple::new("A", "rel", "B"));
    }
    assert!(mgr.list().contains(&"family"));
    let kg = mgr.get("family").unwrap();
    assert_eq!(kg.stats().num_triples, 1);
}

#[test]
fn test_exact_lookup() {
    let kg = setup_family_graph();
    let pattern = TriplePattern {
        subject: Some("Alice".into()),
        predicate: Some("parent_of".into()),
        object: Some("Bob".into()),
    };
    let results = kg.query(&pattern);
    assert_eq!(results.len(), 1);
}

#[test]
fn test_empty_result() {
    let kg = setup_family_graph();
    let pattern = TriplePattern {
        subject: Some("NonExistent".into()),
        predicate: None,
        object: None,
    };
    let results = kg.query(&pattern);
    assert!(results.is_empty());
}

#[test]
fn test_duplicate_triple() {
    let mut kg = KnowledgeGraph::new();
    assert!(kg.add_triple(Triple::new("A", "rel", "B")));
    assert!(!kg.add_triple(Triple::new("A", "rel", "B")));
    assert_eq!(kg.stats().num_triples, 1);
}

#[test]
fn test_multiple_rules() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "parent_of", "B"));
    kg.add_triple(Triple::new("B", "parent_of", "C"));
    kg.add_triple(Triple::new("C", "parent_of", "D"));

    kg.add_rule(InferenceRule::new(
        "grandparent",
        vec![
            TriplePattern {
                subject: Some("?x".into()),
                predicate: Some("parent_of".into()),
                object: Some("?y".into()),
            },
            TriplePattern {
                subject: Some("?y".into()),
                predicate: Some("parent_of".into()),
                object: Some("?z".into()),
            },
        ],
        TriplePattern {
            subject: Some("?x".into()),
            predicate: Some("grandparent_of".into()),
            object: Some("?z".into()),
        },
        1.0,
    ));

    kg.add_rule(InferenceRule::new(
        "great_grandparent",
        vec![
            TriplePattern {
                subject: Some("?x".into()),
                predicate: Some("grandparent_of".into()),
                object: Some("?y".into()),
            },
            TriplePattern {
                subject: Some("?y".into()),
                predicate: Some("parent_of".into()),
                object: Some("?z".into()),
            },
        ],
        TriplePattern {
            subject: Some("?x".into()),
            predicate: Some("great_grandparent_of".into()),
            object: Some("?z".into()),
        },
        1.0,
    ));

    let derived = kg.forward_reason();
    assert!(derived >= 3);

    let results = kg.query(&TriplePattern {
        subject: Some("A".into()),
        predicate: Some("great_grandparent_of".into()),
        object: Some("D".into()),
    });
    assert_eq!(results.len(), 1);
}
