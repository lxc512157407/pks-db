//! kg_reasoner/reasoning.rs 覆盖率测试 — 知识图谱推理方法
//!
//! 对标 src/storage/kg_reasoner/reasoning.rs：
//! - add_rule：添加推理规则 + 统计更新
//! - forward_reason：前向推理（应用所有规则）
//! - apply_rule：应用单条规则（私有，通过 forward_reason 间接覆盖）
//! - bind_pattern：用绑定值实例化模式（私有，通过 apply_rule 间接覆盖）
//! - instantiate_conclusion：实例化结论（私有，通过 apply_rule 间接覆盖）
//! - path_query：沿谓词链路径推理查询
//! - transitive_closure：传递闭包推理
//! - backward_chain：反向链推理（目标驱动）
//! - conclusion_matches_target：检查结论是否匹配目标（私有，通过 backward_chain 间接覆盖）
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA 模式 + 精确断言）。

use crate::storage::kg_reasoner::{InferenceRule, KnowledgeGraph, Triple, TriplePattern};
use std::collections::HashSet;

// ═══════════════════════════════════════════════════════════════
// 基础：add_rule 方法测试
// ═══════════════════════════════════════════════════════════════

/// 添加单条规则，验证 stats.num_rules 正确更新。
#[test]
fn add_rule_single_updates_stats() {
    let mut kg = KnowledgeGraph::new();
    assert_eq!(kg.stats().num_rules, 0, "初始应为 0 条规则");

    let rule = InferenceRule::new(
        "test_rule",
        vec![],
        TriplePattern {
            subject: None,
            predicate: None,
            object: None,
        },
        1.0,
    );
    kg.add_rule(rule);
    assert_eq!(kg.stats().num_rules, 1, "添加后应为 1 条规则");
}

/// 添加多条规则，验证顺序累加正确。
#[test]
fn add_rule_multiple_accumulates() {
    let mut kg = KnowledgeGraph::new();
    assert_eq!(kg.stats().num_rules, 0);

    for i in 0..5 {
        let rule = InferenceRule::new(
            &format!("rule_{}", i),
            vec![],
            TriplePattern {
                subject: None,
                predicate: None,
                object: None,
            },
            1.0,
        );
        kg.add_rule(rule);
        assert_eq!(
            kg.stats().num_rules,
            i + 1,
            "第 {} 次添加后应为 {} 条",
            i,
            i + 1
        );
    }
}

/// 禁用的规则在推理中被跳过（通过 forward_reason 触发）。
#[test]
fn add_rule_disabled_skipped_in_reasoning() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "is", "b"));

    let mut rule = InferenceRule::new(
        "disabled_rule",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("is".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("derived".into()),
            object: Some("?o".into()),
        },
        1.0,
    );
    rule.enabled = false; // 显式禁用
    kg.add_rule(rule);

    let derived = kg.forward_reason();
    assert_eq!(derived, 0, "禁用规则不应产生新三元组");
}

// ═══════════════════════════════════════════════════════════════
// forward_reason 前向推理
// ═══════════════════════════════════════════════════════════════

/// 空规则列表，前向推理不产生任何新三元组。
#[test]
fn forward_reason_empty_rules_no_changes() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "link", "b"));

    let derived = kg.forward_reason();
    assert_eq!(derived, 0, "无规则时应产生 0 新三元组");
    assert_eq!(kg.stats().num_derived, 0, "derived 计数应为 0");
}

