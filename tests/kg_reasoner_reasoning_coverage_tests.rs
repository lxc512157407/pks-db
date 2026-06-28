//! kg_reasoner/reasoning.rs 覆盖率驱动测试
//!
//! 对标源文件：src/storage/kg_reasoner/reasoning.rs（248 行）。
//! 覆盖 forward_reason / apply_rule / path_query / transitive_closure /
//! backward_chain / conclusion_matches_target / add_rule 的全部分支。
//!
//! 核心发现：暴露 `forward_reason` 跨规则去重计数 bug（见首测试）。

use pks_db::storage::kg_reasoner::graph::KnowledgeGraph;
use pks_db::storage::kg_reasoner::reasoning::DEFAULT_FORWARD_REASON_MAX_ITERATIONS;
use pks_db::storage::kg_reasoner::types::{InferenceRule, Triple, TriplePattern};

// ========================================================================
// 辅助构造器
// ========================================================================

/// 构造单前提规则：(?x, <pred>, ?y) → (?x, <concl_pred>, ?y)
fn rule_single(name: &str, pred: &str, concl_pred: &str, enabled: bool) -> InferenceRule {
    let mut r = InferenceRule::new(
        name,
        vec![TriplePattern {
            subject: Some("?x".into()),
            predicate: Some(pred.into()),
            object: Some("?y".into()),
        }],
        TriplePattern {
            subject: Some("?x".into()),
            predicate: Some(concl_pred.into()),
            object: Some("?y".into()),
        },
        1.0,
    );
    r.enabled = enabled;
    r
}

// ========================================================================
// BUG 复现：forward_reason 跨规则去重计数（返回值高估）
// ========================================================================

/// **BUG**：两个规则推导出完全相同的三元组时，`forward_reason` 返回值
/// 高估实际新增数。
///
/// 根因：`to_add` 在 `for rule in &self.rules` 循环内跨规则累积时不去重
/// （L36 检查时 `self.derived` 尚未更新），导致同一 triple 被 push 多次，
/// 随后 `new_triples += 1`（L46）对每个重复元素都计数。
#[test]
fn forward_reason_dedup_count_when_two_rules_derive_same_triple() {
    // Arrange — 一个事实 + 两条结论完全相同的规则
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "likes", "B"));
    kg.add_rule(rule_single("rule1", "likes", "admires", true));
    kg.add_rule(rule_single("rule2", "likes", "admires", true));

    // Act
    let returned_count = kg.forward_reason();

    // Assert — 实际只新增 1 个 triple（HashSet 幂等）
    let admires = kg.query(&TriplePattern {
        subject: None,
        predicate: Some("admires".into()),
        object: None,
    });
    assert_eq!(admires.len(), 1, "实际应只新增 1 个 admires 三元组");
    assert_eq!(
        kg.stats().num_derived, 1,
        "stats.num_derived 应等于实际新增数"
    );

    // 核心：返回值应等于实际新增数。
    // bug 下此断言失败（returned_count=2），暴露多计数缺陷。
    assert_eq!(
        returned_count, admires.len() as usize,
        "forward_reason 返回值应等于实际新增三元组数；bug 下返回值高估"
    );
}

// ========================================================================
// forward_reason 分支覆盖
// ========================================================================

/// 禁用的规则不参与推理（L31-33 enabled 检查）。
#[test]
fn forward_reason_skips_disabled_rules() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "likes", "B"));
    // 禁用规则 → 不应推导
    kg.add_rule(rule_single("disabled", "likes", "admires", false));

    let derived = kg.forward_reason();

    assert_eq!(derived, 0, "禁用规则不应产生派生三元组");
    let admires = kg.query(&TriplePattern {
        subject: None,
        predicate: Some("admires".into()),
        object: None,
    });
    assert!(admires.is_empty());
}

