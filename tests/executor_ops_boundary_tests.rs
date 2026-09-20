//! Executor 子操作模块边界值 + 异常值深度加固测试（铁律 29 阶段 2：步骤 B + G）
//!
//! 覆盖范围（executor_boundary_tests.rs 已覆盖基础 CRUD，本文件聚焦子操作模块）：
//! - field_security: mask_value 全类型 + FieldSecurity 策略合并 + 特殊字符字段名
//! - columnar_ops::columnar_join: 空 key / 单 key / 重复 key 笛卡尔积 / LEFT JOIN NULL 侧
//! - columnar_ops 读写: 类型不匹配 / null 约束 / 未知 agg_type / filter 运算符全覆盖
//! - pipeline: 空步骤 / 超限 / 串行单步 / Continue vs FailFast 策略
//! - dispatch: 幂等性缓存命中 / 超长表名 / 危险操作未确认
//! - aggregate: 单元素 / 全 null / 混合类型 sum
//!
//! Proptest 不变量（步骤 C，至少 3 个）：
//! - dispatch 幂等性：相同 idempotency_key 二次命中缓存
//! - columnar_hash_join 计数正确性
//! - mask_value 幂等：mask(mask(x)) == mask(x)

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use rstest::rstest;
use serde_json::{Value, json};

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::executor::columnar_ops::columnar_join;
use pks_db::executor::field_security::{FieldSecurity, mask_value};
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pipeline::PipelineStep;
use pks_db::storage::pks_backend::StorageBackend;

/// 权限闸门先于表操作（fail-closed）：以 super_admin scope 执行请求。
/// 测试关注执行器语义而非权限，统一经此入口绕过匿名拒绝。
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("exec-ops-test")), None, || {
        db.execute(req)
    })
}

// ============================================================
// 辅助构造函数
// ============================================================

