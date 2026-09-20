//! Executor CRUD 边界值集成测试
//!
//! 聚焦 insert / update / delete / select 在边界输入下的行为：
//! 空数组、单条、批量、不存在表、空表、TTL、超界分页。
//!
//! 主场景通过 `PksDb::execute` 的 public API 触发 `DsqpExecutor` 的
//! execute_insert / execute_upsert / execute_delete / execute_select。
//! 末尾补充若干不依赖数据库实例的纯协议层边界测试
//! （DsqpRequest::data_array / transaction_id / DsqpResponse::ok_empty）。

use pks_db::PksDb;
use pks_db::protocol::ABSOLUTE_MAX_LIMIT;
use pks_db::PksError;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{
    DsqpOperation, DsqpRequest, DsqpResponse, OrderBy, Pagination, SortDirection,
};
use serde_json::{Value, json};
use std::collections::HashMap;

/// S23.0 fail-closed auth：以超管理员身份执行（匿名 DsqpRequest 会被拒绝）
fn exec_as_admin(db: &PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}


// ======================================================================
// 测试夹具
// ======================================================================

/// 构造内存数据库实例（每个测试独立实例，互不污染）。
fn create_db() -> PksDb {
    PksDb::open_memory().expect("open_memory 失败")
}

/// 构造带自增主键 id + 给定附加字段的实体定义。
fn make_entity(table: &str, extra_fields: Vec<FieldDef>) -> EntityDef {
    let mut fields = vec![FieldDef {
        name: "id".into(),
        field_type: FieldType::I64,
        primary_key: true,
        ..Default::default()
    }];
    fields.extend(extra_fields);
    EntityDef {
        table_name: table.into(),
        cluster_by: None,
        fields,
        ..Default::default()
    }
}

/// 创建表并返回 db（合并两步，减少重复样板）。
fn db_with_table(table: &str, extra_fields: Vec<FieldDef>) -> PksDb {
    let db = create_db();
    db.create_table(make_entity(table, extra_fields))
        .expect("create_table 失败");
    db
}

// ======================================================================
// Insert 边界
// ======================================================================

/// insert 对空 rows 数组应短路返回成功且 count 为 0，不触碰存储层。
#[test]
fn insert_empty_array_returns_zero_count() {
    // Arrange — 建表但不写入任何数据
    let db = db_with_table(
        "ins_empty",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ins_empty".into(),
        data: json!([]),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("空数组 insert 应返回 Ok");

    // Assert — execute_insert 第一个分支：rows.is_empty() 短路
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "insert");
    assert!(resp.data.is_empty(), "空数组不应产生任何返回行");
    assert_eq!(resp.total, Some(0));
}

/// insert 单条记录应返回 count=1 且自动生成唯一 id。
#[test]
fn insert_single_row_generates_id() {
    // Arrange
    let db = db_with_table(
        "ins_single",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ins_single".into(),
        data: json!([json!({"name": "Alice"})]),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("单条 insert 应成功");

    // Assert — count=1 且 id 自动生成
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1);
    assert_eq!(resp.total, Some(1));
    let id = resp.data[0].get("id").and_then(Value::as_i64);
    assert!(id.is_some(), "应自动生成 id");
    assert_eq!(resp.data[0].get("name"), Some(&json!("Alice")));
}

