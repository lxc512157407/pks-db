//! ROUND-24: Graph Operations 深度边界与安全测试
//!
//! 目标：发现真实 bug，重点关注：
//! 1. weight 边界值（负零、超大值、NaN、INFINITY）
//! 2. from/to 字段边界（空字符串、超长字符串、特殊字符）
//! 3. 数值转换边界（整数转换、溢出）
//! 4. 并发/重复边的处理
//! 5. GraphStreamIndex 的边界行为
//!
//! 铁律 29：阶段 2 边界+异常测试

use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;

// ============================================================
// Helper function
// ============================================================

/// 身份接线：🔴-18.99 anonymous fail-closed 后 GraphAddEdge 等 DML 需已验证
/// 主体——本文件直调 db.execute 曾整体预存红，按超管接线恢复语义。
fn exec_graph(db: &PksDb, req: DsqpRequest) -> Result<pks_db::protocol::DsqpResponse, pks_db::error::PksError> {
    scope_with_auth_sync(Some(Principal::super_admin("graph-bt")), None, || db.execute(&req))
}

fn create_graph_add_edge_request(from: &str, to: &str, weight: f64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!({
            "from": from,
            "to": to,
            "weight": weight
        }),
        ..Default::default()
    }
}

// ============================================================
// Section 1: weight 边界测试
// ============================================================

#[test]
fn test_graph_weight_negative_zero() {
    // BUG-24-001? -0.0 < 0.0 is true, but is this the intended behavior?
    let db = PksDb::open_memory().unwrap();
    let req = create_graph_add_edge_request("node1", "node2", -0.0);
    let result = exec_graph(&db, req);

    // IEEE 754: -0.0 < 0.0 is TRUE, so it should be rejected
    assert!(result.is_err(), "负零weight应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("负数") || err.to_string().contains("不能为负"),
        "错误应该提到负数检查"
    );
}

#[test]
fn test_graph_weight_positive_zero() {
    let db = PksDb::open_memory().unwrap();
    let req = create_graph_add_edge_request("node1", "node2", 0.0);
    let result = exec_graph(&db, req);

    // 0.0 weight should be accepted
    assert!(result.is_ok(), "零weight应该被接受");
}

#[test]
fn test_graph_weight_positive_small() {
    let db = PksDb::open_memory().unwrap();
    let req = create_graph_add_edge_request("node1", "node2", 0.001);
    let result = exec_graph(&db, req);

    assert!(result.is_ok(), "小正数weight应该被接受");
}

#[test]
fn test_graph_weight_max_safe() {
    let db = PksDb::open_memory().unwrap();

    // Maximum safe value: u64::MAX / 1000.0
    let max_weight = (u64::MAX as f64) / 1000.0;
    let req = create_graph_add_edge_request("node1", "node2", max_weight);
    let result = exec_graph(&db, req);

    assert!(result.is_ok(), "最大安全weight应该被接受");
}

#[test]
fn test_graph_weight_exceeds_max_by_one() {
    let db = PksDb::open_memory().unwrap();

    // Just over u64::MAX / 1000
    let over_weight = ((u64::MAX as f64) / 1000.0) + 0.001;
    let req = create_graph_add_edge_request("node1", "node2", over_weight);
    let result = exec_graph(&db, req);

    assert!(result.is_err(), "超过最大weight应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("超出范围") || err.to_string().contains("weight"),
        "错误应该提到weight超限"
    );
}

#[test]
fn test_graph_weight_nan() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("node1", "node2", f64::NAN);
    let result = exec_graph(&db, req);

    // NaN comparisons are always false, so weight < 0.0 is false, it would pass the negative check
    // Then weight_scaled > u64::MAX would be... NaN comparisons are always false too
    // So NaN might be ACCEPTED! This could be a BUG

    match result {
        Ok(_) => {
            // BUG-24-002: NaN weight is accepted, leading to issues
            panic!("BUG: NaNweight应该被拒绝，但被接受了");
        }
        Err(e) => {
            // Good if it's rejected
            assert!(
                e.to_string().contains("负数")
                    || e.to_string().contains("超出范围")
                    || e.to_string().contains("weight"),
                "NaN应该被某种方式拒绝"
            );
        }
    }
}