/// 构造带 entity_graph 的 DsqpExecutor，注册一张含 hidden/sensitive 字段的表。
fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        "users".into(),
        EntityDef {
            table_name: "users".into(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "score".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

/// 构造最小有效 PipelineStep（PipelineStep 未实现 Default，需显式填充全部字段）。
fn make_step(name: &str, operation: &str, table: &str) -> PipelineStep {
    PipelineStep {
        name: name.into(),
        operation: operation.into(),
        table: table.into(),
        filters: HashMap::new(),
        data: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

/// 从列存聚合返回的 ColumnValue JSON（externally tagged enum，如 {"Int64": 1}）中提取数值。
#[allow(dead_code)]
fn extract_col_num(v: &Value) -> Option<f64> {
    v.get("Int64")
        .and_then(|x| x.as_f64())
        .or_else(|| v.get("Float64").and_then(|x| x.as_f64()))
        .or_else(|| v.as_f64())
}

/// 创建列存表（id:i64 / name:string / score:i64）。
fn create_columnar_table(exec: &DsqpExecutor, table: &str) {
    exec.execute_columnar_create(&DsqpRequest {
        table: table.into(),
        data: json!({"columns": [
            {"name": "id", "type": "i64", "nullable": false},
            {"name": "name", "type": "string"},
            {"name": "score", "type": "i64"}
        ]}),
        ..Default::default()
    })
    .expect("创建列存表失败");
}

/// 构造含 hidden/sensitive 字段的 entity_graph（供 FieldSecurity 测试）。
fn make_entity_graph_with_security_fields() -> DashMap<String, EntityDef> {
    let graph = DashMap::new();
    graph.insert(
        "accounts".into(),
        EntityDef {
            table_name: "accounts".into(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "password".into(),
                    field_type: FieldType::String,
                    hidden: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "phone".into(),
                    field_type: FieldType::String,
                    sensitive: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    graph
}

// ============================================================
// Section 1: field_security — mask_value 全类型边界
// ============================================================

/// 11 位手机号应掩码为 前三****后四 格式。
#[test]
fn mask_value_phone_number_partial_mask() {
    let masked = mask_value(&json!("13812345678"));

    assert_eq!(masked, json!("138****5678"));
}

/// 18 位身份证应掩码为 前六****后四 格式。
#[test]
fn mask_value_id_card_partial_mask() {
    let masked = mask_value(&json!("110101199003071234"));

    assert_eq!(masked, json!("110101****1234"));
}

/// 邮箱应掩码为 首字符****@domain 格式。
#[test]
fn mask_value_email_masks_local_part() {
    let masked = mask_value(&json!("alice@example.com"));

    assert_eq!(masked, json!("a****@example.com"));
}

/// 长度 ≤ 2 的字符串应整体替换为 ****。
#[test]
fn mask_value_short_string_full_mask() {
    assert_eq!(mask_value(&json!("a")), json!("****"));
    assert_eq!(mask_value(&json!("ab")), json!("****"));
}

/// 长度 3 的字符串应保留首尾各 1 字符。
#[test]
fn mask_value_three_char_string_keeps_ends() {
    let masked = mask_value(&json!("abc"));

    assert_eq!(masked, json!("a****c"));
}

/// 超长通用字符串保留首尾各 1 字符。
#[test]
fn mask_value_long_string_keeps_first_and_last() {
    let masked = mask_value(&json!("secret_token_value"));

    assert_eq!(masked, json!("s****e"));
}

/// 非字符串类型（数字/布尔/null/对象）不做掩码，原样返回。
#[rstest]
#[case::integer(json!(42), json!(42))]
#[case::float(json!(std::f64::consts::PI), json!(std::f64::consts::PI))]
#[case::boolean(json!(true), json!(true))]
#[case::null(json!(null), json!(null))]
#[case::object(json!({"k": 1}), json!({"k": 1}))]
fn mask_value_non_string_returns_unchanged(#[case] input: Value, #[case] expected: Value) {
    let masked = mask_value(&input);

    assert_eq!(masked, expected, "非字符串值不应被掩码");
}

/// Single-char local part email: local masked to '*' + domain.
#[test]
fn mask_value_single_char_local_email() {
    let masked = mask_value(&json!("a@x.com"));

    // mask_str masks single-char local to '*' (cannot keep first+last with 1 char)
    assert_eq!(masked, json!("*@x.com"));
}

// ============================================================
// Section 2: field_security — FieldSecurity 策略
// ============================================================

/// 表不存在时构建的策略应为空（无隐藏/无敏感）。
#[test]
fn field_security_from_nonexistent_table_is_empty() {
    let graph = make_entity_graph_with_security_fields();
    let policy = FieldSecurity::from_table("no_such_table", &[], &graph);

    assert!(policy.is_empty(), "不存在的表应无任何安全策略");
    assert!(!policy.is_hidden("password"));
}

/// schema 标记 hidden 的字段应被识别为隐藏。
#[test]
fn field_security_detects_hidden_schema_field() {
    let graph = make_entity_graph_with_security_fields();
    let policy = FieldSecurity::from_table("accounts", &[], &graph);

    assert!(policy.is_hidden("password"), "password 字段应被隐藏");
    assert!(!policy.is_hidden("name"), "name 字段不应被隐藏");
}

/// schema 标记 sensitive 的字段应被识别为敏感。
#[test]
fn field_security_detects_sensitive_schema_field() {
    let graph = make_entity_graph_with_security_fields();
    let policy = FieldSecurity::from_table("accounts", &[], &graph);

    assert!(policy.is_sensitive("phone"), "phone 字段应被脱敏");
    assert!(!policy.is_sensitive("name"));
}

/// 请求层 sensitive 列表应合并到 hidden 集合（动态隐藏）。
#[test]
fn field_security_request_sensitive_merges_into_hidden() {
    let graph = make_entity_graph_with_security_fields();
    let policy = FieldSecurity::from_table("accounts", &["token".into(), "secret".into()], &graph);

    assert!(
        policy.is_hidden("token"),
        "请求层 sensitive 的 token 应被隐藏"
    );
    assert!(policy.is_hidden("secret"));
}

/// apply 对隐藏字段返回 None（应被过滤移除）。
#[test]
fn field_security_apply_hidden_returns_none() {
    let graph = make_entity_graph_with_security_fields();
    let policy = FieldSecurity::from_table("accounts", &[], &graph);

    let result = policy.apply("password", &json!("hunter2"));

    assert!(result.is_none(), "隐藏字段 apply 应返回 None");
}

/// apply 对敏感字段返回掩码后的值。
#[test]
fn field_security_apply_sensitive_returns_masked() {
    let graph = make_entity_graph_with_security_fields();
    let policy = FieldSecurity::from_table("accounts", &[], &graph);

    let result = policy.apply("phone", &json!("13812345678"));

    assert_eq!(result, Some(json!("138****5678")));
}

/// apply 对普通字段返回原值（不掩码不过滤）。
#[test]
fn field_security_apply_normal_returns_unchanged() {
    let graph = make_entity_graph_with_security_fields();
    let policy = FieldSecurity::from_table("accounts", &[], &graph);

    let result = policy.apply("name", &json!("alice"));

    assert_eq!(result, Some(json!("alice")));
}

/// 特殊字符字段名（含引号/分号/NUL）不应导致 panic，且能正确判定隐藏状态。
#[rstest]
#[case::quote("\"weird")]
#[case::semicolon("a;b")]
#[case::nul("a\u{0}b")]
#[case::sql_injection("'; DROP TABLE--")]
#[case::very_long("x".repeat(500))]
fn field_security_apply_special_field_name_no_panic(#[case] field: String) {
    let graph = make_entity_graph_with_security_fields();
    let policy = FieldSecurity::from_table("accounts", std::slice::from_ref(&field), &graph);

    // 请求层注入的特殊字段名应被识别为 hidden
    assert!(policy.is_hidden(&field), "特殊字符字段名应被正确识别为隐藏");
    assert!(policy.apply(&field, &json!("v")).is_none());
}

// ============================================================
// Section 3: columnar_join — 列式 JOIN 边界
// ============================================================

/// 两侧均空 key 列时返回空匹配。
#[test]
fn columnar_hash_join_i64_both_empty_returns_empty() {
    let matches = columnar_join::columnar_hash_join_i64(&[], &[]);

    assert!(matches.is_empty(), "空 key 列 JOIN 应无匹配");
}

/// 单 key 精确匹配返回 1 对。
#[test]
fn columnar_hash_join_i64_single_match() {
    let matches = columnar_join::columnar_hash_join_i64(&[1, 2, 3], &[2]);

    assert_eq!(matches, vec![(1, 0)], "key=2 应匹配左索引 1 与右索引 0");
}

/// 无任何 key 匹配时返回空。
#[test]
fn columnar_hash_join_i64_no_match() {
    let matches = columnar_join::columnar_hash_join_i64(&[1, 2], &[3, 4]);

    assert!(matches.is_empty(), "无交集 key 应无匹配");
}

/// 重复 key 产生笛卡尔积（左 2 个 × 右 2 个 = 4 对）。
#[test]
fn columnar_hash_join_i64_duplicate_keys_cartesian() {
    let matches = columnar_join::columnar_hash_join_i64(&[5, 5], &[5, 5]);

    assert_eq!(matches.len(), 4, "重复 key 应产生笛卡尔积");
}

/// 字符串 key JOIN 单匹配。
#[test]
fn columnar_hash_join_str_single_match() {
    let matches = columnar_join::columnar_hash_join_str(&["a".into(), "b".into()], &["b".into()]);

    assert_eq!(matches, vec![(1, 0)]);
}

/// 字符串 key 无匹配。
#[test]
fn columnar_hash_join_str_no_match() {
    let matches = columnar_join::columnar_hash_join_str(&["a".into()], &["z".into()]);

    assert!(matches.is_empty());
}

/// LEFT JOIN 左表无匹配时用 usize::MAX 标记 NULL 侧。
#[test]
fn columnar_left_hash_join_i64_unmatched_left_marked_max() {
    let matches = columnar_join::columnar_left_hash_join_i64(&[1, 2], &[2]);

    // 左索引 0 (key=1) 无匹配 → (0, usize::MAX)；左索引 1 (key=2) 匹配右 0
    assert_eq!(matches.len(), 2, "LEFT JOIN 左表每行都应保留");
    assert!(
        matches.contains(&(0, usize::MAX)),
        "无匹配左行应用 usize::MAX 标记"
    );
}

/// LEFT JOIN 全匹配时不出现 usize::MAX。
#[test]
fn columnar_left_hash_join_i64_all_matched_no_null_marker() {
    let matches = columnar_join::columnar_left_hash_join_i64(&[1, 2], &[1, 2]);

    assert!(
        !matches.iter().any(|&(_, r)| r == usize::MAX),
        "全匹配时不应出现 NULL 标记"
    );
    assert_eq!(matches.len(), 2);
}

/// LEFT JOIN 右表为空时所有左行标记 NULL。
#[test]
fn columnar_left_hash_join_i64_empty_right_all_null() {
    let matches = columnar_join::columnar_left_hash_join_i64(&[1, 2, 3], &[]);

    assert_eq!(matches.len(), 3, "左表 3 行都应保留");
    assert!(
        matches.iter().all(|&(_, r)| r == usize::MAX),
        "右表为空时所有左行应为 NULL 标记"
    );
}

// ============================================================
// Section 4: columnar_ops 读写深度边界
// ============================================================

/// 列存插入缺少 rows 字段返回 ValidationError。
#[test]
fn columnar_insert_missing_rows_returns_error() {
    let exec = make_executor();
    create_columnar_table(&exec, "ins1");

    let err = exec
        .execute_columnar_insert(&DsqpRequest {
            table: "ins1".into(),
            data: json!({}),
            ..Default::default()
        })
        .expect_err("缺 rows 应失败");

    assert!(
        format!("{}", err).contains("rows"),
        "错误信息应提及 rows，实际: {err}"
    );
}

/// 列存插入到不存在的表返回 ValidationError。
#[test]
fn columnar_insert_nonexistent_table_returns_error() {
    let exec = make_executor();

    let err = exec
        .execute_columnar_insert(&DsqpRequest {
            table: "ghost".into(),
            data: json!({"rows": [{"id": 1}]}),
            ..Default::default()
        })
        .expect_err("表不存在应失败");

    assert!(format!("{}", err).contains("ghost"));
}

/// 列存插入类型不匹配（i64 列插入字符串）返回 error + InvalidType。
#[test]
fn columnar_insert_type_mismatch_returns_invalid_type() {
    let exec = make_executor();
    create_columnar_table(&exec, "ins2");

    let resp = exec
        .execute_columnar_insert(&DsqpRequest {
            table: "ins2".into(),
            data: json!({"rows": [{"id": "not_a_number"}]}),
            ..Default::default()
        })
        .expect("类型不匹配以 Ok(error_response) 返回");

    assert_eq!(resp.status, "error", "类型不匹配应 status=error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidType));
    assert!(
        resp.error.unwrap().contains("type mismatch"),
        "错误应说明类型不匹配"
    );
}

/// 列存插入 null 到非 null 列返回 InvalidType。
#[test]
fn columnar_insert_null_into_non_nullable_returns_error() {
    let exec = make_executor();
    create_columnar_table(&exec, "ins3");

    let resp = exec
        .execute_columnar_insert(&DsqpRequest {
            table: "ins3".into(),
            data: json!({"rows": [{"id": null}]}),
            ..Default::default()
        })
        .expect("null 插入非 null 列以 Ok 返回");

    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidType));
}

/// 列存批量插入多行后 total_rows 正确递增。
#[test]
fn columnar_insert_batch_increments_row_count() {
    let exec = make_executor();
    create_columnar_table(&exec, "ins4");

    let resp = exec
        .execute_columnar_insert(&DsqpRequest {
            table: "ins4".into(),
            data: json!({"rows": [
                {"id": 1, "name": "a", "score": 10},
                {"id": 2, "name": "b", "score": 20}
            ]}),
            ..Default::default()
        })
        .expect("批量插入应成功");

    // v1.6 协议硬债：变更响应行数统一 rows_affected（旧 "inserted" 写法已删）
    assert_eq!(resp.data[0]["rows_affected"], json!(2));
    assert_eq!(resp.data[0]["total_rows"], json!(2));
}

/// 列存聚合未知 agg_type 返回 ValidationError。
#[test]
fn columnar_aggregate_unknown_type_returns_error() {
    let exec = make_executor();
    create_columnar_table(&exec, "agg1");

    let err = exec
        .execute_columnar_aggregate(&DsqpRequest {
            table: "agg1".into(),
            column: Some("id".into()),
            agg_type: Some("median".into()),
            ..Default::default()
        })
        .expect_err("未知 agg_type 应失败");

    assert!(format!("{}", err).contains("unknown aggregate type"));
}

/// 列存过滤缺少 filter_op 返回 ValidationError。
#[test]
fn columnar_filter_missing_op_returns_error() {
    let exec = make_executor();
    create_columnar_table(&exec, "fil1");

    let err = exec
        .execute_columnar_filter(&DsqpRequest {
            table: "fil1".into(),
            column: Some("id".into()),
            filter_value: Some(json!(1)),
            ..Default::default()
        })
        .expect_err("缺 filter_op 应失败");

    assert!(format!("{}", err).contains("filter_op"));
}

/// 列存过滤缺少 filter_value 返回 ValidationError。
#[test]
fn columnar_filter_missing_value_returns_error() {
    let exec = make_executor();
    create_columnar_table(&exec, "fil2");

    let err = exec
        .execute_columnar_filter(&DsqpRequest {
            table: "fil2".into(),
            column: Some("id".into()),
            filter_op: Some("$eq".into()),
            ..Default::default()
        })
        .expect_err("缺 filter_value 应失败");

    assert!(format!("{}", err).contains("filter_value"));
}

/// 列存过滤未知运算符匹配 0 行（不 panic）。
#[test]
fn columnar_filter_unknown_op_matches_zero() {
    let exec = make_executor();
    create_columnar_table(&exec, "fil3");
    // 插入一行数据
    exec.execute_columnar_insert(&DsqpRequest {
        table: "fil3".into(),
        data: json!({"rows": [{"id": 1, "name": "a"}]}),
        ..Default::default()
    })
    .expect("插入失败");

    // 🟡-18.13：未知 filter_op 提前校验返回 ValidationError（fail-fast），
    // 不再静默返回 0 行（拼错操作符让调用方误以为无匹配数据）
    let err = exec
        .execute_columnar_filter(&DsqpRequest {
            table: "fil3".into(),
            column: Some("id".into()),
            filter_op: Some("~=".into()),
            filter_value: Some(json!(1)),
            ..Default::default()
        })
        .expect_err("未知 op 应以 ValidationError 失败");

    assert!(
        format!("{}", err).contains("unknown filter_op"),
        "应提示未知操作符，实际: {err}"
    );
}

/// 列存过滤各合法运算符均能正确计算 matched_count。
#[rstest]
#[case::eq("$eq", json!(2), 1)]
#[case::ne("$ne", json!(2), 2)]
#[case::gt("$gt", json!(1), 2)]
#[case::lt("$lt", json!(3), 2)]
#[case::gte("$gte", json!(2), 2)]
#[case::lte("$lte", json!(2), 2)]
fn columnar_filter_operators_compute_matched_count(
    #[case] op: &str,
    #[case] val: Value,
    #[case] expected: u64,
) {
    let exec = make_executor();
    create_columnar_table(&exec, "fil4");
    exec.execute_columnar_insert(&DsqpRequest {
        table: "fil4".into(),
        data: json!({"rows": [
            {"id": 1, "name": "a"},
            {"id": 2, "name": "b"},
            {"id": 3, "name": "c"}
        ]}),
        ..Default::default()
    })
    .expect("插入失败");

    let resp = exec
        .execute_columnar_filter(&DsqpRequest {
            table: "fil4".into(),
            column: Some("id".into()),
            filter_op: Some(op.into()),
            filter_value: Some(val),
            ..Default::default()
        })
        .expect("过滤应成功");

    assert_eq!(
        resp.data[0]["matched_count"],
        json!(expected),
        "运算符 {op} 应匹配 {expected} 行"
    );
}

/// 列存扫描不存在的列名返回空数据但不报错（scan_column 容错）。
#[test]
fn columnar_scan_nonexistent_column_returns_empty() {
    let exec = make_executor();
    create_columnar_table(&exec, "scan1");

    let resp = exec
        .execute_columnar_scan(&DsqpRequest {
            table: "scan1".into(),
            column: Some("no_such_col".into()),
            ..Default::default()
        })
        .expect("扫描不存在列应以 Ok 返回");

    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

/// 列存 count_non_null 聚合跳过 null 值。
#[test]
fn columnar_aggregate_count_non_null_skips_nulls() {
    let exec = make_executor();
    create_columnar_table(&exec, "agg2");
    exec.execute_columnar_insert(&DsqpRequest {
        table: "agg2".into(),
        data: json!({"rows": [
            {"id": 1, "name": "a"},
            {"id": 2, "name": null}
        ]}),
        ..Default::default()
    })
    .expect("插入失败");

    let resp = exec
        .execute_columnar_aggregate(&DsqpRequest {
            table: "agg2".into(),
            column: Some("name".into()),
            agg_type: Some("count_non_null".into()),
            ..Default::default()
        })
        .expect("聚合应成功");

    // name non-null count is 1（serde externally-tagged：I64(1) → {"I64": 1}）
    assert_eq!(
        resp.data[0]["value"]["I64"],
        json!(1),
        "count_non_null should skip null values"
    );
}

/// 列存 sum 聚合对空表返回 0。
#[test]
fn columnar_aggregate_sum_empty_table_returns_zero() {
    let exec = make_executor();
    create_columnar_table(&exec, "agg3");

    let resp = exec
        .execute_columnar_aggregate(&DsqpRequest {
            table: "agg3".into(),
            column: Some("score".into()),
            agg_type: Some("sum".into()),
            ..Default::default()
        })
        .expect("空表聚合应成功");

    // ColumnValue::F64(0.0) serializes as {"F64": 0.0}（externally-tagged）;
    // use as_f64() so -0.0 == 0.0 comparison succeeds
    assert_eq!(
        resp.data[0]["value"]["F64"].as_f64(),
        Some(0.0),
        "empty table sum should be 0.0"
    );
}

// ============================================================
// Section 5: pipeline 边界与错误路径
// ============================================================

/// 空 pipeline（零步骤、无 on_error）返回 ValidationError。
#[test]
fn pipeline_empty_steps_returns_validation_error() {
    let exec = make_executor();

    let err = exec
        .execute_pipeline(&DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            ..Default::default()
        })
        .expect_err("空 pipeline 应返回 Err");

    assert!(
        format!("{}", err).contains("pipeline steps must not be empty"),
        "应提示步骤为空，实际: {err}"
    );
}

/// pipeline 步数超过上限 20 返回 error + BatchLimitExceeded。
#[test]
fn pipeline_exceeds_max_steps_returns_batch_limit() {
    let exec = make_executor();
    let steps: Vec<PipelineStep> = (0..21)
        .map(|i| make_step(&format!("s{i}"), "select", "users"))
        .collect();

    let resp = exec
        .execute_pipeline(&DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            pipeline_steps: steps,
            ..Default::default()
        })
        .expect("超限以 Ok(error_response) 返回");

    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
    assert!(!resp.retryable.unwrap_or(true), "超限不应可重试");
}

/// pipeline 串行单步骤 select 成功完成。
#[test]
fn pipeline_single_select_step_completes() {
    let exec = make_executor();

    let resp = exec
        .execute_pipeline(&DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            pipeline_steps: vec![make_step("q1", "select", "users")],
            ..Default::default()
        })
        .expect("单步骤 pipeline 应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data[0].get("pipeline_status"),
        Some(&json!("completed")),
        "单步骤应完成"
    );
}

/// pipeline Continue 策略下失败步骤不中断后续执行。
#[test]
fn pipeline_continue_policy_does_not_abort_on_failure() {
    let exec = make_executor();

    let resp = exec
        .execute_pipeline(&DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            error_policy: Some("continue".into()),
            pipeline_steps: vec![
                // 步骤 1：操作不存在的表，必然失败
                make_step("fail_step", "select", "nonexistent_table"),
                // 步骤 2：正常 select
                make_step("ok_step", "select", "users"),
            ],
            ..Default::default()
        })
        .expect("Continue 策略应返回 Ok");

    // Continue mode: failed steps produce warnings, status reflects partial success
    assert_eq!(
        resp.status, "partial_success",
        "Continue policy with failures should report partial_success"
    );
    let total = resp.data[0]
        .get("total_steps")
        .and_then(|v| v.as_u64())
        .expect("应返回 total_steps");
    assert_eq!(total, 2, "应处理全部 2 步");
}

/// pipeline 刚好 20 步不触发超限（边界值）。
#[test]
fn pipeline_exactly_max_steps_not_exceeds() {
    let exec = make_executor();
    let steps: Vec<PipelineStep> = (0..20)
        .map(|i| make_step(&format!("s{i}"), "select", "users"))
        .collect();

    let result = exec.execute_pipeline(&DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: steps,
        ..Default::default()
    });

    // 20 步是上限，不应返回 BatchLimitExceeded
    assert!(result.is_ok(), "20 步应在上限内，不应返回 Err");
    if let Ok(resp) = result {
        assert_ne!(
            resp.error_code,
            Some(DsqpErrorCode::BatchLimitExceeded),
            "20 步不应触发超限"
        );
    }
}

// ============================================================
// Section 6: dispatch 深度边界
// ============================================================

/// 相同 idempotency_key 的请求二次执行应命中缓存返回首次结果。
#[test]
fn dispatch_idempotency_key_caches_first_result() {
    let db = PksDb::open_memory().expect("open db");
    let entity = EntityDef {
        table_name: "idem".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("建表失败");

    // 第一次查询：空表，total=0，带幂等键
    let req1 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "idem".into(),
        idempotency_key: Some("key-001".into()),
        ..Default::default()
    };
    let resp1 = exec_as_admin(&db, &req1).expect("首次查询应成功");
    assert_eq!(resp1.total, Some(0), "空表首次查询应为 0 行");

    // 插入数据改变表状态
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "idem".into(),
        data: json!([{"v": 99}]),
        ..Default::default()
    })
    .expect("插入失败");

    // 第二次相同幂等键查询：应命中缓存，返回首次的 total=0
    let req2 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "idem".into(),
        idempotency_key: Some("key-001".into()),
        ..Default::default()
    };
    let resp2 = exec_as_admin(&db, &req2).expect("幂等查询应成功");

    assert_eq!(
        resp2.total,
        Some(0),
        "相同幂等键应命中缓存返回首次结果（total=0），而非最新数据"
    );
}

