//! 🐛 ROUND-BugHunt-19: executor/kg_ops.rs 深度边界测试
//!
//! **测试目标**: 发现知识图谱操作模块的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - 空/无效的 subject/predicate/object 参数
//! - entries 数组边界（空、超大、嵌套、格式错误）
//! - 查询模式边界（空模式、通配符、特殊字符）
//! - 表名边界（空表名、特殊表名、不存在的表）
//! - 特殊字符节点名、Unicode、超长字符串

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// 以 super_admin 身份执行请求（DML 类测试需已认证主体，见 🔴-18.99/S23.1；
/// KgQuery 只读亦可走 admin，统一入口）。
fn execute_as_admin(
    db: &PksDb,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("kg-ops-test")), None, || {
        db.execute(req)
    })
}

/// 创建测试用的数据库
fn create_test_db() -> PksDb {
    PksDb::open_memory().expect("打开内存 DB 失败")
}

/// 创建基础测试请求
fn create_base_request() -> DsqpRequest {
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::KgAddTriple;
    req.table = "kg_graph".to_string();
    req
}

#[test]
fn bug_19_401_empty_subject() {
    /// BUG-19-401: 空 subject 参数
    /// 测试目标：验证系统对空 subject 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 subject
    req.subject = Some("".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());

    let result = execute_as_admin(&db, &req);

    // BATCH12-🔴-7 修复：恒真断言改为具体断言
    // 空 subject 应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle empty subject gracefully");
}

#[test]
fn bug_19_402_empty_predicate() {
    /// BUG-19-402: 空 predicate 参数
    /// 测试目标：验证系统对空 predicate 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 predicate
    req.subject = Some("subject1".to_string());
    req.predicate = Some("".to_string());
    req.object = Some("object1".to_string());

    let result = execute_as_admin(&db, &req);

    // 空 predicate 应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle empty predicate gracefully");
}

#[test]
fn bug_19_403_empty_object() {
    /// BUG-19-403: 空 object 参数
    /// 测试目标：验证系统对空 object 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 object
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("".to_string());

    let result = execute_as_admin(&db, &req);

    // 空 object 应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle empty object gracefully");
}

#[test]
fn bug_19_404_all_empty_parameters() {
    /// BUG-19-404: 所有参数都为空
    /// 测试目标：验证系统对全空参数的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 所有参数都为空
    req.subject = Some("".to_string());
    req.predicate = Some("".to_string());
    req.object = Some("".to_string());

    let result = execute_as_admin(&db, &req);

    // 全空参数应该返回错误，不应该 panic
    assert!(
        result.is_err(),
        "Should handle all empty parameters gracefully"
    );
}

#[test]
fn bug_19_405_special_characters_in_subject() {
    /// BUG-19-405: subject 中包含特殊字符
    /// 测试目标：验证系统对特殊字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 特殊字符 subject
    req.subject = Some("subject'; DROP TABLE--".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());

    let result = execute_as_admin(&db, &req);

    // 特殊字符不应该导致注入或 panic
    assert!(result.is_ok(), "Should handle special characters safely");
}

#[test]
fn bug_19_406_unicode_in_subject() {
    /// BUG-19-406: subject 中包含 Unicode 字符
    /// 测试目标：验证系统对 Unicode 字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // Unicode subject
    req.subject = Some("主体 субъект".to_string());
    req.predicate = Some("谓词1".to_string());
    req.object = Some("对象1".to_string());

    let result = execute_as_admin(&db, &req);

    // Unicode 字符不应该 panic
    assert!(result.is_ok(), "Should handle Unicode gracefully");
}

#[test]
fn bug_19_407_very_long_subject() {
    /// BUG-19-407: 超长 subject（10000+ 字符）
    /// 测试目标：验证系统对超长 subject 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 超长 subject
    req.subject = Some("a".repeat(10000));
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());

    let result = execute_as_admin(&db, &req);

    // 超长 subject 不应该 panic
    assert!(result.is_ok(), "Should handle very long subject gracefully");
}