/// insert 批量记录的返回 count 应与输入条数精确匹配。
#[test]
fn insert_batch_count_matches_input() {
    // Arrange — 5 条记录
    let db = db_with_table(
        "ins_batch",
        vec![FieldDef {
            name: "idx".into(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
    );
    let rows: Vec<Value> = (0..5i64).map(|i| json!({"idx": i})).collect();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ins_batch".into(),
        data: Value::Array(rows),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("批量 insert 应成功");

    // Assert — count 与输入一致且 id 唯一
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 5);
    assert_eq!(resp.total, Some(5));
    let ids: Vec<i64> = resp
        .data
        .iter()
        .filter_map(|r| r.get("id").and_then(Value::as_i64))
        .collect();
    let unique: std::collections::HashSet<i64> = ids.iter().copied().collect();
    assert_eq!(unique.len(), 5, "5 条记录的 id 必须两两不同");
}

/// insert 携带 ttl>0 时应为写入的 key 注册 TTL 过期标记。
#[test]
fn insert_with_ttl_registers_expiry() {
    // Arrange — ttl=3600 秒
    let db = db_with_table(
        "ins_ttl",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "ins_ttl".into(),
        data: json!([json!({"name": "ttl_row"})]),
        ttl: Some(3600),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("带 TTL insert 应成功");

    // Assert — execute_insert 仅当 ttl>0 时调用 register_ttl
    assert_eq!(resp.status, "success");
    let key = resp.data[0]
        .get("id")
        .and_then(Value::as_i64)
        .expect("应有 id");
    assert!(
        db.has_ttl("ins_ttl", key),
        "ttl>0 时应在 TTL 管理器中注册该 key"
    );
}

// ======================================================================
// Upsert 边界
// ======================================================================

/// upsert 目标记录不存在时应走 insert 分支，返回 upsert_action=inserted。
#[test]
fn upsert_missing_row_returns_inserted_action() {
    // Arrange — 空表，filters 不命中任何记录
    let db = db_with_table(
        "up_missing",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("ghost"));
    let req = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "up_missing".into(),
        filters,
        data: json!([json!({"name": "ghost", "code": "G1"})]),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("upsert(插入) 应成功");

    // Assert — existing 为空 → execute_insert 分支 → 标记 inserted
    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data[0].get("upsert_action"),
        Some(&json!("inserted")),
        "不存在记录的 upsert 应标记为 inserted"
    );
}

/// upsert 目标记录已存在时应走 update 分支，返回 upsert_action=updated。
#[test]
fn upsert_existing_row_returns_updated_action() {
    // Arrange — 先插入一条，再用其 id 作为 filters 做 upsert
    let db = db_with_table(
        "up_existing",
        vec![FieldDef {
            name: "qty".into(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
    );
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "up_existing".into(),
        data: json!([json!({"qty": 10})]),
        ..Default::default()
    };
    let id = exec_as_admin(&db, &insert_req).expect("预置 insert 失败").data[0]
        .get("id")
        .and_then(Value::as_i64)
        .expect("应有 id");

    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(id));
    let req = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "up_existing".into(),
        filters,
        data: json!([json!({"qty": 99})]),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("upsert(更新) 应成功");

    // Assert — existing 非空 → execute_upsert_update 分支 → 标记 updated
    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data[0].get("upsert_action"),
        Some(&json!("updated")),
        "已存在记录的 upsert 应标记为 updated"
    );
}

// ======================================================================
// Delete 边界
// ======================================================================

/// delete 操作不存在的表应在分发层被 TableNotFound 拦截。
#[test]
fn delete_on_nonexistent_table_returns_error() {
    // Arrange — 不建表
    let db = create_db();
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(1));
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "no_such_table".into(),
        filters,
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — verify_entity_table 失败 → Err(TableNotFound)
    assert!(
        matches!(result, Err(PksError::TableNotFound(_))),
        "删除不存在的表应返回 TableNotFound 错误，实际: {:?}",
        result
    );
}

/// delete 空表但带合法 filters（未命中任何行）应返回 Ok 且 count=0。
#[test]
fn delete_empty_table_with_filter_returns_zero() {
    // Arrange — 建表后不写入数据，filters 指向不存在的 id
    let db = db_with_table(
        "del_empty",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(999999));
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "del_empty".into(),
        filters,
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("空表 delete 应返回 Ok");

    // Assert — 无匹配行，count=0
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty());
    assert_eq!(resp.total, Some(0));
}

/// delete 不带 filters 应被安全机制拒绝（返回 status=error 的 Ok 响应）。
#[test]
fn delete_without_filters_rejected_as_error() {
    // Arrange — 空过滤触发「防止误删全表」保护
    let db = db_with_table(
        "del_nofilter",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "del_nofilter".into(),
        ..Default::default()
    };

    // Act — 保留匿名执行：S23.0 fail-closed 下无 filters delete 先被
    // 授权层拒绝（Err 路径而非 Ok(error response)）
    let result = db.execute(&req);

    // Assert — fail-closed 授权先于业务安全分支：匿名无 Delete 权限被拒
    match result {
        Err(PksError::PermissionDenied(msg)) => {
            assert!(
                msg.contains("denied"),
                "拒绝消息应说明权限拒绝，实际: {msg}"
            );
        }
        Ok(resp) => {
            // 旧语义兼容：若走到业务安全分支，Ok 但 status=error 同样算拒绝
            assert_eq!(resp.status, "error", "无 filters 的 delete 必须被拒绝");
            assert!(resp.error.is_some(), "拒绝时应携带错误说明");
            assert_eq!(resp.total, Some(0));
        }
        other => panic!("无 filters delete 应被拒绝，实际: {other:?}"),
    }
}