/// 超长表名（> 1000 字符）不应导致 panic 或未定义行为。
#[test]
fn dispatch_very_long_table_name_handled_safely() {
    let db = PksDb::open_memory().expect("open db");
    let long_name = "t".repeat(2000);

    let result = exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Select,
        table: long_name,
        ..Default::default()
    });

    // 不存在的表（无论名字多长）应返回 TableNotFound 错误而非 panic
    assert!(
        result.is_err(),
        "超长表名且表不存在应返回 Err（TableNotFound）"
    );
}

/// Actuate 危险操作：v1.6 意图闸门覆盖 actuate 白名单标记在 S3 接线，
/// S2 后 confirm 通道已删——Actuate 直落 target 校验（缺 target → 业务错误）。
#[test]
fn dispatch_actuate_without_target_returns_validation_error() {
    let db = PksDb::open_memory().expect("open db");
    // Create a table so verify_entity_table passes; Actuate target validation
    // runs after table existence validation in execute_dispatch.
    db.create_table(EntityDef {
        table_name: "any".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("create table failed");

    // Actuate 无 target：不再是 confirm 拦截（通道已删），直落 target 校验。
    // actuate.rs:80 返回 Err(ValidationError) 且 execute 顶层透传（幂等键
    // 分支才转 error response）——校验失败走 Err 是设计行为。
    let result = exec_as_admin(&db,
        &DsqpRequest {
            operation: DsqpOperation::Actuate,
            table: "any".into(),
            ..Default::default()
        });
    match result {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("target"),
                "错误应为 target 校验语义: {msg}"
            );
        }
        Ok(resp) => {
            // 若未来改为业务错误响应（Ok(error)），也不是 pending
            assert_ne!(resp.status, "pending_confirmation");
        }
    }
}