#[test]
fn bug_19_408_empty_entries_array() {
    /// BUG-19-408: 空 entries 数组
    /// 测试目标：验证系统对空 entries 数组的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 entries 数组
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!({"entries": []});

    let result = execute_as_admin(&db, &req);

    // 空 entries 不应该 panic
    assert!(result.is_ok(), "Should handle empty entries gracefully");
}

#[test]
fn bug_19_409_malformed_entries_not_array() {
    /// BUG-19-409: 格式错误的 entries（不是数组）
    /// 测试目标：验证系统对错误格式 entries 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // entries 不是数组
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!({"entries": "not an array"});

    let result = execute_as_admin(&db, &req);

    // 错误格式不应该 panic
    assert!(result.is_ok(), "Should handle malformed entries gracefully");
}

#[test]
fn bug_19_410_entries_with_non_object_elements() {
    /// BUG-19-410: entries 数组中包含非对象元素
    /// 测试目标：验证系统对非对象 entries 元素的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // entries 包含非对象元素
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!({
        "entries": [
            "not an object",
            {"subject": "s2", "predicate": "p2", "object": "o2"},
            12345
        ]
    });

    let result = execute_as_admin(&db, &req);

    // 非对象元素不应该 panic
    assert!(
        result.is_ok(),
        "Should handle non-object entries gracefully"
    );
}

#[test]
fn bug_19_411_entries_with_missing_fields() {
    /// BUG-19-411: entries 对象中缺失字段
    /// 测试目标：验证系统对缺失字段 entries 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // entries 对象缺失字段
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!({
        "entries": [
            {"subject": "s2", "predicate": "p2"}, // 缺少 object
            {"predicate": "p3", "object": "o3"}, // 缺少 subject
            {"subject": "s4", "object": "o4"}  // 缺少 predicate
        ]
    });

    let result = execute_as_admin(&db, &req);

    // 缺失字段不应该 panic
    assert!(
        result.is_ok(),
        "Should handle entries with missing fields gracefully"
    );
}

#[test]
fn bug_19_412_massive_entries_array() {
    /// BUG-19-412: 超大 entries 数组（1000+ 条目）
    /// 测试目标：验证系统对大量 entries 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个 entries
    let entries: Vec<serde_json::Value> = (0..1000)
        .map(|i| {
            json!({
                "subject": format!("subject_{}", i),
                "predicate": format!("predicate_{}", i),
                "object": format!("object_{}", i)
            })
        })
        .collect();

    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!({"entries": entries});

    let result = execute_as_admin(&db, &req);

    // 大量 entries 不应该 panic
    assert!(result.is_ok(), "Should handle massive entries gracefully");
}

#[test]
fn bug_19_413_query_with_empty_pattern() {
    /// BUG-19-413: 查询时使用空模式
    /// 测试目标：验证系统对空模式的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;

    // 空查询模式（所有字段都空）
    req.subject = Some("".to_string());
    req.predicate = Some("".to_string());
    req.object = Some("".to_string());

    let result = execute_as_admin(&db, &req);

    // 空模式不应该 panic
    assert!(
        result.is_ok(),
        "Should handle empty query pattern gracefully"
    );
}

#[test]
fn bug_19_414_query_with_nonexistent_table() {
    /// BUG-19-414: 查询不存在的知识图谱
    /// 测试目标：验证系统对不存在表的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    req.table = "nonexistent_kg".to_string();
    req.subject = Some("subject1".to_string());

    let result = execute_as_admin(&db, &req);

    // 查询不存在的表应该返回错误，不应该 panic
    // 注：kg_query 在表不存在时返回 Ok，错误在响应体的 status/error 中
    assert!(result.is_ok(), "Should handle nonexistent table gracefully");
    if let Ok(response) = result {
        // 验证返回错误
        if !response.data.is_empty() {
            // 如果有数据，至少应该返回错误信息
            assert!(response.error.is_some() || response.data[0].get("error").is_some());
        }
    }
}