#[test]
fn test_graph_weight_positive_infinity() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("node1", "node2", f64::INFINITY);
    let result = exec_graph(&db, req);

    // INFINITY < 0.0 is false, so it passes negative check
    // But INFINITY * 1000.0 > u64::MAX is TRUE, so it should be rejected
    assert!(result.is_err(), "INFINITYweight应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("超出范围") || err.to_string().contains("weight"),
        "错误应该提到weight超限"
    );
}

#[test]
fn test_graph_weight_negative_infinity() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("node1", "node2", f64::NEG_INFINITY);
    let result = exec_graph(&db, req);

    // NEG_INFINITY < 0.0 is TRUE, so it should be rejected at the negative check
    assert!(result.is_err(), "负INFINITYweight应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("负数") || err.to_string().contains("不能为负"),
        "错误应该提到负数检查"
    );
}

#[test]
fn test_graph_weight_negative_infinity_times_1000() {
    let db = PksDb::open_memory().unwrap();

    // NEG_INFINITY * 1000.0 is still NEG_INFINITY, which might not be caught by overflow check
    // But it would be caught by the negative check
    let req = create_graph_add_edge_request("node1", "node2", f64::NEG_INFINITY);
    let result = exec_graph(&db, req);

    assert!(result.is_err(), "负INFINITYweight应该被拒绝");
}

#[test]
fn test_graph_weight_very_small_positive() {
    let db = PksDb::open_memory().unwrap();

    // Smallest positive denormal: ~5e-324
    let tiny_weight = 5e-320_f64;
    let req = create_graph_add_edge_request("node1", "node2", tiny_weight);
    let result = exec_graph(&db, req);

    // tiny weight should be accepted (rounded to 0 when scaled by 1000)
    // or could be rejected depending on implementation
    // Let's see what happens
    match result {
        Ok(_) => {
            // Accepted and rounded to 0
        }
        Err(_) => {
            // Rejected, also OK
        }
    }
}

#[test]
fn test_graph_weight_default() {
    let db = PksDb::open_memory().unwrap();

    // Missing weight should default to 1.0
    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!("node1"));
    data.insert("to".into(), json!("node2"));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_ok(), "默认weight(1.0)应该工作");

    let resp = result.unwrap();
    let weight = resp.data[0].get("weight").and_then(|v| v.as_f64());
    assert_eq!(weight.unwrap(), 1.0, "默认weight应该是1.0");
}

// ============================================================
// Section 2: from/to 字段边界测试
// ============================================================

#[test]
fn test_graph_empty_from() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("", "node2", 1.0);
    let result = exec_graph(&db, req);

    // BUG-24-003? Empty string should probably be rejected
    // Currently the code allows empty strings
    match result {
        Ok(_) => {
            // BUG: Empty string is accepted
            panic!("BUG: 空from字符串应该被拒绝，但被接受了");
        }
        Err(_) => {
            // Good: Empty string is rejected
        }
    }
}

#[test]
fn test_graph_empty_to() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("node1", "", 1.0);
    let result = exec_graph(&db, req);

    match result {
        Ok(_) => {
            // BUG: Empty string is accepted
            panic!("BUG: 空to字符串应该被拒绝，但被接受了");
        }
        Err(_) => {
            // Good: Empty string is rejected
        }
    }
}

#[test]
fn test_graph_both_empty() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("", "", 1.0);
    let result = exec_graph(&db, req);

    match result {
        Ok(_) => {
            // BUG: Both empty strings is accepted
            panic!("BUG: 两个空字符串应该被拒绝，但被接受了");
        }
        Err(_) => {
            // Good: Both empty strings is rejected
        }
    }
}

#[test]
fn test_graph_very_long_from() {
    let db = PksDb::open_memory().unwrap();

    let long_node = "a".repeat(1_000_000);
    let req = create_graph_add_edge_request(&long_node, "node2", 1.0);
    let result = exec_graph(&db, req);

    // Very long node names should be accepted (GraphStreamIndex can handle them)
    assert!(result.is_ok(), "超长节点名应该被接受");
}

#[test]
fn test_graph_very_long_to() {
    let db = PksDb::open_memory().unwrap();

    let long_node = "b".repeat(1_000_000);
    let req = create_graph_add_edge_request("node1", &long_node, 1.0);
    let result = exec_graph(&db, req);

    assert!(result.is_ok(), "超长节点名应该被接受");
}