/// 无规则时 forward_reason 返回 0 且不改图（L30 空规则循环）。
#[test]
fn forward_reason_no_rules_returns_zero() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));

    assert_eq!(kg.forward_reason(), 0);
    assert_eq!(kg.stats().num_triples, 1);
    assert_eq!(kg.stats().num_derived, 0);
}

/// 规则前提为空时，apply_rule 返回空（L56-58）。
#[test]
fn forward_reason_rule_with_empty_premises_derives_nothing() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    // 前提为空 → apply_rule 早返回 vec![]
    kg.add_rule(InferenceRule::new(
        "empty_premises",
        vec![],
        TriplePattern {
            subject: Some("X".into()),
            predicate: Some("Y".into()),
            object: Some("Z".into()),
        },
        1.0,
    ));

    assert_eq!(kg.forward_reason(), 0);
}

/// 前提匹配不到任何三元组时 apply_rule 早返回（L60-63 first_matches 为空）。
#[test]
fn forward_reason_premise_no_match_derives_nothing() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    // 前提引用不存在的谓词
    kg.add_rule(rule_single("nomatch", "nonexistent", "derived", true));

    assert_eq!(kg.forward_reason(), 0);
    let d = kg.query(&TriplePattern {
        subject: None,
        predicate: Some("derived".into()),
        object: None,
    });
    assert!(d.is_empty());
}

/// 多轮迭代收敛：第一轮产生新三元组，第二轮无新推导则停止。
#[test]
fn forward_reason_converges_after_first_iteration() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    // 单规则单前提 → 第一轮推导 (A, derived, B)，第二轮 derived 已存在 → 停止
    kg.add_rule(rule_single("one", "rel", "derived", true));

    let n = kg.forward_reason();
    assert_eq!(n, 1);
    // 第二次调用应返回 0（已全部派生）
    assert_eq!(kg.forward_reason(), 0);
}

/// 迭代上限保护：能持续产生新三元组的规则链最终受 max_iterations 约束。
#[test]
fn forward_reason_respects_max_iterations() {
    // 构造自反推导链：(?x,p,?y) → (?x,p2,?y)，再 (?x,p2,?y) → (?x,p3,?y)...
    // 每轮产生 1 个新谓词，受 max_iterations 限制
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "p0", "B"));
    // 链式规则：(?x, pN, ?y) → (?x, p{N+1}, ?y)，用 10 条覆盖 10 次迭代
    for i in 0..DEFAULT_FORWARD_REASON_MAX_ITERATIONS {
        kg.add_rule(rule_single(
            &format!("chain{}", i),
            &format!("p{}", i),
            &format!("p{}", i + 1),
            true,
        ));
    }

    let n = kg.forward_reason();
    // 每轮产生新 p{i+1}，最终 p1..p10 共 10 个（首轮 10 条规则各产 1 个不同谓词）
    assert!(n > 0, "应产生派生三元组");
    // 不应无限循环（max_iterations 保护）— 若无保护此测试会超时
}

// ========================================================================
// path_query 分支覆盖
// ========================================================================

/// 空谓词链 → 返回仅含起点（L144 循环不执行）。
#[test]
fn path_query_empty_predicates_returns_only_start() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    let result = kg.path_query("A", &[]);
    assert_eq!(result, vec!["A".to_string()]);
}

/// 中途断链 → 后续无结果（L157-159 break）。
#[test]
fn path_query_dead_end_breaks_early() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "r1", "B"));
    // 无 (B, r2, ?) → 第二步断链
    let result = kg.path_query("A", &["r1".into(), "r2".into()]);
    assert!(result.is_empty(), "第二步断链应返回空");
}

/// 正常多跳路径（L152-154 累积 next）。
#[test]
fn path_query_multi_hop() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "r1", "B"));
    kg.add_triple(Triple::new("B", "r2", "C"));
    let result = kg.path_query("A", &["r1".into(), "r2".into()]);
    assert_eq!(result, vec!["C".to_string()]);
}

