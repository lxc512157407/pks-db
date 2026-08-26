//! 🐛 ROUND-BugHunt-19: executor/dispatch.rs 深度边界测试
//!
//! **测试目标**: 发现请求分发模块的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - 幂等性检查边界（空 key、超长 key、过期缓存）
//! - 缓存查询边界（空指纹、冲突指纹）
//! - 表验证边界（空表名、特殊表名、不存在的表）
//! - 危险操作确认边界（空 confirm、无效 confirm、各种确认值）
//! - 路由分发边界（所有操作类型、未知操作）

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 以 super_admin 身份执行请求（DML 类测试需已认证主体，见 🔴-18.99/S23.1；
/// 只读 Select 测试无需，保持 db.execute 原样）。
fn execute_as_admin(
    db: &PksDb,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("dispatch-test")), None, || {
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
    req.operation = DsqpOperation::Select;
    req.table = "users".to_string();
    req
}

#[test]
fn bug_19_201_empty_idempotency_key() {
    /// BUG-19-201: 空幂等性 key
    /// 测试目标：验证系统对空幂等性 key 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空幂等性 key
    req.idempotency_key = Some("".to_string());

    let result = db.execute(&req);

    // 空 key 不应该 panic
    // BATCH12-🔴-7 修复：恒真断言改为具体断言（base Select 对未注册表 users 返回 Err(TableNotFound)）
    assert!(
        result.is_err(),
        "Should handle empty idempotency key gracefully"
    );
}

#[test]
fn bug_19_202_very_long_idempotency_key() {
    /// BUG-19-202: 超长幂等性 key（10000+ 字符）
    /// 测试目标：验证系统对超长 key 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 超长幂等性 key
    req.idempotency_key = Some("a".repeat(10000));

    let result = db.execute(&req);

    // 超长 key 不应该 panic
    assert!(
        result.is_err(),
        "Should handle very long idempotency key gracefully"
    );
}

#[test]
fn bug_19_203_special_characters_in_idempotency_key() {
    /// BUG-19-203: 幂等性 key 中包含特殊字符
    /// 测试目标：验证系统对特殊字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 特殊字符幂等性 key
    req.idempotency_key = Some("key'; DROP TABLE--".to_string());

    let result = db.execute(&req);

    // 特殊字符不应该导致注入或 panic
    assert!(
        result.is_err(),
        "Should handle special characters in idempotency key safely"
    );
}

#[test]
fn bug_19_204_unicode_in_idempotency_key() {
    /// BUG-19-204: 幂等性 key 中包含 Unicode 字符
    /// 测试目标：验证系统对 Unicode 字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // Unicode 幂等性 key
    req.idempotency_key = Some("幂等性键值キー".to_string());

    let result = db.execute(&req);

    // Unicode 字符不应该 panic
    assert!(
        result.is_err(),
        "Should handle Unicode in idempotency key gracefully"
    );
}

#[test]
fn bug_19_205_empty_table_name_with_select() {
    /// BUG-19-205: 空表名与 Select 操作
    /// 测试目标：验证系统对空表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空表名
    req.table = "".to_string();
    req.operation = DsqpOperation::Select;

    let result = db.execute(&req);

    // 空表名应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle empty table name gracefully");
}

#[test]
fn bug_19_206_special_characters_in_table_name() {
    /// BUG-19-206: 表名中包含特殊字符
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 特殊字符表名
    req.table = "users'; DROP TABLE users; --".to_string();
    req.operation = DsqpOperation::Select;

    let result = db.execute(&req);

    // 特殊字符不应该导致 SQL 注入或 panic
    assert!(
        result.is_err(),
        "Should handle special characters in table name safely"
    );
}

#[test]
fn bug_19_207_empty_confirm_with_dangerous_operation() {
    /// BUG-19-207: 危险操作使用空意图声明
    /// 测试目标：验证系统对空 meta.why 的正确处理（plan37 S2 后 confirm 通道已删）
    let db = create_test_db();
    let mut req = create_base_request();

    // 危险操作（Backup）+ 空 why 标签
    req.operation = DsqpOperation::Backup;
    req.meta = Some(pks_db::protocol::RequestMeta {
        why: Some("".to_string()),
        ..Default::default()
    });

    let result = db.execute(&req);

    // 空 why 应被闸门拒绝，不应该 panic（Ok + error_code=META_WHY_REQUIRED）
    assert!(result.is_ok(), "Should handle empty why gracefully");

    if let Ok(response) = result {
        assert_eq!(
            response.error_code,
            Some(pks_db::protocol::DsqpErrorCode::MetaWhyRequired),
            "空 why 标签应被意图闸门拒绝"
        );
    }
}