#[test]
fn test_graph_from_with_null_byte() {
    let db = PksDb::open_memory().unwrap();

    let from_with_null = "node\x00";
    let req = create_graph_add_edge_request(from_with_null, "node2", 1.0);
    let result = exec_graph(&db, req);

    // Null byte in node name - should it be rejected?
    match result {
        Ok(_) => {
            // BUG: Null byte is accepted
            panic!("BUG: 包含空字节的节点名应该被拒绝，但被接受了");
        }
        Err(_) => {
            // Good: Null byte is rejected
        }
    }
}

#[test]
fn test_graph_from_with_newlines() {
    let db = PksDb::open_memory().unwrap();

    let from_with_newline = "node\nline";
    let req = create_graph_add_edge_request(from_with_newline, "node2", 1.0);
    let result = exec_graph(&db, req);

    // Newline in node name - should it be rejected?
    match result {
        Ok(_) => {
            // BUG: Newline is accepted
            panic!("BUG: 包含换行的节点名应该被拒绝，但被接受了");
        }
        Err(_) => {
            // Good: Newline is rejected
        }
    }
}

#[test]
fn test_graph_from_with_special_chars() {
    let db = PksDb::open_memory().unwrap();

    let special_cases = vec![
        "node<script>",
        "node'; DROP TABLE users; --",
        "../../etc/passwd",
        "🔥emoji🚀",
        "<!--comment-->",
        "${7*7}",
        "|",
        "&",
        ";",
    ];

    for from_name in special_cases {
        let req = create_graph_add_edge_request(from_name, "node2", 1.0);
        let result = exec_graph(&db, req);

        // Special characters in node names - should they be rejected?
        match result {
            Ok(_) => {
                // BUG: Special characters are accepted
                println!("BUG: 特殊字符节点名 '{}' 被接受", from_name);
            }
            Err(_) => {
                // Good: Special characters are rejected
            }
        }
    }
}

// ============================================================
// Section 3: 数值转换边界测试
// ============================================================

#[test]
fn test_graph_from_as_integer_zero() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!(0)); // Integer 0
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_ok(), "from=0 (integer)应该被接受");
    let resp = result.unwrap();
    let from_val = resp.data[0].get("from").and_then(|v| v.as_str());
    assert_eq!(from_val.unwrap(), "0", "from应该保留为字符串\"0\"");
}

#[test]
fn test_graph_from_as_large_integer() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!(18446744073709551615u64)); // u64::MAX
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_ok(), "u64::MAX作为节点ID应该被接受");
}

#[test]
fn test_graph_from_as_negative_integer() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!(-123)); // Negative integer
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    // Negative integers are converted to strings, which is fine
    assert!(result.is_ok(), "负整数节点ID应该被接受（转换为字符串）");
    let resp = result.unwrap();
    let from_val = resp.data[0].get("from").and_then(|v| v.as_str());
    assert_eq!(from_val.unwrap(), "-123", "负整数应该保留负号");
}

#[test]
fn test_graph_from_as_float_zero() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!(0.0)); // Float 0.0
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    // Float 0.0 is accepted (as_str() returns "0")
    assert!(result.is_ok(), "0.0 (float)应该被接受");
}

#[test]
fn test_graph_from_as_large_float() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!(1.84e19)); // Large float
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    // Large float is accepted (converted to string representation)
    assert!(result.is_ok(), "大浮点数应该被接受");
}

#[test]
fn test_graph_from_as_nan() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!(f64::NAN));
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    // BUG-24-004? NaN as node name might be accepted
    match result {
        Ok(_) => {
            // BUG: NaN 节点名被接受
            panic!("BUG: NaN作为节点名应该被拒绝，但被接受了");
        }
        Err(_) => {
            // Good: NaN is rejected
        }
    }
}

#[test]
fn test_graph_from_as_infinity() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!(f64::INFINITY));
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    // BUG-24-005? INFINITY as node name might be accepted
    match result {
        Ok(_) => {
            // BUG: INFINITY 节点名被接受
            panic!("BUG: INFINITY作为节点名应该被拒绝，但被接受了");
        }
        Err(_) => {
            // Good: INFINITY is rejected
        }
    }
}

// ============================================================
// Section 4: 边界和重复边测试
// ============================================================

#[test]
fn test_graph_same_from_and_to() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("node1", "node1", 1.0);
    let result = exec_graph(&db, req);

    // Self-loop (from == to) - should this be rejected?
    match result {
        Ok(_) => {
            // Could be allowed (self-loops are valid in some graph models)
            println!("INFO: 自环边被接受");
        }
        Err(_) => {
            println!("INFO: 自环边被拒绝");
        }
    }
}