// ========================================================================
// transitive_closure 分支覆盖
// ========================================================================

/// max_depth=0 → 仅含 start，最后被 remove → 返回空（L180, L195）。
#[test]
fn transitive_closure_max_depth_zero_returns_empty() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    let closure = kg.transitive_closure("A", "rel", 0);
    assert!(closure.is_empty(), "max_depth=0 应返回空（start 被 remove）");
}

/// 环路安全：visited 去重防止无限循环（L189 insert 返回 false 不入队）。
#[test]
fn transitive_closure_cycle_terminates() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    kg.add_triple(Triple::new("B", "rel", "A")); // 环
    let closure = kg.transitive_closure("A", "rel", 100);
    // 不含 start（被 remove），含环上其他节点
    assert!(!closure.contains("A"));
    assert!(closure.contains("B"));
    // 不应超时
}

/// start 通过传递链可达多个节点（L188-191 BFS 扩展）。
#[test]
fn transitive_closure_multi_hop_reachable() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    kg.add_triple(Triple::new("B", "rel", "C"));
    kg.add_triple(Triple::new("C", "rel", "D"));
    let closure = kg.transitive_closure("A", "rel", 10);
    assert_eq!(closure.len(), 3);
    assert!(closure.contains("B"));
    assert!(closure.contains("C"));
    assert!(closure.contains("D"));
}

/// start 不在结果中（L195 visited.remove(start)）。
#[test]
fn transitive_closure_excludes_start_node() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "A")); // 自环
    let closure = kg.transitive_closure("A", "rel", 5);
    assert!(!closure.contains("A"), "start 应被排除");
}

// ========================================================================
// backward_chain 分支覆盖
// ========================================================================

/// conclusion 谓词与 target 谓词不同 → 规则被跳过（L215, L241-245）。
#[test]
fn backward_chain_skips_mismatched_conclusion_predicate() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    // 规则结论谓词是 "wrong"，target 谓词是 "composed" → 不匹配
    kg.add_rule(rule_single("mismatch", "rel", "wrong", true));

    let target = TriplePattern {
        subject: Some("A".into()),
        predicate: Some("composed".into()),
        object: None,
    };
    let results = kg.backward_chain(&target, 3);
    // 直接查询无 composed，规则被跳过 → 空
    assert!(results.iter().all(|t| t.predicate != "composed"));
}

/// backward_chain 禁用规则被跳过（L212-214）。
#[test]
fn backward_chain_skips_disabled_rules() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    kg.add_rule(rule_single("disabled", "rel", "composed", false));

    let target = TriplePattern {
        subject: Some("A".into()),
        predicate: Some("composed".into()),
        object: None,
    };
    let results = kg.backward_chain(&target, 3);
    // 禁用规则不推导，且图中无 composed → 不应出现
    assert!(results.iter().all(|t| t.predicate != "composed"));
}

/// backward_chain 不返回重复三元组（L220 去重）。
#[test]
fn backward_chain_no_duplicates() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    // 两条相同结论的规则
    kg.add_rule(rule_single("r1", "rel", "composed", true));
    kg.add_rule(rule_single("r2", "rel", "composed", true));

    let target = TriplePattern {
        subject: Some("A".into()),
        predicate: Some("composed".into()),
        object: None,
    };
    let results = kg.backward_chain(&target, 2);
    // 统计 (A, composed, B) 出现次数
    let count_ab = results
        .iter()
        .filter(|t| t.subject == "A" && t.predicate == "composed" && t.object == "B")
        .count();
    assert_eq!(count_ab, 1, "不应有重复三元组");
}

// ========================================================================
// add_rule / stats 覆盖
// ========================================================================

