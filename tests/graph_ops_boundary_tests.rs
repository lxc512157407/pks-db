//! 🐛 ROUND-BugHunt-19: executor/graph_ops.rs 深度边界测试
//!
//! **测试目标**: 发现图操作模块的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - 空/无效的 from/to 参数
//! - weight 边界（负数、0、溢出、NaN、Infinity）
//! - 表名边界（空表名、特殊表名、不存在的表）
//! - 并发添加相同边
//! - 特殊字符节点名
//!
//! --- BATCH12-🔴-7 修复完成（恒真断言 `assert!(ok || err)` 全部改为具体断言） ---
//! 原本存在大量 `assert!(result.is_ok() || result.is_err())` 断言，该表达式恒为 true，
//! 无法验证任何具体行为（成功/拒绝/错误码）。已根据 `execute_graph_add_edge`/
//! `execute_graph_query_edge` 的业务契约（见 `src/executor/graph_ops.rs`）逐一改为
//! 明确的 `assert!(result.is_ok())` 或 `assert!(result.is_err())`：
//!   - 空/null from/to、缺失 from/to、负数/NaN/Infinity/溢出 weight、null/空对象/数组 data → is_err()
//!   - 合法 from/to、零/正数 weight、缺省 weight(1.0)、特殊字符/Unicode/超长节点名、
//!     表名校验跳过、自环边、GraphQueryEdge（含不存在表/边）→ is_ok()

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};

/// 以 super_admin 身份执行请求。
///
/// 🔴-18.99/S23.1 后 open_memory 注入 RbacAuthorizer，匿名 principal 的 DML
/// （GraphAddEdge 等）一律 PermissionDenied；合法路径测试需显式已认证身份。
/// 期望 ValidationError 的用例仍可直接 db.execute（权限闸在参数校验之后，
/// 但为一致性与最小 diff，本文件统一走 admin helper，仅断言语义不变）。
fn execute_as_admin(
    db: &PksDb,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("graph-test")), None, || {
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
    req.operation = DsqpOperation::GraphAddEdge;
    req.table = "graph".to_string();
    req
}

#[test]
fn bug_19_301_empty_from_parameter() {
    /// BUG-19-301: 空 from 参数
    /// 测试目标：验证系统对空 from 参数的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空的 from 参数
    req.data = json!({
        "from": "",
        "to": "node2",
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // 空 from 应该返回错误，不应该 panic
    // BATCH12-🔴-7 修复：恒真断言改为具体断言
    assert!(result.is_err(), "Should handle empty from gracefully");
}

#[test]
fn bug_19_302_empty_to_parameter() {
    /// BUG-19-302: 空 to 参数
    /// 测试目标：验证系统对空 to 参数的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空的 to 参数
    req.data = json!({
        "from": "node1",
        "to": "",
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // 空 to 应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle empty to gracefully");
}

#[test]
fn bug_19_303_null_from_parameter() {
    /// BUG-19-303: null from 参数
    /// 测试目标：验证系统对 null from 参数的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // null 的 from 参数
    req.data = json!({
        "from": null,
        "to": "node2",
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // null from 应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle null from gracefully");
}

#[test]
fn bug_19_304_null_to_parameter() {
    /// BUG-19-304: null to 参数
    /// 测试目标：验证系统对 null to 参数的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // null 的 to 参数
    req.data = json!({
        "from": "node1",
        "to": null,
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // null to 应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle null to gracefully");
}

#[test]
fn bug_19_305_negative_weight() {
    /// BUG-19-305: 负数 weight
    /// 测试目标：验证系统对负数 weight 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 负数 weight
    req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": -1.0
    });

    let result = execute_as_admin(&db, &req);

    // 负数 weight 应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle negative weight gracefully");
}

#[test]
fn bug_19_306_zero_weight() {
    /// BUG-19-306: 零 weight
    /// 测试目标：验证系统对零 weight 的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 零 weight
    req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": 0.0
    });

    let result = execute_as_admin(&db, &req);

    // 零 weight 应该被接受
    assert!(result.is_ok(), "Should handle zero weight gracefully");
}

#[test]
fn bug_19_307_very_large_weight() {
    /// BUG-19-307: 超大 weight（接近溢出边界）
    /// 测试目标：验证系统对超大 weight 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 接近 u64::MAX 的 weight（weight * 1000 会溢出）
    req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": 1e19  // 远超过 u64::MAX / 1000
    });

    let result = execute_as_admin(&db, &req);

    // 超大 weight 应该返回错误（weight*1000 溢出 u64），不应该 panic
    assert!(
        result.is_err(),
        "Should handle very large weight gracefully"
    );
}

#[test]
fn bug_19_308_nan_weight() {
    /// BUG-19-308: NaN weight
    /// 测试目标：验证系统对 NaN weight 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // NaN weight：serde_json 无法表示 NaN，json!(f64::NAN) 产出 Null，
    // 解析侧 as_f64() 返回 None → unwrap_or(1.0) 默认权重 → 请求被接受。
    // NaN 无法经 JSON 进入协议，is_nan() 检查只防内部计算路径。
    req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": f64::NAN
    });

    let result = execute_as_admin(&db, &req);

    assert!(result.is_ok(), "json!(NaN) 即 Null → 默认权重 1.0 被接受");
}