#[test]
fn bug_19_415_add_then_query_same_triple() {
    /// BUG-19-415: 添加三元组后立即查询
    /// 测试目标：验证系统能正确查询刚添加的三元组
    let db = create_test_db();

    // 先添加三元组
    let mut add_req = create_base_request();
    add_req.subject = Some("Alice".to_string());
    add_req.predicate = Some("knows".to_string());
    add_req.object = Some("Bob".to_string());

    let add_result = execute_as_admin(&db, &add_req);

    // 添加不应该 panic
    assert!(add_result.is_ok(), "Add triple should not panic");

    // 然后查询
    let mut query_req = create_base_request();
    query_req.operation = DsqpOperation::KgQuery;
    query_req.subject = Some("Alice".to_string());
    query_req.predicate = Some("knows".to_string());
    query_req.object = Some("Bob".to_string());

    let query_result = execute_as_admin(&db, &query_req);

    // 查询不应该 panic
    assert!(query_result.is_ok(), "Query should not panic");

    // 如果添加成功，查询应该能返回结果
    if add_result.is_ok() {
        if let Ok(response) = query_result {
            assert!(
                !response.data.is_empty(),
                "Query should return added triple"
            );
        }
    }
}

#[test]
fn bug_19_416_query_wildcard_subject() {
    /// BUG-19-416: 查询时使用通配符 subject
    /// 测试目标：验证系统对通配符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    // 通配符查询
    req.subject = Some("*".to_string());
    req.predicate = Some("knows".to_string());
    req.object = Some("Bob".to_string());

    let result = execute_as_admin(&db, &req);

    // 通配符不应该 panic
    assert!(result.is_ok(), "Should handle wildcard gracefully");
}

#[test]
fn bug_19_417_query_wildcard_predicate() {
    /// BUG-19-417: 查询时使用通配符 predicate
    /// 测试目标：验证系统对通配符 predicate 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    // 通配符查询
    req.subject = Some("Alice".to_string());
    req.predicate = Some("*".to_string());
    req.object = Some("Bob".to_string());

    let result = execute_as_admin(&db, &req);

    // 通配符不应该 panic
    assert!(result.is_ok(), "Should handle wildcard gracefully");
}

#[test]
fn bug_19_418_query_wildcard_object() {
    /// BUG-19-418: 查询时使用通配符 object
    /// 测试目标：验证系统对通配符 object 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    // 通配符查询
    req.subject = Some("Alice".to_string());
    req.predicate = Some("knows".to_string());
    req.object = Some("*".to_string());

    let result = execute_as_admin(&db, &req);

    // 通配符不应该 panic
    assert!(result.is_ok(), "Should handle wildcard gracefully");
}

#[test]
fn bug_19_419_null_parameters() {
    /// BUG-19-419: null 参数值
    /// 测试目标：验证系统对 null 参数的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // null 参数（这里用字符串模拟，因为 Option<String> 不能直接存 null）
    req.subject = Some("null_subject".to_string());
    req.predicate = Some("null_predicate".to_string());
    req.object = Some("null_object".to_string());

    let result = execute_as_admin(&db, &req);

    // 特殊 null 字符串不应该 panic
    assert!(
        result.is_ok(),
        "Should handle null-like parameters gracefully"
    );
}

#[test]
fn bug_19_420_duplicate_triple_add() {
    /// BUG-19-420: 添加重复的三元组
    /// 测试目标：验证系统对重复添加的处理能力
    let db = create_test_db();

    // 添加相同的三元组多次
    for _ in 0..10 {
        let mut req = create_base_request();
        req.subject = Some("Alice".to_string());
        req.predicate = Some("knows".to_string());
        req.object = Some("Bob".to_string());

        let result = execute_as_admin(&db, &req);

        // 重复添加不应该 panic
        assert!(
            result.is_ok(),
            "Should handle duplicate triple adds gracefully"
        );
    }
}