/// add_rule 更新 num_rules 统计（L15）。
#[test]
fn add_rule_updates_stats_num_rules() {
    let mut kg = KnowledgeGraph::new();
    assert_eq!(kg.stats().num_rules, 0);
    kg.add_rule(rule_single("r1", "a", "b", true));
    assert_eq!(kg.stats().num_rules, 1);
    kg.add_rule(rule_single("r2", "c", "d", true));
    assert_eq!(kg.stats().num_rules, 2);
}

// ========================================================================
// 多前提规则 join（apply_rule L70-87 + bind_pattern L96-115）
// ========================================================================

/// 构造多前提规则：premises 为 (sub, pred, obj) 元组列表。
fn rule_multi_premise(
    name: &str,
    premises: Vec<(&str, &str, &str)>,
    conclusion: (&str, &str, &str),
) -> InferenceRule {
    let premises: Vec<TriplePattern> = premises
        .into_iter()
        .map(|(s, p, o)| TriplePattern {
            subject: Some(s.into()),
            predicate: Some(p.into()),
            object: Some(o.into()),
        })
        .collect();
    InferenceRule::new(
        name,
        premises,
        TriplePattern {
            subject: Some(conclusion.0.into()),
            predicate: Some(conclusion.1.into()),
            object: Some(conclusion.2.into()),
        },
        1.0,
    )
}

/// 两前提 join 成功：(?x,parent,?y)+(?y,parent,?z)→(?x,grandparent,?z)。
/// 覆盖 apply_rule L70-87 join 循环 + bind_pattern L96-115。
#[test]
fn forward_reason_multi_premise_join_derives_transitive() {
    // Arrange — 祖孙关系推理链
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("Alice", "parent", "Bob"));
    kg.add_triple(Triple::new("Bob", "parent", "Carol"));
    kg.add_rule(rule_multi_premise(
        "grandparent",
        vec![
            ("?x", "parent", "?y"),
            ("?y", "parent", "?z"),
        ],
        ("?x", "grandparent", "?z"),
    ));

    // Act
    let n = kg.forward_reason();

    // Assert — 推导出 (Alice, grandparent, Carol)
    assert_eq!(n, 1, "应推导出 1 个 grandparent 三元组");
    let gp = kg.query(&TriplePattern {
        subject: None,
        predicate: Some("grandparent".into()),
        object: None,
    });
    assert_eq!(gp.len(), 1);
    assert_eq!(gp[0].subject, "Alice");
    assert_eq!(gp[0].object, "Carol");
}

/// 第二个前提无匹配 → all_bindings 为空，apply_rule 早返回（L84-86）。
#[test]
fn forward_reason_multi_premise_second_no_match_returns_empty() {
    // Arrange
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("Alice", "parent", "Bob"));
    // 第二个前提 (?y,spouse,?z) 无匹配 — Bob 没有 spouse
    kg.add_rule(rule_multi_premise(
        "spouse_chain",
        vec![
            ("?x", "parent", "?y"),
            ("?y", "spouse", "?z"),
        ],
        ("?x", "inlaw", "?z"),
    ));

    // Act
    let n = kg.forward_reason();

    // Assert — 第二前提 join 失败，不产生推导
    assert_eq!(n, 0, "第二前提无匹配不应推导");
}

/// 多前提 join 多绑定：两条匹配路径产生多个结论。
#[test]
fn forward_reason_multi_premise_multiple_bindings() {
    // Arrange — Alice→Bob→Carol + Alice→Dave→Eve，两条 grandparent 路径
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("Alice", "parent", "Bob"));
    kg.add_triple(Triple::new("Bob", "parent", "Carol"));
    kg.add_triple(Triple::new("Alice", "parent", "Dave"));
    kg.add_triple(Triple::new("Dave", "parent", "Eve"));
    kg.add_rule(rule_multi_premise(
        "grandparent",
        vec![
            ("?x", "parent", "?y"),
            ("?y", "parent", "?z"),
        ],
        ("?x", "grandparent", "?z"),
    ));

    // Act
    let n = kg.forward_reason();

    // Assert — 两条推导：(Alice,grandparent,Carol) + (Alice,grandparent,Eve)
    assert_eq!(n, 2, "应推导出 2 个 grandparent 三元组");
    let gp = kg.query(&TriplePattern {
        subject: Some("Alice".into()),
        predicate: Some("grandparent".into()),
        object: None,
    });
    let objects: Vec<&str> = gp.iter().map(|t| t.object.as_str()).collect();
    assert!(objects.contains(&"Carol"));
    assert!(objects.contains(&"Eve"));
}