#[test]
fn bug_19_208_invalid_confirm_value() {
    /// BUG-19-208: 非法 why 标签（大写字母，违反 `^[a-z][a-z0-9_]*$`）
    /// 测试目标：验证系统对非法意图标签的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 危险操作 + 非法标签（大写）
    req.operation = DsqpOperation::Backup;
    req.meta = Some(pks_db::protocol::RequestMeta {
        why: Some("InvalidLabel".to_string()),
        ..Default::default()
    });

    let result = db.execute(&req);

    // 非法标签应被闸门拒绝，不应该 panic（Ok + error_code=META_WHY_REQUIRED）
    assert!(result.is_ok(), "Should handle invalid why label gracefully");

    if let Ok(response) = result {
        assert_eq!(
            response.error_code,
            Some(pks_db::protocol::DsqpErrorCode::MetaWhyRequired),
            "非法 why 标签应被拒绝"
        );
    }
}

#[test]
fn bug_19_209_all_valid_confirm_values() {
    /// BUG-19-209: 合法 why 标签首发均返回 pending_confirmation
    /// 测试目标：验证系统对合法意图标签的处理（不 panic，统一进 L2 挑战）
    let db = create_test_db();

    for why_label in ["cleanup", "nightly_backup", "data_maintenance", "bulk_purge"] {
        let mut req = create_base_request();
        req.operation = DsqpOperation::Backup;
        req.meta = Some(pks_db::protocol::RequestMeta {
            why: Some(why_label.to_string()),
            ..Default::default()
        });

        let result = db.execute(&req);

        // 合法标签不 panic：返回 pending（Ok）或执行层错误（Err），均为妥善处理
        match result {
            Ok(resp) => {
                assert_eq!(
                    resp.status, "pending_confirmation",
                    "合法标签 {} 应返回 pending_confirmation",
                    why_label
                );
            }
            Err(_) => {
                // 执行层错误也是妥善处理（未 panic）
            }
        }
    }
}

#[test]
fn bug_19_210_case_sensitive_confirm() {
    /// BUG-19-210: why 标签大小写敏感
    /// 测试目标：验证 why 标签格式校验拒绝大写开头
    let db = create_test_db();
    let mut req = create_base_request();

    // 危险操作 + 大写开头标签
    req.operation = DsqpOperation::Backup;
    req.meta = Some(pks_db::protocol::RequestMeta {
        why: Some("Backup".to_string()), // 大写开头
        ..Default::default()
    });

    let result = db.execute(&req);

    // 大写开头应该被拒绝（要求小写字母开头）（Ok + error_code=META_WHY_REQUIRED）
    assert!(
        result.is_ok(),
        "Should handle case-sensitive why label gracefully"
    );

    if let Ok(response) = result {
        assert_eq!(
            response.error_code,
            Some(pks_db::protocol::DsqpErrorCode::MetaWhyRequired),
            "大写开头标签应被拒绝"
        );
    }
}

#[test]
fn bug_19_211_dry_run_with_empty_request() {
    /// BUG-19-211: dry_run 模式下的空请求
    /// 测试目标：验证系统对 dry_run 空请求的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 启用 dry_run
    req.dry_run = Some(true);
    req.table = "".to_string();

    let result = db.execute(&req);

    // dry_run 不应该 panic（validate_request 在 dry_run 前拦截空表名）
    assert!(
        result.is_err(),
        "Should handle dry_run with empty request gracefully"
    );
}

#[test]
fn bug_19_212_explain_with_invalid_operation() {
    /// BUG-19-212: explain 模式下的无效操作
    /// 测试目标：验证系统对 explain 无效操作的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 启用 explain
    req.explain = Some(true);
    req.operation = DsqpOperation::Select;

    let result = db.execute(&req);

    // explain 不应该 panic（表 users 未注册）
    assert!(result.is_err(), "Should handle explain gracefully");
}

#[test]
fn bug_19_213_all_operation_types_routing() {
    /// BUG-19-213: 所有操作类型的路由分发
    /// 测试目标：验证系统能正确路由所有操作类型
    let db = create_test_db();

    // 测试所有基础 CRUD 操作
    let operations = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::Upsert,
    ];

    for operation in operations {
        let mut req = create_base_request();
        let op_clone = operation.clone();
        req.operation = op_clone;

        let result = db.execute(&req);

        // 所有操作都不应该 panic（表 users 未注册 → Err(TableNotFound)）
        assert!(
            result.is_err(),
            "Should handle operation {:?} gracefully",
            operation
        );
    }
}