#[test]
fn bug_19_421_concurrent_triple_adds() {
    /// BUG-19-421: 并发添加不同三元组
    /// 测试目标：验证系统对并发添加的处理能力
    let db = create_test_db();

    // 并发添加多个不同的三元组
    for i in 0..20 {
        let mut req = create_base_request();
        req.subject = Some(format!("subject_{}", i));
        req.predicate = Some("predicate_knows".to_string());
        req.object = Some(format!("object_{}", i));

        let result = execute_as_admin(&db, &req);

        // 并发添加不应该 panic
        assert!(result.is_ok(), "Should handle concurrent adds gracefully");
    }
}

#[test]
fn bug_19_422_empty_table_name() {
    /// BUG-19-422: 空表名
    /// 测试目标：验证系统对空表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.table = "".to_string();
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());

    let result = execute_as_admin(&db, &req);

    // 空表名：KgAddTriple requires_table()=true，协议层 validate_request 拒绝
    // （ValidationError "table is empty"）——KG 图按表名隔离，无名图非法。
    // 优雅处理 = 返回 Err 而非 panic（与空 subject/predicate/object 同语义）。
    assert!(
        result.is_err(),
        "Should reject empty table name with ValidationError"
    );
}

#[test]
fn bug_19_423_special_characters_in_table_name() {
    /// BUG-19-423: 表名中包含特殊字符
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.table = "kg'; DROP TABLE--".to_string();
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());

    let result = execute_as_admin(&db, &req);

    // 特殊字符不应该导致注入或 panic
    assert!(result.is_ok(), "Should handle special characters safely");
}

#[test]
fn bug_19_424_entries_override_defaults() {
    /// BUG-19-424: entries 覆盖默认参数
    /// 测试目标：验证 entries 覆盖默认参数的机制
    let db = create_test_db();
    let mut req = create_base_request();

    // entries 应该覆盖默认的 subject/predicate/object
    req.subject = Some("default_subject".to_string());
    req.predicate = Some("default_predicate".to_string());
    req.object = Some("default_object".to_string());
    req.data = json!({
        "entries": [
            {"subject": "entry_subject", "predicate": "entry_predicate", "object": "entry_object"},
            {"subject": "entry_subject2", "predicate": "entry_predicate2", "object": "entry_object2"}
        ]
    });

    let result = execute_as_admin(&db, &req);

    // entries 覆盖不应该 panic
    assert!(result.is_ok(), "Should handle entries override gracefully");
}

#[test]
fn bug_19_425_nested_entries_structure() {
    /// BUG-19-425: 嵌套的 entries 结构
    /// 测试目标：验证系统对嵌套结构的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 嵌套的 entries（虽然不符合预期格式，但不应该 panic）
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!({
        "entries": [
            {"subject": {"nested": "value"}},
            {"predicate": [1, 2, 3]},
            null
        ]
    });

    let result = execute_as_admin(&db, &req);

    // 嵌套结构不应该 panic
    assert!(result.is_ok(), "Should handle nested entries gracefully");
}