/// VectorCompact 危险操作缺 meta.why 返回 META_WHY_REQUIRED（v1.6 闸门）。
#[test]
fn dispatch_vector_compact_without_meta_why_returns_meta_why_required() {
    let db = PksDb::open_memory().expect("open db");
    // Create a table so verify_entity_table passes; the intent gate
    // runs after table existence validation in execute_dispatch.
    db.create_table(EntityDef {
        table_name: "any".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("create table failed");

    let resp = exec_as_admin(&db,
        &DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "any".into(),
            ..Default::default()
        })
        .expect("dangerous op without meta.why should return Ok(error_response)");

    assert_eq!(resp.error_code, Some(DsqpErrorCode::MetaWhyRequired));
}

// ============================================================
// Section 7: aggregate 深度边界
// ============================================================

/// 单元素聚合：COUNT/SUM/AVG/MIN/MAX 在单行上结果正确。
#[test]
fn aggregate_single_element_all_functions_correct() {
    let db = PksDb::open_memory().expect("open db");
    db.create_table(EntityDef {
        table_name: "single".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    })
    .expect("建表失败");
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "single".into(),
        data: json!([{"id": 42}]),
        ..Default::default()
    })
    .expect("插入失败");

    use pks_db::protocol::{AggregateField, AggregateFunction, AggregateSpec};
    let resp = exec_as_admin(&db,
        &DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "single".into(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![
                    AggregateField {
                        function: AggregateFunction::Count,
                        field: Some("id".into()),
                        alias: Some("c".into()),
                    },
                    AggregateField {
                        function: AggregateFunction::Sum,
                        field: Some("id".into()),
                        alias: Some("s".into()),
                    },
                    AggregateField {
                        function: AggregateFunction::Min,
                        field: Some("id".into()),
                        alias: Some("mn".into()),
                    },
                    AggregateField {
                        function: AggregateFunction::Max,
                        field: Some("id".into()),
                        alias: Some("mx".into()),
                    },
                ],
                group_by: vec![],
                having: HashMap::new(),
            }),
            ..Default::default()
        })
        .expect("聚合失败");

    let row = &resp.data[0];
    assert_eq!(row.get("c"), Some(&json!(1u64)), "单元素 COUNT 应为 1");
    assert_eq!(
        row.get("s").and_then(|v| v.as_f64()),
        Some(42.0),
        "单元素 SUM 应为 42"
    );
    assert_eq!(
        row.get("mn").and_then(|v| v.as_f64()),
        Some(42.0),
        "单元素 MIN 应为 42"
    );
    assert_eq!(
        row.get("mx").and_then(|v| v.as_f64()),
        Some(42.0),
        "单元素 MAX 应为 42"
    );
}