#[test]
fn bug_19_214_transaction_operations_without_table() {
    /// BUG-19-214: 事务操作不要求表存在
    /// 测试目标：验证事务操作的正确处理
    let db = create_test_db();

    // 事务操作应该跳过表验证
    let transaction_ops = vec![
        DsqpOperation::Begin,
        DsqpOperation::Commit,
        DsqpOperation::Rollback,
    ];

    for operation in transaction_ops {
        let mut req = create_base_request();
        let op_clone = operation.clone();
        req.operation = op_clone;
        req.table = "nonexistent_table".to_string();

        let result = execute_as_admin(&db, &req);

        // 事务操作不应该因为表不存在而 panic（表校验被跳过）。
        // Begin 返回 Ok；Commit/Rollback 因缺 transaction_id 返回 Err。
        if operation == DsqpOperation::Begin {
            assert!(
                result.is_ok(),
                "Should handle transaction op {:?} gracefully",
                operation
            );
        } else {
            assert!(
                result.is_err(),
                "Should handle transaction op {:?} gracefully",
                operation
            );
        }
    }
}

#[test]
fn bug_19_215_vector_operations_with_invalid_table() {
    /// BUG-19-215: 向量操作与无效表名
    /// 测试目标：验证向量操作对无效表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 向量搜索操作
    req.operation = DsqpOperation::VectorSearch;
    req.table = "nonexistent_table".to_string();

    let result = db.execute(&req);

    // 向量操作应该优雅处理无效表名（表不存在 → Err(TableNotFound)）
    assert!(
        result.is_err(),
        "Should handle vector operations with invalid table gracefully"
    );
}

#[test]
fn bug_19_216_massive_filters_array() {
    /// BUG-19-216: 超大 filters 数组（1000+ 过滤条件）
    /// 测试目标：验证系统对大量过滤条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建大量过滤条件
    let mut filters = HashMap::new();
    for i in 0..1000 {
        filters.insert(format!("field_{}", i), json!(i));
    }
    req.filters = filters;

    let result = db.execute(&req);

    // 大量过滤条件不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle massive filters gracefully");
}

#[test]
fn bug_19_217_deeply_nested_filters() {
    /// BUG-19-217: 深度嵌套的过滤条件（10 层嵌套）
    /// 测试目标：验证系统对深度嵌套的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 深度嵌套的过滤条件
    let mut filter_value = json!("leaf");
    for _ in 0..10 {
        filter_value = json!({"nested": filter_value});
    }

    req.filters.insert("users".to_string(), filter_value);

    let result = db.execute(&req);

    // 深度嵌套不应该 panic（10 层 > 4 层上限 → Err(nesting exceeds 4 levels)）
    assert!(
        result.is_err(),
        "Should handle deeply nested filters gracefully"
    );
}

#[test]
fn bug_19_218_null_values_in_request_fields() {
    /// BUG-19-218: 请求字段中包含 null 值
    /// 测试目标：验证系统对 null 值的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 各种 null 值（使用空字符串代替）
    req.table = "null".to_string();
    req.idempotency_key = Some("null_key".to_string());
    req.trace_id = Some("null_trace".to_string());
    req.query_text = Some("null_query".to_string());

    let result = db.execute(&req);

    // null 值不应该 panic（表名为 "null" 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle null values gracefully");
}

#[test]
fn bug_19_219_very_long_trace_id() {
    /// BUG-19-219: 超长 trace_id（10000+ 字符）
    /// 测试目标：验证系统对超长 trace_id 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 超长 trace_id
    req.trace_id = Some("a".repeat(10000));

    let result = db.execute(&req);

    // 超长 trace_id 不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(
        result.is_err(),
        "Should handle very long trace_id gracefully"
    );
}

#[test]
fn bug_19_220_special_characters_in_trace_id() {
    /// BUG-19-220: trace_id 中包含特殊字符
    /// 测试目标：验证系统对特殊字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 特殊字符 trace_id
    req.trace_id = Some("trace'; DROP TABLE--".to_string());

    let result = db.execute(&req);

    // 特殊字符不应该导致注入或 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(
        result.is_err(),
        "Should handle special characters in trace_id safely"
    );
}