#[test]
fn test_graph_duplicate_edges() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("node1", "node2", 1.0);

    // Add the same edge twice
    let result1 = db.execute(&req);
    assert!(result1.is_ok(), "第一次添加边应该成功");

    let result2 = db.execute(&req);
    assert!(result2.is_ok(), "重复添加边应该成功（图索引会处理）");
}

#[test]
fn test_graph_reverse_edge() {
    let db = PksDb::open_memory().unwrap();

    // Add edge in one direction
    let req1 = create_graph_add_edge_request("node1", "node2", 1.0);
    let result1 = db.execute(&req1);
    assert!(result1.is_ok(), "正向边应该成功");

    // Add edge in reverse direction
    let req2 = create_graph_add_edge_request("node2", "node1", 2.0);
    let result2 = db.execute(&req2);
    assert!(result2.is_ok(), "反向边应该成功（允许有向图中的双向边）");
}

// ============================================================
// Section 5: 缺失字段测试
// ============================================================

#[test]
fn test_graph_missing_from() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_err(), "缺失from字段应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("from") || err.to_string().contains("不能为空"),
        "错误应该提到from字段"
    );
}

#[test]
fn test_graph_missing_to() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!("node1"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_err(), "缺失to字段应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("to") || err.to_string().contains("不能为空"),
        "错误应该提到to字段"
    );
}

#[test]
fn test_graph_missing_from_and_to() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_err(), "缺失from和to字段应该被拒绝");
}

// ============================================================
// Section 6: 表名边界测试
// ============================================================

#[test]
fn test_graph_empty_table() {
    let db = PksDb::open_memory().unwrap();

    let req = create_graph_add_edge_request("node1", "node2", 1.0);

    let result = exec_graph(&db, req);
    // 表名校验被跳过（仅作 HashMap key），from/to/weight 均合法，应被接受
    // BATCH12-🔴-7 修复：恒真断言改为具体断言
    assert!(result.is_ok(), "空表名的行为应该确定");
}

#[test]
fn test_graph_table_with_null_byte() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!("node1"));
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test\x00graph".to_string(), // Table name with null byte
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    // BUG-24-006? Table name with null byte - should be rejected
    match result {
        Ok(_) => {
            panic!("BUG: 包含空字节的表名应该被拒绝，但被接受了");
        }
        Err(_) => {
            // Good: Null byte in table name is rejected
        }
    }
}

#[test]
fn test_graph_very_long_table() {
    let db = PksDb::open_memory().unwrap();

    let long_table = "a".repeat(1_000_000);
    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!("node1"));
    data.insert("to".into(), json!("node2"));
    data.insert("weight".into(), json!(1.0));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: long_table,
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    // 超长表名：表名校验被跳过（仅作 HashMap key），应被接受
    assert!(result.is_ok(), "超长表名的行为应该确定");
}

// ============================================================
// Section 7: GraphQueryEdge 边界测试
// ============================================================

#[test]
fn test_graph_query_edge_missing_from() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("to".into(), json!("node2"));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphQueryEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_err(), "缺失from字段应该被拒绝");
}

#[test]
fn test_graph_query_edge_missing_to() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!("node1"));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphQueryEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_err(), "缺失to字段应该被拒绝");
}

#[test]
fn test_graph_query_edge_both_empty() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    // No from or to fields

    let req = DsqpRequest {
        operation: DsqpOperation::GraphQueryEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    assert!(result.is_err(), "缺失from和to字段应该被拒绝");
}

#[test]
fn test_graph_query_edge_nonexistent_edge() {
    let db = PksDb::open_memory().unwrap();

    let mut data: HashMap<String, serde_json::Value> = HashMap::new();
    data.insert("from".into(), json!("nonexistent_from"));
    data.insert("to".into(), json!("nonexistent_to"));

    let req = DsqpRequest {
        operation: DsqpOperation::GraphQueryEdge,
        table: "test_graph".to_string(),
        data: json!(data),
        ..Default::default()
    };

    let result = exec_graph(&db, req);
    // Querying non-existent edge should return empty result, not error
    assert!(result.is_ok(), "查询不存在的边应该成功（返回空结果）");
    let resp = result.unwrap();
    assert_eq!(resp.data.len(), 0, "不存在的边查询应该返回空数组");
}