/// SUM 全 null 值字段返回 Null（无可聚合数值）。
#[test]
fn aggregate_sum_all_null_field_returns_null() {
    let db = PksDb::open_memory().expect("open db");
    db.create_table(EntityDef {
        table_name: "nulls".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("建表失败");
    // 插入 3 行 v=null
    for _ in 0..3 {
        exec_as_admin(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "nulls".into(),
            data: json!([{"v": null}]),
            ..Default::default()
        })
        .expect("插入失败");
    }

    use pks_db::protocol::{AggregateField, AggregateFunction, AggregateSpec};
    let resp = exec_as_admin(&db,
        &DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "nulls".into(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("v".into()),
                    alias: Some("s".into()),
                }],
                group_by: vec![],
                having: HashMap::new(),
            }),
            ..Default::default()
        })
        .expect("聚合失败");

    assert_eq!(
        resp.data[0].get("s"),
        Some(&Value::Null),
        "全 null 字段 SUM 应为 Null"
    );
}

/// SUM 字符串字段（无可解析数值）返回 Null。
#[test]
fn aggregate_sum_string_field_returns_null() {
    let db = PksDb::open_memory().expect("open db");
    db.create_table(EntityDef {
        table_name: "strs".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "label".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .expect("建表失败");
    exec_as_admin(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "strs".into(),
        data: json!([{"label": "foo"}, {"label": "bar"}]),
        ..Default::default()
    })
    .expect("插入失败");

    use pks_db::protocol::{AggregateField, AggregateFunction, AggregateSpec};
    let resp = exec_as_admin(&db,
        &DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "strs".into(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: AggregateFunction::Sum,
                    field: Some("label".into()),
                    alias: Some("s".into()),
                }],
                group_by: vec![],
                having: HashMap::new(),
            }),
            ..Default::default()
        })
        .expect("聚合失败");

    assert_eq!(
        resp.data[0].get("s"),
        Some(&Value::Null),
        "字符串字段 SUM 应为 Null（无法解析为数值）"
    );
}