/// 单条简单规则：单前提 + 变量绑定。
///   前提: ?s parent ?o  →  结论: ?o child ?s
#[test]
fn forward_reason_single_rule_simple_binding() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "parent", "bob"));

    let rule = InferenceRule::new(
        "parent_to_child",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("parent".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("child".into()),
            object: Some("?s".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let derived = kg.forward_reason();
    assert_eq!(derived, 1, "应产生 1 条新三元组");
    assert_eq!(kg.stats().num_derived, 1);

    let results = kg.query(&TriplePattern {
        subject: Some("bob".into()),
        predicate: Some("child".into()),
        object: Some("alice".into()),
    });
    assert_eq!(results.len(), 1, "应能查询到 bob child alice");
}

/// 规则前提为空列表 → apply_rule 返回空（不产生任何推导）。
#[test]
fn forward_reason_rule_with_empty_premises_no_derivation() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("x", "type", "data"));

    let rule = InferenceRule::new(
        "empty_premises",
        vec![], // 空前提
        TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("derived".into()),
            object: Some("?o".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let derived = kg.forward_reason();
    assert_eq!(derived, 0, "空前提规则不应产生推导");
}

/// 无匹配前提的模式 → first_matches 为空 → apply_rule 直接返回空。
#[test]
fn forward_reason_no_matching_premise_no_derivation() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "type", "x"));

    let rule = InferenceRule::new(
        "unmatched_rule",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("unknown_pred".into()), // 图中无此谓词
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("test".into()),
            object: Some("?o".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let derived = kg.forward_reason();
    assert_eq!(derived, 0, "无匹配前提时应无推导");
}

/// 多前提规则：两前提需同时匹配。
///   前提1: ?s worksAt ?o  前提2: ?o locatedIn ?c  →  结论: ?s livesIn ?c
#[test]
fn forward_reason_multi_premise_chain() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "worksAt", "acme"));
    kg.add_triple(Triple::new("acme", "locatedIn", "nyc"));

    let rule = InferenceRule::new(
        "work_location",
        vec![
            TriplePattern {
                subject: Some("?s".into()),
                predicate: Some("worksAt".into()),
                object: Some("?o".into()),
            },
            TriplePattern {
                subject: Some("?o".into()),
                predicate: Some("locatedIn".into()),
                object: Some("?c".into()),
            },
        ],
        TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("livesIn".into()),
            object: Some("?c".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let derived = kg.forward_reason();
    assert_eq!(derived, 1, "多前提链应产生 1 条推导");

    let results = kg.query(&TriplePattern {
        subject: Some("alice".into()),
        predicate: Some("livesIn".into()),
        object: Some("nyc".into()),
    });
    assert_eq!(results.len(), 1, "应能查询到 alice livesIn nyc");
}

/// 多前提但中间某步无匹配 → all_bindings 为空 → 提前返回。
#[test]
fn forward_reason_multi_premise_no_match_in_middle() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "worksAt", "acme"));
    // 缺少 acme locatedIn xxx

    let rule = InferenceRule::new(
        "broken_chain",
        vec![
            TriplePattern {
                subject: Some("?s".into()),
                predicate: Some("worksAt".into()),
                object: Some("?o".into()),
            },
            TriplePattern {
                subject: Some("?o".into()),
                predicate: Some("locatedIn".into()),
                object: Some("?c".into()),
            },
        ],
        TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("livesIn".into()),
            object: Some("?c".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let derived = kg.forward_reason();
    assert_eq!(derived, 0, "中间无匹配时应无推导");
}

/// 推导三元组已存在于 triples 中 → 不重复添加。
#[test]
fn forward_reason_derived_already_exists_skipped() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "parent", "bob"));
    kg.add_triple(Triple::new("bob", "child", "alice")); // 结论已存在

    let rule = InferenceRule::new(
        "parent_to_child",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("parent".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("child".into()),
            object: Some("?s".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let derived = kg.forward_reason();
    assert_eq!(derived, 0, "结论已存在时应不重复添加");
}

/// 多轮推导：第一次推导产生的三元组在第二轮触发新的推导。
///   规则1: parent → child  规则2: child → descendant
#[test]
fn forward_reason_multi_step_derivation() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("grandma", "parent", "mom"));

    let rule1 = InferenceRule::new(
        "parent_to_child",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("parent".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("child".into()),
            object: Some("?s".into()),
        },
        1.0,
    );

    let rule2 = InferenceRule::new(
        "child_to_descendant",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("child".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("descendant".into()),
            object: Some("?s".into()),
        },
        1.0,
    );

    kg.add_rule(rule1);
    kg.add_rule(rule2);

    // 第一轮: grandma parent mom → mom child grandma
    // 第二轮: mom child grandma → grandma descendant mom
    let derived = kg.forward_reason();
    // DEFAULT_FORWARD_REASON_MAX_ITERATIONS = 10，足够迭代
    assert_eq!(derived, 2, "两轮迭代应产生 2 条推导");
    assert_eq!(kg.stats().num_derived, 2);
}

// ═══════════════════════════════════════════════════════════════
// path_query 路径推理
// ═══════════════════════════════════════════════════════════════

/// 空谓词链 → 直接返回 [start]（前提：start 已注册到图中）。
///
/// 注：path_query 的存在性检查（entity_to_vid）在空谓词短路之前，
/// 未注册的 start 会返回空。必须先 add_triple 注册 start，
/// 与所有兄弟 path_query 测试一致（path_query_single_step 等）。
#[test]
fn path_query_empty_predicates_returns_start() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "knows", "bob"));

    let result = kg.path_query("alice", &[]);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0], "alice");
}

/// 单步路径：a → b 通过谓词 link。
#[test]
fn path_query_single_step() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "link", "b"));

    let result = kg.path_query("a", &["link".into()]);
    assert_eq!(result.len(), 1);
    assert!(result.contains(&"b".into()));
}

/// 两步路径链：a link b, b next c → 路径 a→b→c 返回 [c]。
#[test]
fn path_query_two_step_chain() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "link", "b"));
    kg.add_triple(Triple::new("b", "next", "c"));

    let result = kg.path_query("a", &["link".into(), "next".into()]);
    assert_eq!(result.len(), 1);
    assert!(result.contains(&"c".into()));
}

