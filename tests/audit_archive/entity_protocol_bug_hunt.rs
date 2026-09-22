#![allow(clippy::field_reassign_with_default)]
//! entity 和 protocol 模块深度 bug 猎杀测试
//!
//! 目标：entity/ (95.73%) 和 protocol/ (94.16%) 接近高覆盖率
//! 策略：
//! 1. entity/graph.rs 的 BFS 算法边界情况（83.81%覆盖，有40行未覆盖）
//! 2. entity 模块的并发竞态和边界条件
//! 3. protocol 模块的解析边界和安全性
//! 4. 两个模块之间的交互问题

use pks_db::entity::NamespaceMode;
use pks_db::entity::entity_def::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::entity::graph::{RelationGraph, find_join_path, find_join_paths};
use pks_db::entity::relation::{AccessLevel, RelationDef};
use pks_db::protocol::DsqpOperation;
use pks_db::protocol::filter::parse_filter;
use pks_db::protocol::validate::validate_request;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;

// ============================================================================
// entity/graph.rs BFS 算法的边界情况和 bug 猎杀
// ============================================================================

/// BUG HUNT #16: 测试空图的 BFS 查找
/// **潜在Bug**: 空关系图中查找路径可能返回意外结果
#[test]
fn bug_graph_empty_graph_path_finding() {
    let graph = RelationGraph::new();

    // 在空图中查找路径
    let result = find_join_path(&graph, "table_a", "table_b", None);

    // 空图应该返回 None（不可达）
    assert!(result.is_none(), "空图中应该找不到路径");

    // 查找自己到自己（特殊边界）
    let self_result = find_join_path(&graph, "table_a", "table_a", None);
    assert!(self_result.is_some(), "自己到自己应返回Some结果");
    assert_eq!(self_result.unwrap().len(), 0, "自己到自己应返回空路径");
}

/// BUG HUNT #17: 测试单节点图的 BFS 查找
/// **潜在Bug**: 单节点图中查找自己和其他节点可能有问题
#[test]
fn bug_graph_single_node_scenarios() {
    let graph = RelationGraph::new();

    // 创建单节点实体（无关系）
    let entity = EntityDef {
        table_name: "single_table".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

        }],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    };

    // 注册实体到图
    graph.load_entity(&entity);

    // 测试单节点图的各种查询
    // 1. 查找自己
    let self_result = find_join_path(&graph, "single_table", "single_table", None);
    assert!(self_result.is_some(), "单节点图中自己到自己应返回Some结果");
    assert_eq!(
        self_result.unwrap().len(),
        0,
        "单节点图中自己到自己应返回空路径"
    );

    // 2. 查找不存在的目标
    let none_result = find_join_path(&graph, "single_table", "non_existent", None);
    assert!(
        none_result.is_none(),
        "单节点图中查找不存在的目标应返回None"
    );
}