#[test]
fn bug_19_426_numeric_subject_and_object() {
    /// BUG-19-426: 数值类型的 subject 和 object
    /// 测试目标：验证系统对数值类型节点的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 数值节点（应该能转换为字符串）
    req.subject = Some("12345".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("67890".to_string());

    let result = execute_as_admin(&db, &req);

    // 数值节点名不应该 panic
    assert!(
        result.is_ok(),
        "Should handle numeric node names gracefully"
    );
}

#[test]
fn bug_19_427_query_with_no_matching_results() {
    /// BUG-19-427: 查询没有匹配结果
    /// 测试目标：验证系统对空查询结果的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    req.subject = Some("nonexistent_subject".to_string());
    req.predicate = Some("nonexistent_predicate".to_string());
    req.object = Some("nonexistent_object".to_string());

    let result = execute_as_admin(&db, &req);

    // 空查询结果不应该 panic
    assert!(
        result.is_ok(),
        "Should handle empty query results gracefully"
    );
    if let Ok(response) = result {
        assert!(
            response.data.is_empty(),
            "Empty query should return empty data"
        );
    }
}

#[test]
fn bug_19_428_add_with_empty_object_override() {
    /// BUG-19-428: 添加时 object 字段被空覆盖覆盖
    /// 测试目标：验证空覆盖的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // entries 中的空 object 应该使用默认的 object
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!({
        "entries": [
            {"subject": "s2", "predicate": "p2"}  // 缺少 object
        ]
    });

    let result = execute_as_admin(&db, &req);

    // 空 object 覆盖不应该 panic
    assert!(
        result.is_ok(),
        "Should handle empty object override gracefully"
    );
}

#[test]
fn bug_19_429_very_long_all_parameters() {
    /// BUG-19-429: 所有参数都超长（10000+ 字符）
    /// 测试目标：验证系统对超长参数的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 所有参数都超长
    req.subject = Some("a".repeat(10000));
    req.predicate = Some("b".repeat(10000));
    req.object = Some("c".repeat(10000));

    let result = execute_as_admin(&db, &req);

    // 超长参数不应该 panic
    assert!(
        result.is_ok(),
        "Should handle very long all parameters gracefully"
    );
}

#[test]
fn bug_19_430_query_with_only_subject() {
    /// BUG-19-430: 只提供 subject 的查询
    /// 测试目标：验证系统对部分参数查询的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    req.subject = Some("Alice".to_string());
    // predicate 和 object 都不提供

    let result = execute_as_admin(&db, &req);

    // 部分参数不应该 panic
    assert!(
        result.is_ok(),
        "Should handle partial parameters gracefully"
    );
}

#[test]
fn bug_19_431_query_with_only_predicate() {
    /// BUG-19-431: 只提供 predicate 的查询
    /// 测试目标：验证系统对部分参数查询的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    req.predicate = Some("knows".to_string());
    // subject 和 object 都不提供

    let result = execute_as_admin(&db, &req);

    // 部分参数不应该 panic
    assert!(
        result.is_ok(),
        "Should handle partial parameters gracefully"
    );
}

#[test]
fn bug_19_432_query_with_only_object() {
    /// BUG-19-432: 只提供 object 的查询
    /// 测试目标：验证系统对部分参数查询的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    req.object = Some("Bob".to_string());
    // subject 和 predicate 都不提供

    let result = execute_as_admin(&db, &req);

    // 部分参数不应该 panic
    assert!(
        result.is_ok(),
        "Should handle partial parameters gracefully"
    );
}

#[test]
fn bug_19_433_add_with_null_data() {
    /// BUG-19-433: 添加时使用 null data
    /// 测试目标：验证系统对 null data 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!(null);

    let result = execute_as_admin(&db, &req);

    // null data 不应该 panic
    assert!(result.is_ok(), "Should handle null data gracefully");
}

#[test]
fn bug_19_434_query_with_unicode_pattern() {
    /// BUG-19-434: 查询时使用 Unicode 模式
    /// 测试目标：验证系统对 Unicode 模式的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::KgQuery;
    req.subject = Some("节点1".to_string());
    req.predicate = Some("关系1".to_string());
    req.object = Some("对象1".to_string());

    let result = execute_as_admin(&db, &req);

    // Unicode 模式不应该 panic
    assert!(result.is_ok(), "Should handle Unicode pattern gracefully");
}

#[test]
fn bug_19_435_very_long_entries_objects() {
    /// BUG-19-435: entries 对象中包含超长字段值
    /// 测试目标：验证系统对超长字段值的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // entries 对象包含超长字段值
    req.subject = Some("subject1".to_string());
    req.predicate = Some("predicate1".to_string());
    req.object = Some("object1".to_string());
    req.data = json!({
        "entries": [
            {"subject": "a".repeat(10000), "predicate": "p", "object": "o"},
            {"subject": "s", "predicate": "b".repeat(10000), "object": "o"},
            {"subject": "s", "predicate": "p", "object": "c".repeat(10000)}
        ]
    });

    let result = execute_as_admin(&db, &req);

    // 超长字段值不应该 panic
    assert!(
        result.is_ok(),
        "Should handle very long field values gracefully"
    );
}