/// 路径中间断链 → 返回空集合。
#[test]
fn path_query_broken_chain_returns_empty() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "link", "b"));
    // 缺少 b next c

    let result = kg.path_query("a", &["link".into(), "next".into()]);
    assert!(result.is_empty(), "断链应返回空");
}

/// 单步多分支：a link b, a link c → 返回 [b, c]。
#[test]
fn path_query_single_step_multiple_branches() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "link", "b"));
    kg.add_triple(Triple::new("a", "link", "c"));

    let result = kg.path_query("a", &["link".into()]);
    assert_eq!(result.len(), 2);
    let set: HashSet<String> = result.into_iter().collect();
    assert!(set.contains("b"));
    assert!(set.contains("c"));
}

/// 三步长路径：a→b→c→d。
#[test]
fn path_query_three_step_chain() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "step", "b"));
    kg.add_triple(Triple::new("b", "step", "c"));
    kg.add_triple(Triple::new("c", "step", "d"));

    let result = kg.path_query("a", &["step".into(), "step".into(), "step".into()]);
    assert_eq!(result.len(), 1);
    assert!(result.contains(&"d".into()));
}

/// 起始节点不存在 → 第一遍查询为空 → 返回空。
#[test]
fn path_query_start_node_not_exists_returns_empty() {
    let kg = KnowledgeGraph::new();
    let result = kg.path_query("nonexistent", &["any".into()]);
    assert!(result.is_empty(), "不存在的起始节点应返回空");
}

// ═══════════════════════════════════════════════════════════════
// transitive_closure 传递闭包
// ═══════════════════════════════════════════════════════════════

/// 单层传递：a friend b → 闭包包含 b，不包含 a。
#[test]
fn transitive_closure_single_level() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "friend", "b"));

    let result = kg.transitive_closure("a", "friend", 10);
    assert_eq!(result.len(), 1);
    assert!(result.contains("b"));
    assert!(!result.contains("a"), "应排除起始节点");
}

/// 长链传递：a→b→c→d，max_depth=3 应到达 d。
#[test]
fn transitive_closure_long_chain_full_depth() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "next", "b"));
    kg.add_triple(Triple::new("b", "next", "c"));
    kg.add_triple(Triple::new("c", "next", "d"));

    let result = kg.transitive_closure("a", "next", 10);
    assert_eq!(result.len(), 3);
    assert!(result.contains("b"));
    assert!(result.contains("c"));
    assert!(result.contains("d"));
}

/// max_depth 限制：a→b→c→d，max_depth=2 只应到达 b,c。
#[test]
fn transitive_closure_max_depth_limits_exploration() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "next", "b"));
    kg.add_triple(Triple::new("b", "next", "c"));
    kg.add_triple(Triple::new("c", "next", "d"));

    let result = kg.transitive_closure("a", "next", 2);
    assert_eq!(result.len(), 2, "max_depth=2 应只到 b,c");
    assert!(result.contains("b"));
    assert!(result.contains("c"));
    assert!(!result.contains("d"), "不应超过 max_depth");
}

/// 环形传递：a→b→a，应检测到环并不重复处理。
#[test]
fn transitive_closure_cycle_does_not_loop() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "knows", "b"));
    kg.add_triple(Triple::new("b", "knows", "a")); // 环

    let result = kg.transitive_closure("a", "knows", 100);
    assert_eq!(result.len(), 1, "环应只产生 1 个唯一节点");
    assert!(result.contains("b"));
}

/// 分支传递：a→b, a→c, b→d → 闭包应包含 {b,c,d}。
#[test]
fn transitive_closure_branching_graph() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("a", "link", "b"));
    kg.add_triple(Triple::new("a", "link", "c"));
    kg.add_triple(Triple::new("b", "link", "d"));

    let result = kg.transitive_closure("a", "link", 10);
    assert_eq!(result.len(), 3);
    assert!(result.contains("b"));
    assert!(result.contains("c"));
    assert!(result.contains("d"));
}

/// 起始节点无出边 → 返回空。
#[test]
fn transitive_closure_no_outgoing_edges_empty() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("b", "link", "a")); // a 无出边

    let result = kg.transitive_closure("a", "link", 10);
    assert!(result.is_empty(), "无出边应返回空");
}

/// 起始节点不存在 → 返回空。
#[test]
fn transitive_closure_start_not_exists_empty() {
    let kg = KnowledgeGraph::new();
    let result = kg.transitive_closure("nonexistent", "any", 10);
    assert!(result.is_empty(), "不存在的起始点应返回空");
}