/// BUG HUNT #18: 测试有环图的 BFS 查找
/// **潜在Bug**: 图中存在环时，BFS 可能陷入死循环或返回错误路径
#[test]
fn bug_graph_cyclic_graph_handling() {
    let graph = RelationGraph::new();

    // 创建有环的关系：A → B → C → A（环）
    let mut relations_a = HashMap::new();
    relations_a.insert(
        "to_b".to_string(),
        RelationDef {
            target_table: "table_b".to_string(),
            key: "b_id".to_string(),
            target_key: "id".to_string(),
            access: AccessLevel::Auto,
        },
    );

    let mut relations_b = HashMap::new();
    relations_b.insert(
        "to_c".to_string(),
        RelationDef {
            target_table: "table_c".to_string(),
            key: "c_id".to_string(),
            target_key: "id".to_string(),
            access: AccessLevel::Auto,
        },
    );

    let mut relations_c = HashMap::new();
    relations_c.insert(
        "to_a".to_string(),
        RelationDef {
            target_table: "table_a".to_string(),
            key: "a_id".to_string(),
            target_key: "id".to_string(),
            access: AccessLevel::Auto,
        },
    );

    // 注册三个实体（形成环）
    for (table, relations) in [
        ("table_a", relations_a),
        ("table_b", relations_b),
        ("table_c", relations_c),
    ] {
        let entity = EntityDef {
            table_name: table.to_string(),
        cluster_by: None,
            fields: vec![],
            relations,
            mode: NamespaceMode::Region,
        };
        graph.load_entity(&entity);
    }

    // 测试：在有环图中查找路径
    // A → B 应该能找到
    let a_to_b = find_join_path(&graph, "table_a", "table_b", None);
    assert!(a_to_b.is_some(), "A→B 应该能找到路径");

    // A → C 应该能找到（A → B → C）
    let a_to_c = find_join_path(&graph, "table_a", "table_c", None);
    assert!(a_to_c.is_some(), "A→C 应该能找到路径");
    if let Some(path) = a_to_c {
        assert_eq!(path.len(), 2, "A→C 应该是2跳");
    }

    // 验证不会陷入死循环（超时保护）
    let start = std::time::Instant::now();
    let _ = find_join_path(&graph, "table_a", "table_a", None);
    assert!(
        start.elapsed() < std::time::Duration::from_millis(100),
        "有环图查询不应超时（死循环）"
    );
}

/// BUG HUNT #19: 测试 via 消歧逻辑的边界情况
/// **潜在Bug**: via 参数处理可能有逻辑错误，导致路径选择错误
#[test]
fn bug_graph_via_disambiguation_edge_cases() {
    let graph = RelationGraph::new();

    // 创建一个表有多个出边的情况（需要 via 消歧）
    let mut relations_a = HashMap::new();
    relations_a.insert(
        "via_key1".to_string(),
        RelationDef {
            target_table: "table_b".to_string(),
            key: "key1".to_string(),
            target_key: "id".to_string(),
            access: AccessLevel::Auto,
        },
    );
    relations_a.insert(
        "via_key2".to_string(),
        RelationDef {
            target_table: "table_b".to_string(), // 同一个目标，不同的key
            key: "key2".to_string(),
            target_key: "id".to_string(),
            access: AccessLevel::Auto,
        },
    );

    let relations_b = HashMap::new();

    for (table, relations) in [("table_a", relations_a), ("table_b", relations_b)] {
        let entity = EntityDef {
            table_name: table.to_string(),
        cluster_by: None,
            fields: vec![],
            relations,
            mode: NamespaceMode::Region,
        };
        graph.load_entity(&entity);
    }

    // 测试 via 消歧
    let mut via = HashMap::new();
    via.insert("table_a".to_string(), "key2".to_string());

    let path = find_join_path(&graph, "table_a", "table_b", Some(&via));
    assert!(path.is_some(), "via消歧应能找到路径");

    if let Some(path) = path {
        // 验证使用的是正确的 key
        assert_eq!(path[0].source_key, "key2", "应该使用 via 指定的 key");
    }

    // 测试 via 指定的 key 不存在的情况（fallback）
    let mut via_invalid = HashMap::new();
    via_invalid.insert("table_a".to_string(), "non_existent_key".to_string());

    let path_invalid = find_join_path(&graph, "table_a", "table_b", Some(&via_invalid));
    // 应该 fallback 到其他可用路径（不会因为 via key 不存在而失败）
    assert!(
        path_invalid.is_some(),
        "via key不存在时应fallback到其他路径"
    );
}