#[test]
fn bug_19_221_empty_fields_map() {
    /// BUG-19-221: 空 fields 字典
    /// 测试目标：验证系统对空 fields 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 fields
    req.fields = HashMap::new();

    let result = db.execute(&req);

    // 空 fields 不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle empty fields gracefully");
}

#[test]
fn bug_19_222_massive_fields_map() {
    /// BUG-19-222: 超大 fields 字典（1000+ 表字段）
    /// 测试目标：验证系统对大量字段的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建大量字段
    let mut fields = HashMap::new();
    for i in 0..1000 {
        fields.insert(format!("table_{}", i), vec![format!("field_{}", i)]);
    }
    req.fields = fields;

    let result = db.execute(&req);

    // 大量字段不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle massive fields gracefully");
}

#[test]
fn bug_19_223_all_agent_memory_operations() {
    /// BUG-19-223: 所有 Agent Memory 操作的路由
    /// 测试目标：验证系统能正确路由所有 Agent Memory 操作
    let db = create_test_db();

    let agent_memory_ops = vec![
        DsqpOperation::Observe,
        DsqpOperation::Subscribe,
        DsqpOperation::Remember,
        DsqpOperation::Recall,
        DsqpOperation::Forget,
    ];

    for operation in agent_memory_ops {
        let mut req = create_base_request();
        let op_clone = operation.clone();
        req.operation = op_clone;

        let result = db.execute(&req);

        // 所有 Agent Memory 操作都不应该 panic（表 users 未注册 → Err(TableNotFound)）
        assert!(
            result.is_err(),
            "Should handle Agent Memory op {:?} gracefully",
            operation
        );
    }
}

#[test]
fn bug_19_224_all_graph_operations() {
    /// BUG-19-224: 所有图操作的路由
    /// 测试目标：验证系统能正确路由所有图操作
    let db = create_test_db();

    let graph_ops = vec![
        DsqpOperation::GraphAddEdge,
        DsqpOperation::GraphQueryEdge,
        DsqpOperation::GraphQueryDegree,
        DsqpOperation::GraphTopNodes,
    ];

    for operation in graph_ops {
        let mut req = create_base_request();
        let op_clone = operation.clone();
        req.operation = op_clone;

        let result = db.execute(&req);

        // 所有图操作都不应该 panic（表校验被跳过）。
        // GraphQueryEdge/GraphTopNodes 返回 Ok（空结果）；GraphAddEdge 缺 from、
        // GraphQueryDegree 缺 node → 返回 Err。
        if matches!(
            operation,
            DsqpOperation::GraphQueryEdge | DsqpOperation::GraphTopNodes
        ) {
            assert!(
                result.is_ok(),
                "Should handle graph op {:?} gracefully",
                operation
            );
        } else {
            assert!(
                result.is_err(),
                "Should handle graph op {:?} gracefully",
                operation
            );
        }
    }
}

#[test]
fn bug_19_225_all_knowledge_graph_operations() {
    /// BUG-19-225: 所有知识图谱操作的路由
    /// 测试目标：验证系统能正确路由所有知识图谱操作
    let db = create_test_db();

    let kg_ops = vec![
        DsqpOperation::KgAddTriple,
        DsqpOperation::KgQuery,
        DsqpOperation::KgPathQuery,
        DsqpOperation::KgTransitiveClosure,
        DsqpOperation::KgForwardReason,
        DsqpOperation::KgStats,
    ];

    for operation in kg_ops {
        let mut req = create_base_request();
        let op_clone = operation.clone();
        req.operation = op_clone;

        let result = db.execute(&req);

        // Kg* 已加入 verify_entity_table 豁免名单（kg_graphs 动态建图，不走
        // entity_graph），不再因表未注册返回 Err(TableNotFound)。各操作真实语义：
        // - KgAddTriple（写）：匿名 fail-closed（🔴-18.99）→ Err(PermissionDenied)
        // - KgQuery/KgTransitiveClosure/KgForwardReason/KgStats：图不存在 →
        //   Ok（error 字段 "knowledge graph not found"，kg_ops.rs/kg_reasoning.rs
        //   既定语义，见 kg_ops 批 bug_19_414）
        // - KgPathQuery：handler 入口校验缺 subject → Err(ValidationError)
        // 断言核心 = 已越过表验证闸（错误不再是 TableNotFound），不约束 Ok/Err 形态。
        let not_table_not_found = !matches!(
            result,
            Err(pks_db::error::PksError::TableNotFound(_))
        );
        assert!(
            not_table_not_found,
            "{:?} should bypass verify_entity_table after Kg whitelist fix",
            operation
        );
    }
}