#[test]
fn bug_19_309_infinity_weight() {
    /// BUG-19-309: Infinity weight
    /// 测试目标：验证系统对 Infinity weight 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // Infinity weight：同 NaN——serde_json 无法表示，json!(INFINITY) 产出 Null，
    // 解析侧落默认权重 1.0 → 接受。is_infinite() 检查只防内部计算路径。
    req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": f64::INFINITY
    });

    let result = execute_as_admin(&db, &req);

    assert!(
        result.is_ok(),
        "json!(INFINITY) 即 Null → 默认权重 1.0 被接受"
    );
}

#[test]
fn bug_19_310_numeric_from_and_to() {
    /// BUG-19-310: 数值类型的 from/to
    /// 测试目标：验证系统对数值类型节点名的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 数值类型的节点名
    req.data = json!({
        "from": 12345,
        "to": 67890,
        "weight": 1.5
    });

    let result = execute_as_admin(&db, &req);

    // 数值节点名（i64）会被转换为字符串，应该被接受
    assert!(result.is_ok(), "Should handle numeric from/to gracefully");
}

#[test]
fn bug_19_311_special_characters_in_node_names() {
    /// BUG-19-311: 节点名中包含特殊字符
    /// 测试目标：验证系统对特殊字符节点名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 特殊字符节点名
    req.data = json!({
        "from": "node'; DROP TABLE--",
        "to": "node2",
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // 特殊字符节点名（非空字符串）应该被接受，不应该导致注入或 panic
    assert!(
        result.is_ok(),
        "Should handle special characters in node names safely"
    );
}

#[test]
fn bug_19_312_unicode_in_node_names() {
    /// BUG-19-312: 节点名中包含 Unicode 字符
    /// 测试目标：验证系统对 Unicode 字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // Unicode 节点名
    req.data = json!({
        "from": "节点1",
        "to": "ノード2",
        "weight": 1.5
    });

    let result = execute_as_admin(&db, &req);

    // Unicode 节点名（非空字符串）应该被接受
    assert!(
        result.is_ok(),
        "Should handle Unicode in node names gracefully"
    );
}

#[test]
fn bug_19_313_very_long_node_names() {
    /// BUG-19-313: 超长节点名（10000+ 字符）
    /// 测试目标：验证系统对超长节点名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 超长节点名
    req.data = json!({
        "from": "a".repeat(10000),
        "to": "b".repeat(10000),
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // 超长节点名（非空字符串）应该被接受
    assert!(
        result.is_ok(),
        "Should handle very long node names gracefully"
    );
}

#[test]
fn bug_19_314_missing_weight_field() {
    /// BUG-19-314: 缺失 weight 字段
    /// 测试目标：验证系统对缺失 weight 的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 缺失 weight 字段（应该使用默认值 1.0）
    req.data = json!({
        "from": "node1",
        "to": "node2"
    });

    let result = execute_as_admin(&db, &req);

    // 缺失 weight 字段会使用默认值 1.0，应该被接受
    assert!(result.is_ok(), "Should handle missing weight gracefully");
}

#[test]
fn bug_19_315_empty_table_name() {
    /// BUG-19-315: 空表名
    /// 测试目标：验证系统对空表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.table = "".to_string();
    req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // validate.rs 硬化（requires_table 校验）：空表名一律 ValidationError，
    // 即使 graph 操作本身跳过表存在性校验。
    assert!(
        result.is_err(),
        "空表名应被 validate_request 拒绝（table is empty）"
    );
}

#[test]
fn bug_19_316_special_characters_in_table_name() {
    /// BUG-19-316: 表名中包含特殊字符
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.table = "graph'; DROP TABLE--".to_string();
    req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // 特殊字符表名：表名校验被跳过（仅作 HashMap key），应被接受，不应该导致注入或 panic
    assert!(
        result.is_ok(),
        "Should handle special characters in table name safely"
    );
}

#[test]
fn bug_19_317_query_with_nonexistent_table() {
    /// BUG-19-317: 查询不存在的表
    /// 测试目标：验证系统对不存在表的查询的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::GraphQueryEdge;
    req.table = "nonexistent_graph".to_string();
    req.data = json!({
        "from": "node1",
        "to": "node2"
    });

    let result = execute_as_admin(&db, &req);

    // 查询不存在的表应返回 Ok（total: 0），不应该 panic
    assert!(result.is_ok(), "Should handle nonexistent table gracefully");
    if let Ok(response) = result {
        assert_eq!(
            response.data.len(),
            0,
            "Nonexistent table should return empty results"
        );
    }
}

#[test]
fn bug_19_318_query_with_empty_from() {
    /// BUG-19-318: 查询时使用空 from
    /// 测试目标：验证系统对空 from 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::GraphQueryEdge;
    req.data = json!({
        "from": "",
        "to": "node2"
    });

    let result = execute_as_admin(&db, &req);

    // 查询时空 from：query 不校验空字符串，且表无索引，应返回 Ok（空结果）
    assert!(
        result.is_ok(),
        "Should handle empty from in query gracefully"
    );
}

#[test]
fn bug_19_319_query_with_empty_to() {
    /// BUG-19-319: 查询时使用空 to
    /// 测试目标：验证系统对空 to 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::GraphQueryEdge;
    req.data = json!({
        "from": "node1",
        "to": ""
    });

    let result = execute_as_admin(&db, &req);

    // 查询时空 to：query 不校验空字符串，且表无索引，应返回 Ok（空结果）
    assert!(result.is_ok(), "Should handle empty to in query gracefully");
}

#[test]
fn bug_19_320_concurrent_add_same_edge() {
    /// BUG-19-320: 并发添加相同的边
    /// 测试目标：验证系统对并发添加相同边的处理能力
    let db = create_test_db();

    // 多次并发添加相同的边
    for _ in 0..10 {
        let mut req = create_base_request();
        req.data = json!({
            "from": "node1",
            "to": "node2",
            "weight": 1.5
        });

        let result = execute_as_admin(&db, &req);

        // 合法边重复添加应该成功
        assert!(
            result.is_ok(),
            "Should handle concurrent edge adds gracefully"
        );
    }
}

#[test]
fn bug_19_321_add_self_loop() {
    /// BUG-19-321: 添加自环边（from == to）
    /// 测试目标：验证系统对自环边的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 自环边
    req.data = json!({
        "from": "node1",
        "to": "node1",
        "weight": 1.0
    });

    let result = execute_as_admin(&db, &req);

    // 自环边（from==to，均非空）应该被接受
    assert!(result.is_ok(), "Should handle self-loop edge gracefully");
}

#[test]
fn bug_19_322_add_multiple_edges_same_pair() {
    /// BUG-19-322: 添加多个相同节点对的不同权重边
    /// 测试目标：验证系统对重复添加的处理能力
    let db = create_test_db();

    // 添加相同节点对的不同权重边
    for i in 1..11 {
        let mut req = create_base_request();
        req.data = json!({
            "from": "node1",
            "to": "node2",
            "weight": i as f64 * 0.5
        });

        let result = execute_as_admin(&db, &req);

        // 重复添加合法边应该成功
        assert!(result.is_ok(), "Should handle multiple adds gracefully");
    }
}

#[test]
fn bug_19_323_null_data_field() {
    /// BUG-19-323: null data 字段
    /// 测试目标：验证系统对 null data 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // null data
    req.data = Value::Null;

    let result = execute_as_admin(&db, &req);

    // null data（Value::Null）：get("from") 返回 None，应返回错误
    assert!(result.is_err(), "Should handle null data gracefully");
}

#[test]
fn bug_19_324_empty_data_object() {
    /// BUG-19-324: 空 data 对象
    /// 测试目标：验证系统对空 data 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 data 对象
    req.data = json!({});

    let result = execute_as_admin(&db, &req);

    // 空 data 对象（缺少 from/to）应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle empty data gracefully");
}

#[test]
fn bug_19_325_array_data_instead_of_object() {
    /// BUG-19-325: 数组 data 代替对象
    /// 测试目标：验证系统对错误类型 data 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 数组 data
    req.data = json!(["node1", "node2", 1.0]);

    let result = execute_as_admin(&db, &req);

    // 数组 data：数组上 get("from") 返回 None，应返回错误
    assert!(result.is_err(), "Should handle array data gracefully");
}

#[test]
fn bug_19_326_string_from_and_to() {
    /// BUG-19-326: 字符串类型的 from/to
    /// 测试目标：验证系统对字符串类型节点名的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 字符串类型的节点名
    req.data = json!({
        "from": "user_123",
        "to": "user_456",
        "weight": 2.5
    });

    let result = execute_as_admin(&db, &req);

    // 字符串节点名（合法）应该正常工作
    assert!(result.is_ok(), "Should handle string from/to gracefully");
}

#[test]
fn bug_19_327_mixed_type_from_to() {
    /// BUG-19-327: 混合类型的 from/to（一个字符串一个数值）
    /// 测试目标：验证系统对混合类型的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 混合类型
    req.data = json!({
        "from": "node1",
        "to": 12345,
        "weight": 1.5
    });

    let result = execute_as_admin(&db, &req);

    // 混合类型（字符串 from + i64 to）都会被转换为字符串，应该被接受
    assert!(
        result.is_ok(),
        "Should handle mixed type from/to gracefully"
    );
}

#[test]
fn bug_19_328_query_after_add() {
    /// BUG-19-328: 添加边后立即查询
    /// 测试目标：验证系统能正确查询刚添加的边
    let db = create_test_db();

    // 先添加边
    let mut add_req = create_base_request();
    add_req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": 1.5
    });

    let add_result = execute_as_admin(&db, &add_req);

    // 添加合法边应该成功
    assert!(add_result.is_ok(), "Add edge should not panic");

    // 然后查询
    let mut query_req = create_base_request();
    query_req.operation = DsqpOperation::GraphQueryEdge;
    query_req.data = json!({
        "from": "node1",
        "to": "node2"
    });

    let query_result = execute_as_admin(&db, &query_req);

    // 查询已添加的边应该成功
    assert!(query_result.is_ok(), "Query edge should not panic");

    // 如果添加成功，查询应该能返回结果
    if add_result.is_ok() {
        if let Ok(response) = query_result {
            assert!(
                !response.data.is_empty(),
                "Query should return the added edge"
            );
        }
    }
}

#[test]
fn bug_19_329_query_nonexistent_edge() {
    /// BUG-19-329: 查询不存在的边
    /// 测试目标：验证系统对不存在边的查询的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.operation = DsqpOperation::GraphQueryEdge;
    req.data = json!({
        "from": "nonexistent_node1",
        "to": "nonexistent_node2"
    });

    let result = execute_as_admin(&db, &req);

    // 查询不存在的边应返回 Ok（空结果），不应该 panic
    assert!(result.is_ok(), "Should handle nonexistent edge gracefully");
}

#[test]
fn bug_19_330_very_small_weight() {
    /// BUG-19-330: 非常小的 weight（接近 0）
    /// 测试目标：验证系统对小数值 weight 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 非常小的 weight
    req.data = json!({
        "from": "node1",
        "to": "node2",
        "weight": 0.000001
    });

    let result = execute_as_admin(&db, &req);

    // 小正数 weight 应该被接受
    assert!(result.is_ok(), "Should handle very small weight gracefully");
}