// ═══════════════════════════════════════════════════════════════
// backward_chain 反向链推理
// ═══════════════════════════════════════════════════════════════

/// 目标直接存在于图中 → 第一步 query 返回，结果包含。
#[test]
fn backward_chain_target_exists_directly_returns_it() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "age", "30"));

    let target = TriplePattern {
        subject: Some("alice".into()),
        predicate: Some("age".into()),
        object: Some("30".into()),
    };

    let results = kg.backward_chain(&target, 0); // max_steps=0，只看直接匹配
    assert_eq!(results.len(), 1, "应直接返回匹配的三元组");
}

/// 规则结论匹配目标谓词，通过推导获得结果。
///   规则: ?s parent ?o → ?o child ?s  目标: bob child ?
#[test]
fn backward_chain_derives_target_via_rule() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "parent", "bob"));

    let rule = InferenceRule::new(
        "parent_to_child",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("parent".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("child".into()),
            object: Some("?s".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    // 查询 bob child ? （无直接事实，需推导）
    let target = TriplePattern {
        subject: Some("bob".into()),
        predicate: Some("child".into()),
        object: None,
    };

    let results = kg.backward_chain(&target, 5);
    assert_eq!(results.len(), 1, "应推导产生 1 条结果");
    assert_eq!(results[0].object, "alice");
}

/// 规则谓词不匹配，结论被跳过 → 只返回直接匹配。
#[test]
fn backward_chain_predicate_mismatch_rule_skipped() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "parent", "bob"));
    kg.add_triple(Triple::new("bob", "age", "25")); // 直接匹配

    let rule = InferenceRule::new(
        "parent_to_child",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("parent".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("child".into()), // 与目标谓词不同
            object: Some("?s".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    // 目标谓词是 age，与规则结论谓词 child 不匹配
    let target = TriplePattern {
        subject: Some("bob".into()),
        predicate: Some("age".into()),
        object: None,
    };

    let results = kg.backward_chain(&target, 5);
    assert_eq!(results.len(), 1, "应只返回直接匹配的 age 三元组");
    assert_eq!(results[0].predicate, "age");
    assert_eq!(results[0].object, "25");
}

/// max_steps = 0 → 只做直接查询，不做规则推导。
#[test]
fn backward_chain_max_steps_zero_no_rule_application() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "parent", "bob"));

    let rule = InferenceRule::new(
        "parent_to_child",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("parent".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("child".into()),
            object: Some("?s".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let target = TriplePattern {
        subject: Some("bob".into()),
        predicate: Some("child".into()),
        object: None,
    };

    let results = kg.backward_chain(&target, 0); // 0 步，不应用规则
    assert!(results.is_empty(), "max_steps=0 不应应用规则");
}

/// 多轮反向推导：通过单条规则验证基本推导功能。
#[test]
fn backward_chain_multi_step_derivation() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "parent", "bob"));

    let rule = InferenceRule::new(
        "parent_to_child",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("parent".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("child".into()),
            object: Some("?s".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let target = TriplePattern {
        subject: Some("bob".into()),
        predicate: Some("child".into()),
        object: None,
    };

    // 验证基本的 backward_chain 推导功能
    let results = kg.backward_chain(&target, 5);
    assert_eq!(results.len(), 1, "应通过推导获得 bob child alice");
    assert_eq!(results[0].subject, "bob");
    assert_eq!(results[0].object, "alice");
}

/// 禁用的规则在 backward_chain 中被跳过。
#[test]
fn backward_chain_disabled_rule_skipped() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("alice", "parent", "bob"));

    let mut rule = InferenceRule::new(
        "parent_to_child",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("parent".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("child".into()),
            object: Some("?s".into()),
        },
        1.0,
    );
    rule.enabled = false;
    kg.add_rule(rule);

    let target = TriplePattern {
        subject: Some("bob".into()),
        predicate: Some("child".into()),
        object: None,
    };

    let results = kg.backward_chain(&target, 5);
    assert!(results.is_empty(), "禁用规则不应产生推导结果");
}

/// 空知识库 + 无匹配规则 → 返回空。
#[test]
fn backward_chain_empty_knowledge_base_empty() {
    let mut kg = KnowledgeGraph::new();

    let rule = InferenceRule::new(
        "test_rule",
        vec![TriplePattern {
            subject: Some("?s".into()),
            predicate: Some("test".into()),
            object: Some("?o".into()),
        }],
        TriplePattern {
            subject: Some("?o".into()),
            predicate: Some("derived".into()),
            object: Some("?s".into()),
        },
        1.0,
    );
    kg.add_rule(rule);

    let target = TriplePattern {
        subject: None,
        predicate: Some("derived".into()),
        object: None,
    };

    let results = kg.backward_chain(&target, 5);
    assert!(results.is_empty(), "无事实基础应返回空");
}