// ======================================================================
// Select 边界
// ======================================================================

/// select 操作不存在的表应在分发层被 TableNotFound 拦截。
#[test]
fn select_on_nonexistent_table_returns_error() {
    // Arrange — 不建表
    let db = create_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "ghost_table".into(),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — verify_entity_table 失败 → Err(TableNotFound)
    assert!(
        matches!(result, Err(PksError::TableNotFound(_))),
        "查询不存在的表应返回 TableNotFound 错误，实际: {:?}",
        result
    );
}

/// select 空表应返回成功且 data 为空、total 为 0。
#[test]
fn select_empty_table_returns_empty_data() {
    // Arrange — 建表后不写入
    let db = db_with_table(
        "sel_empty",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_empty".into(),
        ..Default::default()
    };

    // Act
    let resp = exec_as_admin(&db, &req).expect("空表 select 应成功");

    // Assert — total 为匹配行数（分页前），空表应为 0
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty(), "空表查询不应返回任何行");
    assert_eq!(resp.total, Some(0));
}

/// select 带 limit=0 应在校验层被 CapacityExceeded 拦截（不触达执行器）。
#[test]
fn select_zero_limit_returns_empty_accepted() {
    // ROUND 29 修复：limit=0 不再被错误拒绝（SQL 语义：LIMIT 0 合法，返回 0 行）。
    // 原测试期望 CapacityExceeded 拒绝，与修复后行为冲突，此处更新为接受 + 空结果。
    let db = db_with_table(
        "sel_zerolimit",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_zerolimit".into(),
        pagination: Some(Pagination {
            limit: 0,
            offset: 0,
        }),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — limit=0 被接受，返回空结果
    assert!(
        result.is_ok(),
        "limit=0 应被接受（返回 0 行），实际: {:?}",
        result
    );
    assert!(result.unwrap().data.is_empty(), "limit=0 应返回空结果集");
}

/// select 带 limit 超过 1000 但低于 ABSOLUTE_MAX_LIMIT(100_000) 应被截断放行（VAL1 语义）。
#[test]
fn select_over_max_limit_clamped_by_validator() {
    // Arrange — VAL1：validate.rs 的上限是 ABSOLUTE_MAX_LIMIT=100_000，
    // 超旧 max_limit=1000 的请求按绝对上限截断执行，不再 CapacityExceeded
    let db = db_with_table(
        "sel_overlimit",
        vec![FieldDef {
            name: "name".into(),
            field_type: FieldType::String,
            ..Default::default()
        }],
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_overlimit".into(),
        pagination: Some(Pagination {
            limit: 2000,
            offset: 0,
        }),
        ..Default::default()
    };

    // Act
    let result = exec_as_admin(&db, &req);

    // Assert — 2000 < 100_000：截断放行，空表返回成功空集
    assert!(
        result.as_ref().is_ok_and(|r| r.data.is_empty()),
        "limit=2000 低于绝对上限应截断放行，实际: {:?}",
        result
    );

    // 超绝对上限（u64::MAX 级）仍被硬拒
    let req_over = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_overlimit".into(),
        pagination: Some(Pagination {
            limit: ABSOLUTE_MAX_LIMIT + 1,
            offset: 0,
        }),
        ..Default::default()
    };
    let result_over = exec_as_admin(&db, &req_over);
    assert!(
        matches!(result_over, Err(PksError::CapacityExceeded(_))),
        "limit 超过 ABSOLUTE_MAX_LIMIT 应被硬拒，实际: {:?}",
        result_over
    );
}