// ========================================================================
// backward_chain 实际推导成功（L218-223）
// ========================================================================

/// backward_chain 成功推导匹配 target 的三元组。
/// 覆盖 conclusion_matches_target 谓词匹配（L246 true）+ apply_rule + target.matches。
#[test]
fn backward_chain_derives_matching_triples() {
    // Arrange
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("Alice", "parent", "Bob"));
    kg.add_triple(Triple::new("Bob", "parent", "Carol"));
    kg.add_rule(rule_multi_premise(
        "grandparent",
        vec![
            ("?x", "parent", "?y"),
            ("?y", "parent", "?z"),
        ],
        ("?x", "grandparent", "?z"),
    ));

    // Act — target 匹配 grandparent 谓词
    let target = TriplePattern {
        subject: None,
        predicate: Some("grandparent".into()),
        object: None,
    };
    let results = kg.backward_chain(&target, 3);

    // Assert — 推导出 (Alice, grandparent, Carol)
    let gp: Vec<&Triple> = results.iter().filter(|t| t.predicate == "grandparent").collect();
    assert!(!gp.is_empty(), "backward_chain 应推导出 grandparent 三元组");
    assert_eq!(gp[0].subject, "Alice");
    assert_eq!(gp[0].object, "Carol");
}

/// backward_chain target 谓词为 None → conclusion_matches_target 返回 true（L241 条件不满足）。
#[test]
fn backward_chain_wildcard_predicate_matches_all_conclusions() {
    // Arrange
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    kg.add_rule(rule_single("derive", "rel", "composed", true));

    // Act — target 谓词为 None（通配），不排除任何规则
    let target = TriplePattern {
        subject: None,
        predicate: None,
        object: None,
    };
    let results = kg.backward_chain(&target, 2);

    // Assert — composed 三元组应出现在结果中
    assert!(
        results.iter().any(|t| t.predicate == "composed"),
        "通配 target 应允许 composed 推导"
    );
}

// ========================================================================
// path_query 多实体分支扩展（L146-155 多实体 next 集合）
// ========================================================================

/// path_query 单步多分支：一个 subject 通过同一谓词指向多个 object。
#[test]
fn path_query_branches_to_multiple_targets() {
    // Arrange — A 通过 r 指向 B 和 C
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "r", "B"));
    kg.add_triple(Triple::new("A", "r", "C"));

    // Act
    let result = kg.path_query("A", &["r".into()]);

    // Assert — 两个分支都到达
    assert_eq!(result.len(), 2, "应返回 2 个目标");
    assert!(result.contains(&"B".to_string()));
    assert!(result.contains(&"C".to_string()));
}

/// path_query 多步多分支汇聚：两分支在第二步汇合到同一节点。
#[test]
fn path_query_multi_step_converges() {
    // Arrange
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "r1", "B"));
    kg.add_triple(Triple::new("A", "r1", "C"));
    kg.add_triple(Triple::new("B", "r2", "D"));
    kg.add_triple(Triple::new("C", "r2", "D")); // 汇聚到 D

    // Act
    let result = kg.path_query("A", &["r1".into(), "r2".into()]);

    // Assert — HashSet 去重后仅 D
    assert_eq!(result, vec!["D".to_string()]);
}

// ========================================================================
// 补充覆盖：backward_chain max_steps=0 + conclusion 谓词为 None
// ========================================================================