// ============================================================
// Section 8: Proptest 不变量（步骤 C，至少 3 个）
// ============================================================

#[cfg(test)]
mod proptest_invariants {
    use super::*;
    use proptest::prelude::*;

    // Invariant 1: mask_value is deterministic and never panics.
    //
    // mask_value is NOT idempotent by design (e.g. "ab" -> "****" -> "******"),
    // so we verify determinism (same input -> same output) and type preservation
    // instead.
    proptest! {
        #[test]
        fn proptest_mask_value_deterministic_no_panic(s in "[a-zA-Z0-9@.]{1,30}") {
            let input = json!(s.clone());
            let once = mask_value(&input);
            let twice = mask_value(&input);

            // Type preservation: string input must yield string output
            prop_assert!(
                once.is_string(),
                "mask_value should return a string for string input"
            );
            // Determinism: same input must always produce identical output
            prop_assert_eq!(
                &once, &twice,
                "mask_value must be deterministic"
            );
        }
    }

    // 不变量 2: columnar_hash_join_i64 计数正确性 —
    // 匹配对总数 = 右表每个 key 在左表中出现的次数之和。
    proptest! {
        #[test]
        fn proptest_columnar_join_count_correct(
            left in proptest::collection::vec(0..10i64, 0..20),
            right in proptest::collection::vec(0..10i64, 0..20),
        ) {
            let matches = columnar_join::columnar_hash_join_i64(&left, &right);

            // 期望匹配数 = 右表每个 key 在左表的出现次数之和
            let mut expected = 0usize;
            for &rk in &right {
                expected += left.iter().filter(|&&lk| lk == rk).count();
            }

            prop_assert_eq!(
                matches.len(),
                expected,
                "JOIN 匹配数应等于右表 key 在左表的出现总次数"
            );
        }
    }