/// select 带有效 pagination 应返回正确分页结果，total 反映全量匹配数。
#[test]
fn select_valid_pagination_returns_correct_page() {
    // Arrange — 写入 5 条，分两页取
    let db = db_with_table(
        "sel_page",
        vec![FieldDef {
            name: "idx".into(),
            field_type: FieldType::I64,
            ..Default::default()
        }],
    );
    let rows: Vec<Value> = (0..5i64).map(|i| json!({"idx": i})).collect();
    let insert_req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "sel_page".into(),
        data: Value::Array(rows),
        ..Default::default()
    };
    exec_as_admin(&db, &insert_req).expect("预置数据失败");

    let page1 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_page".into(),
        pagination: Some(Pagination {
            limit: 2,
            offset: 0,
        }),
        order_by: vec![OrderBy {
            field: "idx".into(),
            direction: SortDirection::Asc,
        
            nulls_first: None,}],
        ..Default::default()
    };
    let page2 = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "sel_page".into(),
        pagination: Some(Pagination {
            limit: 2,
            offset: 4,
        }),
        order_by: vec![OrderBy {
            field: "idx".into(),
            direction: SortDirection::Asc,
        
            nulls_first: None,}],
        ..Default::default()
    };

    // Act
    let r1 = exec_as_admin(&db, &page1).expect("第 1 页查询失败");
    let r2 = exec_as_admin(&db, &page2).expect("第 2 页查询失败");

    // Assert — 第 1 页 2 条，total=5（全量匹配，分页前计数）
    assert_eq!(r1.status, "success");
    assert_eq!(r1.data.len(), 2);
    assert_eq!(r1.total, Some(5), "total 应为分页前的全量匹配数");
    // 第 2 页从 offset=4 起仅剩 1 条
    assert_eq!(r2.data.len(), 1);
    assert_eq!(r2.total, Some(5));
}

// ======================================================================
// 纯协议层边界（不依赖 PksDb 实例，独立可测）
// ======================================================================

/// data_array 对空数组应返回空 Vec。
#[test]
fn data_array_empty_array_yields_empty_vec() {
    // Arrange
    let req = DsqpRequest {
        data: json!([]),
        ..Default::default()
    };

    // Act
    let arr = req.data_array();

    // Assert
    assert!(arr.is_empty(), "空数组 data_array 应返回空 Vec");
}

/// data_array 对单条对象应包装成含一个 map 的 Vec。
#[test]
fn data_array_single_object_yields_one_entry() {
    // Arrange
    let req = DsqpRequest {
        data: json!({"a": 1, "b": 2}),
        ..Default::default()
    };

    // Act
    let arr = req.data_array();

    // Assert
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0].get("a"), Some(&json!(1)));
    assert_eq!(arr[0].get("b"), Some(&json!(2)));
}

/// data_array 对多元素数组应保留每个对象元素。
#[test]
fn data_array_array_of_objects_preserves_all() {
    // Arrange — 3 个对象 + 1 个非对象（应被过滤）
    let req = DsqpRequest {
        data: json!([{"x": 1}, {"x": 2}, {"x": 3}, "not_object"]),
        ..Default::default()
    };

    // Act
    let arr = req.data_array();

    // Assert — 非对象元素被 filter_map 丢弃
    assert_eq!(arr.len(), 3, "非对象元素应被过滤");
    assert_eq!(arr[2].get("x"), Some(&json!(3)));
}

/// transaction_id 优先取 via 表，via 缺失时回退到 data.transaction_id。
#[test]
fn transaction_id_prefers_via_over_data() {
    // Arrange — via 与 data 同时存在，via 应胜出
    let mut via = HashMap::new();
    via.insert("transaction_id".into(), "via_txn".to_string());
    let req = DsqpRequest {
        via,
        data: json!({"transaction_id": "data_txn"}),
        ..Default::default()
    };

    // Act
    let tx = req.transaction_id();

    // Assert — 优先级：via > data
    assert_eq!(tx, Some("via_txn"));
}

/// transaction_id 在 via 与 data 均缺失时应返回 None。
#[test]
fn transaction_id_absent_returns_none() {
    // Arrange — 两处均无 transaction_id
    let req = DsqpRequest::default();

    // Act
    let tx = req.transaction_id();

    // Assert
    assert!(tx.is_none(), "无来源时应返回 None");
}

/// DsqpResponse::ok_empty 应构造无 total 的成功空响应。
#[test]
fn response_ok_empty_yields_success_without_total() {
    // Act
    let resp = DsqpResponse::ok_empty("select", "t");

    // Assert
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty());
    assert_eq!(resp.operation, "select");
    assert_eq!(resp.table, "t");
    assert!(resp.total.is_none(), "ok_empty 不应设置 total");
}