/// backward_chain max_steps=0 → while 循环不执行，仅返回直接查询结果（L213）。
#[test]
fn backward_chain_max_steps_zero_returns_only_direct() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    // 有规则但 max_steps=0 → 不应用
    kg.add_rule(rule_single("r1", "rel", "composed", true));

    let target = TriplePattern {
        subject: Some("A".into()),
        predicate: Some("rel".into()),
        object: None,
    };
    let results = kg.backward_chain(&target, 0);
    // 仅直接查询的 rel 三元组，无 composed 推导
    assert!(results.iter().all(|t| t.predicate != "composed"));
    assert!(!results.is_empty(), "应有直接查询结果");
}

/// conclusion.predicate=None 时 conclusion_matches_target 返回 true（L241 if let 不匹配）。
#[test]
fn backward_chain_conclusion_without_predicate_matches_any_target() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    // 结论谓词为 None → 匹配任何 target
    let mut rule = rule_single("wildcard_concl", "rel", "placeholder", true);
    rule.conclusion.predicate = None;
    kg.add_rule(rule);

    let target = TriplePattern {
        subject: None,
        predicate: Some("any_target".into()),
        object: None,
    };
    // 不应 panic，规则被允许（conclusion_matches_target 返回 true）
    let _ = kg.backward_chain(&target, 1);
}

// ========================================================================
// transitive_closure 边界补充
// ========================================================================

/// transitive_closure depth=1 仅含直接邻居（L180 depth>=max_depth 跳过深层）。
#[test]
fn transitive_closure_depth_one_only_direct_neighbors() {
    // Arrange
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));
    kg.add_triple(Triple::new("B", "rel", "C")); // depth=1 不可达

    // Act
    let closure = kg.transitive_closure("A", "rel", 1);

    // Assert — 仅 B，C 因 depth 限制不可达
    assert_eq!(closure.len(), 1);
    assert!(closure.contains("B"));
    assert!(!closure.contains("C"));
}

/// transitive_closure 不存在的起点 → 返回空（start 被 remove）。
#[test]
fn transitive_closure_nonexistent_start_returns_empty() {
    let mut kg = KnowledgeGraph::new();
    kg.add_triple(Triple::new("A", "rel", "B"));

    let closure = kg.transitive_closure("ZZZ", "rel", 10);
    assert!(closure.is_empty(), "不存在的起点应返回空");
}

// ========================================================================
// 不变量（proptest）
// ========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：path_query 的结果集大小 ≤ 每步最大分支数的乘积。
    #[test]
    fn path_query_result_never_exceeds_branch_product(
        branches in 1usize..5,
    ) {
        // Arrange — 1 个起点，branches 条同谓词边
        let mut kg = KnowledgeGraph::new();
        for i in 0..branches {
            kg.add_triple(Triple::new("S", "p", &format!("T{i}")));
        }

        // Act
        let result = kg.path_query("S", &["p".into()]);

        // Assert — 结果数 == 边数（单步，每个 object 唯一）
        prop_assert_eq!(result.len(), branches, "单步路径结果应等于边数");
    }

    /// 不变量：transitive_closure 在无环图上结果数 == 可达节点数。
    #[test]
    fn transitive_closure_acyclic_matches_reachable_count(
        chain_len in 1usize..10,
    ) {
        // Arrange — 线性链 A→B→C→...→(chain_len+1)
        let mut kg = KnowledgeGraph::new();
        for i in 0..chain_len {
            let from = if i == 0 { "A".to_string() } else { format!("N{i}") };
            let to = format!("N{}", i + 1);
            kg.add_triple(Triple::new(&from, "next", &to));
        }

        // Act
        let closure = kg.transitive_closure("A", "next", chain_len + 5);

        // Assert — 无环线性链可达节点数 == chain_len
        prop_assert_eq!(closure.len(), chain_len, "线性链可达节点应等于链长");
    }
}