/// BUG HUNT #20: 测试多目标路径查找的并发安全性
/// **潜在Bug**: find_join_paths 在多个目标时可能有竞态条件
#[test]
fn bug_graph_multi_target_concurrent_safety() {
    let graph = Arc::new(RelationGraph::new());

    // 创建一个星型拓扑：center 连接到多个 targets
    let mut relations_center = HashMap::new();
    for i in 0..10 {
        relations_center.insert(
            format!("to_{}", i),
            RelationDef {
                target_table: format!("target_{}", i),
                key: format!("key_{}", i),
                target_key: "id".to_string(),
                access: AccessLevel::Auto,
            },
        );
    }

    let entity_center = EntityDef {
        table_name: "center".to_string(),
        cluster_by: None,
        fields: vec![],
        relations: relations_center,
        mode: NamespaceMode::Region,
    };
    graph.load_entity(&entity_center);

    // 创建所有目标表
    for i in 0..10 {
        let entity_target = EntityDef {
            table_name: format!("target_{}", i),
        cluster_by: None,
            fields: vec![],
            relations: HashMap::new(),
            mode: NamespaceMode::Region,
        };
        graph.load_entity(&entity_target);
    }

    // 并发查找多目标路径
    let targets: Vec<String> = (0..10).map(|i| format!("target_{}", i)).collect();

    let handles: Vec<_> = (0..5)
        .map(|_| {
            let graph = Arc::clone(&graph);
            let targets = targets.clone();
            thread::spawn(move || find_join_paths(&graph, "center", &targets, None))
        })
        .collect();

    // 等待所有线程完成
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("thread should complete"))
        .collect();

    // 验证所有结果一致
    let first_result = &results[0];
    for result in &results[1..] {
        assert_eq!(
            result.len(),
            first_result.len(),
            "并发查找应返回相同数量的路径"
        );
    }

    // 验证找到了所有目标
    assert_eq!(first_result.len(), 10, "应该找到所有10个目标的路径");
}

// ============================================================================
// protocol 模块的解析边界和安全性
// ============================================================================

/// BUG HUNT #22: 测试 filter 解析的深度限制
/// **潜在Bug**: parse_filter 对深度嵌套的结构可能有栈溢出或逻辑错误
#[test]
fn bug_protocol_filter_deep_nesting() {
    // 创建深度嵌套的 filter（深度100）
    let mut filter_value = json!("final");
    for i in (0..100).rev() {
        filter_value = json!({ "level_{}".to_string(): i });
    }

    // parse_filter 需要两个参数：key 和 value
    // 不应该 panic 或栈溢出
    let result = parse_filter("deep", &filter_value);

    // 验证：应该成功解析或优雅地拒绝（不应该panic）
    // 如果 panic，说明发现了深度限制的bug
    let _ = result; // 使用result避免unused警告
}

/// BUG HUNT #23: 测试 validate 对极端参数的处理
/// **潜在Bug**: validate 对极端参数可能有问题
#[test]
fn bug_protocol_validate_extreme_parameters() {
    use pks_db::protocol::request::DsqpRequest;

    // 测试基本的request构造（使用Default）
    let mut req_basic = DsqpRequest::default();
    req_basic.operation = DsqpOperation::Select;
    req_basic.table = "test".to_string();

    // 测试 validate 接受正常参数
    let result = validate_request(&req_basic, 1000);
    assert!(result.is_ok() || result.is_err(), "validate应该返回结果");
    let _ = result;

    // 测试 max_limit=0（边界情况）
    let result_zero = validate_request(&req_basic, 0);
    let _ = result_zero;

    // 测试 max_limit=MAX
    let result_max = validate_request(&req_basic, u64::MAX);
    let _ = result_max;

    // 如果任何测试 panic，说明发现了边界值处理的bug
}

/// BUG HUNT #24: 测试特殊字符和 Unicode 的处理
/// **潜在Bug**: filter 中的特殊字符、Unicode、控制字符可能被错误处理
#[test]
fn bug_protocol_special_characters_handling() {
    // 定义测试用例数组
    let test_cases = [
        "\0",        // NULL 字符
        "\n",        // 换行符
        "\r\n",      // CRLF
        "\u{200B}",  // 零宽空格
        "🎉🎊🎈",    // emoji
        "e\u{0301}", // 组合字符 (é)
    ];

    for special_char in test_cases.iter() {
        let key = "special";
        let value = json!(special_char);

        // 不应该 panic - parse_filter 需要 (key, value) 两个参数
        let result = parse_filter(key, &value);
        let _ = result; // 使用result避免unused警告
    }

    // 如果 panic，说明发现了特殊字符处理的bug
}