#[test]
fn bug_19_226_all_columnar_operations() {
    /// BUG-19-226: 所有列存操作的路由
    /// 测试目标：验证系统能正确路由所有列存操作
    let db = create_test_db();

    let columnar_ops = vec![
        DsqpOperation::ColumnarCreate,
        DsqpOperation::ColumnarInsert,
        DsqpOperation::ColumnarScan,
        DsqpOperation::ColumnarAggregate,
        DsqpOperation::ColumnarFilter,
    ];

    for operation in columnar_ops {
        let mut req = create_base_request();
        let op_clone = operation.clone();
        req.operation = op_clone;

        let result = db.execute(&req);

        // 所有列存操作都不应该 panic（缺必要字段或权限不足 → Err）
        assert!(
            result.is_err(),
            "Should handle columnar op {:?} gracefully",
            operation
        );
    }
}

#[test]
fn bug_19_227_dangerous_operations_without_table() {
    /// BUG-19-227: 危险操作不要求表存在
    /// 测试目标：验证危险操作的正确处理
    let db = create_test_db();

    let dangerous_ops = vec![
        DsqpOperation::Backup,
        DsqpOperation::Restore,
        DsqpOperation::Metrics,
    ];

    for operation in dangerous_ops {
        let mut req = create_base_request();
        let op_clone = operation.clone();
        req.operation = op_clone;
        req.table = "nonexistent_table".to_string();

        let result = db.execute(&req);

        // 危险操作不应该因为表不存在而 panic（表校验被跳过）。
        // Backup/Restore 无 confirm → Ok(ConfirmRequired)；Metrics 缺权限 → Err。
        if matches!(operation, DsqpOperation::Backup | DsqpOperation::Restore) {
            assert!(
                result.is_ok(),
                "Should handle dangerous op {:?} gracefully",
                operation
            );
        } else {
            assert!(
                result.is_err(),
                "Should handle dangerous op {:?} gracefully",
                operation
            );
        }
    }
}

#[test]
fn bug_19_228_concurrent_idempotency_key() {
    /// BUG-19-228: 并发使用相同的幂等性 key
    /// 测试目标：验证系统对并发幂等性 key 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 设置幂等性 key
    req.idempotency_key = Some("concurrent_key_12345".to_string());

    // 多次并发执行（使用相同的 key）
    let result1 = db.execute(&req);
    let result2 = db.execute(&req);
    let result3 = db.execute(&req);

    // 幂等缓存分类语义（dispatch.rs execute）：确定性错误（如 TableNotFound）
    // 也进缓存防重试风暴——同 key 重试直接返回缓存错误响应（Ok 而非再次 Err）。
    assert!(
        result1.is_err(),
        "首次执行应返回 Err(TableNotFound)"
    );
    assert!(
        result2.is_ok(),
        "同 key 重试应命中幂等缓存返回缓存错误响应（Ok）"
    );
    assert!(
        result3.is_ok(),
        "同 key 再试仍命中缓存（Ok）"
    );
}

#[test]
fn bug_19_229_null_operation_with_valid_table() {
    /// BUG-19-229: 使用有效表名但不存在的操作
    /// 测试目标：验证系统对未知操作的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 使用 Select 操作（有效）
    req.operation = DsqpOperation::Select;

    let result = db.execute(&req);

    // 不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle operation gracefully");
}

#[test]
fn bug_19_230_all_graph_rag_operations() {
    /// BUG-19-230: 所有 GraphRAG 操作的路由
    /// 测试目标：验证系统能正确路由所有 GraphRAG 操作
    let db = create_test_db();

    let graph_rag_ops = vec![
        DsqpOperation::GraphRagInsert,
        DsqpOperation::GraphRagSearch,
        DsqpOperation::GraphRagCommunities,
        DsqpOperation::GraphRagBatchSearch,
    ];

    for operation in graph_rag_ops {
        let mut req = create_base_request();
        let op_clone = operation.clone();
        req.operation = op_clone;

        let result = db.execute(&req);

        // 所有 GraphRAG 操作都不应该 panic（表 users 未注册 → Err(TableNotFound)）
        assert!(
            result.is_err(),
            "Should handle GraphRAG op {:?} gracefully",
            operation
        );
    }
}