    // 不变量 3: FieldSecurity.apply 幂等性 —
    // 对隐藏字段 apply 恒返回 None；对普通字段 apply 恒返回原值。
    proptest! {
        #[test]
        fn proptest_field_security_apply_consistent(
            n_fields in 1..10usize,
        ) {
            let graph = DashMap::new();
            let mut fields = Vec::new();
            for i in 0..n_fields {
                fields.push(FieldDef {
                    name: format!("f{i}"),
                    field_type: FieldType::String,
                    ..Default::default()
                });
            }
            graph.insert("t".into(), EntityDef {
                table_name: "t".into(),
        cluster_by: None,
                fields,
                ..Default::default()
            });

            let policy = FieldSecurity::from_table("t", &[], &graph);

            // 无 hidden/sensitive 策略时，所有字段 apply 应返回原值
            for i in 0..n_fields {
                let fname = format!("f{i}");
                let val = json!("data");
                let r1 = policy.apply(&fname, &val);
                let r2 = policy.apply(&fname, &val);
                prop_assert_eq!(&r1, &r2, "apply 应确定性：{}", fname);
                prop_assert_eq!(&r1, &Some(val.clone()), "普通字段应返回原值");
            }
        }
    }

    // 不变量 4: columnar_left_hash_join_i64 行数守恒 —
    // LEFT JOIN 结果行数 ≥ 左表行数（每行至少产生一个匹配或 NULL 标记）。
    proptest! {
        #[test]
        fn proptest_left_join_preserves_all_left_rows(
            left in proptest::collection::vec(0..8i64, 1..15),
            right in proptest::collection::vec(0..8i64, 0..15),
        ) {
            let matches = columnar_join::columnar_left_hash_join_i64(&left, &right);

            prop_assert!(
                matches.len() >= left.len(),
                "LEFT JOIN 结果 {} 应 ≥ 左表行数 {}",
                matches.len(),
                left.len()
            );
        }
    }
}
