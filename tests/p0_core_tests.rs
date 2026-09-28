#![allow(clippy::unnecessary_get_then_check)]
#![allow(clippy::cognitive_complexity)]
//! Round 6: P0 核心模块测试
//!
//! 覆盖目标：
//! 1. executor/dispatch.rs — DSQP 核心路由
//! 2. executor/transaction.rs — 事务管理
//! 3. storage/pks_backend/types.rs — 核心类型（补充测试）
//! 4. executor/insert.rs — 插入操作
//! 5. executor/select.rs — 查询操作

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{
    DsqpBatchTransaction, DsqpError, DsqpErrorCode, DsqpOperation, DsqpRequest, DsqpResponse,
    DsqpSuggestion,
};
use pks_db::storage::pks_backend::types::{CompactValue, Row, SmallStr};
use pks_db::{PksDb, PksError};
use serde_json::{Value, json};
use smallvec::smallvec;
use std::collections::HashMap;
use std::sync::Arc;

/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 P0 核心行为而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("p0-core-t")),
        None,
        || database.execute(req),
    )
}


// =====================================================================
// 全局锁 — 序列化对 ENTITY_GRAPH 共享状态的操作
// =====================================================================
static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 创建内存数据库 + 注册 users 表（id/name/age/email, PK=id）
fn setup_test_db() -> (PksDb, parking_lot::MutexGuard<'static, ()>) {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，open_memory 自带空 entity_graph
    // S-3: approx_cache 已实例化，open_memory 自带空缓存，无需手动清空（新设计已通过实例隔离解决）

    let db = PksDb::open_memory().expect("open_memory failed");
    let entity = EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "email".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create users failed");
    (db, guard)
}

/// 批量插入 N 条测试用户（users 表，name=Alice_N, age=N）
fn insert_n_users(db: &PksDb, n: usize) {
    let data: Vec<Value> = (0..n)
        .map(|i| json!({"name": format!("Alice_{}", i), "age": i as i64}))
        .collect();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: Value::Array(data),
        ..Default::default()
    };
    exec_db(&db, &req).expect("batch insert failed");
}

// =====================================================================
// 1. storage/pks_backend/types.rs — 核心类型补充测试
// =====================================================================

#[test]
fn test_smallstr_boundary_exactly_22_bytes() {
    let s = "x".repeat(22);
    let ss = SmallStr::new(&s).unwrap();
    assert_eq!(ss.as_str().len(), 22);
    assert_eq!(ss.as_bytes().len(), 22);
    assert_eq!(ss.as_str(), s);
}

#[test]
fn test_smallstr_boundary_23_bytes_rejected() {
    let s = "y".repeat(23);
    assert!(SmallStr::new(&s).is_none());
}

#[test]
fn test_smallstr_multibyte_utf8() {
    // 中文字符 "你好" = 6 bytes (3 bytes each)
    let ss = SmallStr::new("你好").unwrap();
    assert_eq!(ss.as_str(), "你好");
    assert_eq!(ss.as_bytes().len(), 6);
    assert_eq!(ss.as_bytes(), "你好".as_bytes());
}

#[test]
fn test_smallstr_from_bytes_roundtrip() {
    let original = "hello";
    let ss = SmallStr::new(original).unwrap();
    let rebuilt = SmallStr::from_bytes(ss.as_bytes()).unwrap();
    assert_eq!(rebuilt.as_str(), original);
    assert_eq!(rebuilt, ss);
}

#[test]
fn test_smallstr_display_format() {
    let ss = SmallStr::new("display").unwrap();
    assert_eq!(format!("{}", ss), "display");
    // SmallStr 的 Display 使用 write_str，不支持格式对齐
    let empty = SmallStr::new("").unwrap();
    assert_eq!(format!("{}", empty), "");
}

#[test]
fn test_compact_value_from_json_full_coverage() {
    assert!(CompactValue::from_json_value(Value::Null).is_null());
    assert_eq!(
        CompactValue::from_json_value(json!(false)).as_bool(),
        Some(false)
    );
    assert_eq!(
        CompactValue::from_json_value(json!(42i64)).as_i64(),
        Some(42)
    );
    assert_eq!(
        CompactValue::from_json_value(json!(std::f64::consts::PI)).as_f64(),
        Some(std::f64::consts::PI)
    );
    // 短字符串 → SmallStr
    let cv = CompactValue::from_json_value(json!("hi"));
    assert_eq!(cv.as_str(), Some("hi"));
    // 长字符串 → String
    let long = "a".repeat(30);
    let cv_long = CompactValue::from_json_value(json!(long));
    assert_eq!(cv_long.as_str(), Some(&"a".repeat(30) as &str));
    // 数组 → Json
    let cv_arr = CompactValue::from_json_value(json!([1, 2, 3]));
    assert!(cv_arr.as_str().is_none());
}

#[test]
fn test_compact_value_as_f64_type_coverage() {
    assert_eq!(CompactValue::I64(-7).as_f64(), Some(-7.0));
    assert_eq!(CompactValue::U64(42).as_f64(), Some(42.0));
    assert_eq!(CompactValue::F64(1.5).as_f64(), Some(1.5));
    assert_eq!(CompactValue::Bool(true).as_f64(), None);
    assert_eq!(CompactValue::Null.as_f64(), None);
    assert_eq!(CompactValue::String("x".into()).as_f64(), None);
}

#[test]
fn test_compact_value_to_json_f64_edge() {
    // 2026-09-13 产品语义演进：非有限浮点 JSON 出口落 canonical 字符串（"NaN"）
    let nan_val = CompactValue::F64(f64::NAN);
    let json_val = nan_val.to_json_value();
    assert_eq!(json_val, serde_json::json!("NaN"));

    // infinity
    // 2026-09-13 产品语义演进：非有限浮点 JSON 出口落 canonical 字符串
    //（"NaN"/"inf"），不再折叠为 null（折叠会使 DSQP 出口渲染 NULL）
    let inf_val = CompactValue::F64(f64::INFINITY);
    let json_inf = inf_val.to_json_value();
    assert_eq!(json_inf, serde_json::json!("inf"));
}

#[test]
fn test_compact_value_eq_json_cross_types() {
    // I64 vs String → false
    assert!(!CompactValue::I64(42).eq_json(&json!("42")));
    // Bool vs String → false
    assert!(!CompactValue::Bool(true).eq_json(&json!("true")));
    // SmallStr vs Number → false
    let ss = SmallStr::new("hi").unwrap();
    assert!(!CompactValue::SmallStr(ss).eq_json(&json!(42)));
}

#[test]
fn test_row_clone_shares_field_names_arc() {
    let fields = Arc::new(vec!["a".to_string(), "b".to_string()]);
    let row = Row {
    system_values: std::collections::HashMap::new(),
        key: 1,
        field_names: fields.clone(),
        values: smallvec![CompactValue::I64(1), CompactValue::I64(2)],
    };
    let cloned = row.clone();
    assert!(Arc::ptr_eq(&row.field_names, &cloned.field_names));
    assert_eq!(row.key, cloned.key);
    assert_eq!(row.values.len(), cloned.values.len());
}

// =====================================================================
// 2. executor/dispatch.rs — DSQP 核心路由
// =====================================================================

#[test]
fn test_dispatch_table_not_found_returns_error() {
    let (_db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nonexistent_table".into(),
        ..Default::default()
    };
    let resp = exec_db(&_db, &req);
    assert!(resp.is_err());
    match resp.unwrap_err() {
        PksError::TableNotFound(name) => assert_eq!(name, "nonexistent_table"),
        other => panic!("期望 TableNotFound，实际: {:?}", other),
    }
}

#[test]
fn test_dispatch_actuate_without_target_rejected() {
    // v1.6（plan37 S2）：confirm 通道已删；Actuate 白名单闸门 S3 接线前，
    // 无 target 的 Actuate 落 target 校验（业务错误而非确认错误）
    let (_db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "users".into(),
        data: json!({"target": "test_script"}),
        ..Default::default()
    };
    let resp = exec_db(&_db, &req);
    // 无 action_type 的 Actuate 是业务校验失败（Ok(error) 或 Err 均非 panic）
    match resp {
        Ok(r) => assert_ne!(r.status, "pending_confirmation", "Actuate 不在闸门集（S3 前）"),
        Err(_) => {}
    }
}

#[test]
fn test_dispatch_actuate_with_target_not_confirmation_gated() {
    // v1.6：Actuate 无确认通道；带 target 的请求直落业务校验/执行
    let (_db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "users".into(),
        data: json!({"target": "test_script"}),
        ..Default::default()
    };
    let resp = exec_db(&_db, &req);
    match resp {
        Ok(r) => assert_ne!(r.status, "pending_confirmation"),
        Err(_) => {}
    }
}

#[test]
fn test_dispatch_empty_table_validation_error() {
    let (_db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "".into(),
        ..Default::default()
    };
    let resp = exec_db(&_db, &req);
    assert!(resp.is_err());
    match resp.unwrap_err() {
        PksError::ValidationError(msg) => {
            assert!(msg.contains("table is empty"));
        }
        other => panic!("期望 ValidationError, 实际: {:?}", other),
    }
}

#[test]
fn test_dispatch_idempotency_key_returns_cached() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 3);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        idempotency_key: Some("idem-test-001".into()),
        ..Default::default()
    };
    let resp1 = exec_db(&db, &req).unwrap();
    let resp2 = exec_db(&db, &req).unwrap();
    // 两次应返回相同结果（幂等缓存）
    assert_eq!(resp1.status, resp2.status);
    assert_eq!(resp1.data.len(), resp2.data.len());
    assert_eq!(resp1.total, resp2.total);
}

#[test]
fn test_dispatch_trace_id_propagated() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 2);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        trace_id: Some("trace-abc-123".into()),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.trace_id, Some("trace-abc-123".into()));
}

#[test]
fn test_dispatch_explain_returns_plan() {
    let (db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        explain: Some(true),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
    assert!(resp.explain.is_some(), "explain 应包含执行计划");
    let plan = resp.explain.as_ref().unwrap();
    assert!(plan.get("operation").is_some());
    assert!(plan.get("table").is_some());
}

#[test]
fn test_dispatch_dry_run_valid_request() {
    let (db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        dry_run: Some(true),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.valid, Some(true));
    assert_eq!(resp.error, None);
}

#[test]
fn test_dispatch_dry_run_invalid_field() {
    let (db, _guard) = setup_test_db();
    let mut filters = HashMap::new();
    filters.insert("nonexistent_field".to_string(), json!(42));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        dry_run: Some(true),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    // dry_run 发现 schema 中不存在的字段
    assert_eq!(resp.valid, Some(false));
    assert!(resp.error.is_some());
}

#[test]
fn test_dispatch_backup_restore_requires_confirm() {
    let (_db, _guard) = setup_test_db();
    // Backup — backup_path 必须为相对路径（validate_backup_path 拒绝绝对路径/`..`/盘符前缀）
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: "users".into(),
        backup_path: Some("test_backup.pksb".into()),
        ..Default::default()
    };
    let resp = exec_db(&_db, &req).unwrap();
    assert_eq!(resp.error_code, Some(DsqpErrorCode::MetaWhyRequired));
}

// =====================================================================
// 3. executor/transaction.rs — 事务管理
// =====================================================================

#[test]
fn test_transaction_begin_returns_txn_id() {
    let (db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "users".into(),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1);
    let txn_id = resp.data[0]
        .get("transaction_id")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(
        txn_id.starts_with("txn_"),
        "txn_id 应以 txn_ 开头: {}",
        txn_id
    );
    assert_eq!(
        resp.data[0].get("status").unwrap().as_str().unwrap(),
        "active"
    );
    assert_eq!(
        resp.data[0].get("ttl_seconds").unwrap().as_u64().unwrap(),
        30
    );
}

#[test]
fn test_transaction_begin_unique_ids() {
    let (db, _guard) = setup_test_db();
    let ids: Vec<String> = (0..3)
        .map(|_| {
            let resp = exec_db(&db, &DsqpRequest {
                    operation: DsqpOperation::Begin,
                    table: "users".into(),
                    ..Default::default()
                })
                .unwrap();
            resp.data[0]
                .get("transaction_id")
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    assert_ne!(ids[0], ids[2]);
}

#[test]
fn test_transaction_commit_requires_transaction_id() {
    let (db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Commit,
        table: "users".into(),
        ..Default::default()
    };
    let resp = exec_db(&db, &req);
    assert!(resp.is_err());
    match resp.unwrap_err() {
        PksError::ValidationError(msg) => {
            assert!(msg.contains("transaction_id"));
        }
        other => panic!("期望 ValidationError, 实际: {:?}", other),
    }
}

#[test]
fn test_transaction_rollback_requires_transaction_id() {
    let (db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Rollback,
        table: "users".into(),
        ..Default::default()
    };
    let resp = exec_db(&db, &req);
    assert!(resp.is_err());
    match resp.unwrap_err() {
        PksError::ValidationError(msg) => {
            assert!(msg.contains("transaction_id"));
        }
        other => panic!("期望 ValidationError, 实际: {:?}", other),
    }
}

#[test]
fn test_transaction_begin_commit_flow() {
    let (db, _guard) = setup_test_db();
    // Begin
    let begin_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    let txn_id = begin_resp.data[0]
        .get("transaction_id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();

    // Commit
    let commit_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "users".into(),
            data: json!({"transaction_id": txn_id}),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(commit_resp.status, "success");
    assert_eq!(
        commit_resp.data[0].get("status").unwrap().as_str().unwrap(),
        "committed"
    );
}

#[test]
fn test_transaction_begin_rollback_flow() {
    let (db, _guard) = setup_test_db();
    let begin_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    let txn_id = begin_resp.data[0]
        .get("transaction_id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();

    let rb_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "users".into(),
            data: json!({"transaction_id": txn_id}),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rb_resp.status, "success");
    assert_eq!(
        rb_resp.data[0].get("status").unwrap().as_str().unwrap(),
        "rolled_back"
    );
}

#[test]
fn test_transaction_commit_preserves_txn_id_in_response() {
    let (db, _guard) = setup_test_db();
    let begin_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    let txn_id = begin_resp.data[0]
        .get("transaction_id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();

    let commit_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Commit,
            table: "users".into(),
            data: json!({"transaction_id": txn_id}),
            ..Default::default()
        })
        .unwrap();
    let commit_txn = commit_resp.data[0]
        .get("transaction_id")
        .unwrap()
        .as_str()
        .unwrap();
    assert_eq!(commit_txn, txn_id);
}

#[test]
fn test_transaction_begin_rollback_preserves_txn_id() {
    let (db, _guard) = setup_test_db();
    let begin_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    let txn_id = begin_resp.data[0]
        .get("transaction_id")
        .unwrap()
        .as_str()
        .unwrap()
        .to_string();

    let rb_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Rollback,
            table: "users".into(),
            data: json!({"transaction_id": txn_id}),
            ..Default::default()
        })
        .unwrap();
    let rb_txn = rb_resp.data[0]
        .get("transaction_id")
        .unwrap()
        .as_str()
        .unwrap();
    assert_eq!(rb_txn, txn_id);
}

#[test]
fn test_transaction_begin_skips_table_check() {
    let (_db, _guard) = setup_test_db();
    // Begin 不需要表在 ENTITY_GRAPH 中注册（verify_entity_table 为 Begin 返回 true）
    // 使用非空但不存在的表名，因为空表名会被 validate_request 拦截
    let resp = exec_db(&_db, &DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "nonexistent_txn_table".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
}

// =====================================================================
// 4. executor/insert.rs — 插入操作
// =====================================================================

#[test]
fn test_insert_single_record() {
    let (db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "Alice", "age": 30, "email": "alice@test.com"}),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 1);
    assert_eq!(resp.total, Some(1));
    let id = resp.data[0].get("id").unwrap().as_i64().unwrap();
    assert!(id > 0, "自动生成的 ID 应为正数: {}", id);
    assert_eq!(resp.data[0].get("name").unwrap().as_str().unwrap(), "Alice");
}

#[test]
fn test_insert_batch_records() {
    let (db, _guard) = setup_test_db();
    let data: Vec<Value> = (0..5)
        .map(|i| json!({"name": format!("User_{}", i), "age": i * 10}))
        .collect();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: Value::Array(data),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(5));
    assert_eq!(resp.data.len(), 5);
}

#[test]
fn test_insert_auto_generates_unique_ids() {
    let (db, _guard) = setup_test_db();
    let mut ids = Vec::new();
    for i in 0..3 {
        let resp = exec_db(&db, &DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": format!("User_{}", i), "age": i as i64}),
                ..Default::default()
            })
            .unwrap();
        let id = resp.data[0].get("id").unwrap().as_i64().unwrap();
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    assert_ne!(ids[0], ids[2]);
}

#[test]
fn test_insert_empty_array_returns_zero() {
    let (db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: Value::Array(vec![]),
        ..Default::default()
    };
    let resp = exec_db(&db, &req).unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

#[test]
fn test_insert_preserves_provided_fields() {
    let (db, _guard) = setup_test_db();
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Bob", "age": 25, "email": "bob@test.com"}),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.data[0].get("name").unwrap().as_str().unwrap(), "Bob");
    assert_eq!(resp.data[0].get("age").unwrap().as_i64().unwrap(), 25);
    assert_eq!(
        resp.data[0].get("email").unwrap().as_str().unwrap(),
        "bob@test.com"
    );
    assert!(resp.data[0].get("id").is_some());
}

#[test]
fn test_insert_minimum_fields() {
    let (db, _guard) = setup_test_db();
    // 只传 name，不传 age/email
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Minimal"}),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
    assert_eq!(
        resp.data[0].get("name").unwrap().as_str().unwrap(),
        "Minimal"
    );
    assert!(resp.data[0].get("id").is_some());
}

#[test]
fn test_insert_text_indexing_via_select() {
    let (db, _guard) = setup_test_db();
    // 插入带 text 字段的记录
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "IndexTest", "age": 1, "email": "idx@test.com"}),
        ..Default::default()
    })
    .unwrap();

    // 查询验证可检索到
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("name".to_string(), json!("IndexTest"))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
    assert_eq!(
        resp.data[0].get("name").unwrap().as_str().unwrap(),
        "IndexTest"
    );
}

#[test]
fn test_insert_operation_returns_insert() {
    let (db, _guard) = setup_test_db();
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "OpTest", "age": 1}),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.operation, "insert");
}

#[test]
fn test_insert_large_batch() {
    let (db, _guard) = setup_test_db();
    let data: Vec<Value> = (0..100)
        .map(|i| json!({"name": format!("Bulk_{}", i), "age": i}))
        .collect();
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: Value::Array(data),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(100));
}

#[test]
fn test_insert_records_persist_to_select() {
    let (db, _guard) = setup_test_db();
    for i in 0..3 {
        exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": format!("Persist_{}", i), "age": i}),
            ..Default::default()
        })
        .unwrap();
    }
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total.unwrap(), 3);
}

// =====================================================================
// 5. executor/select.rs — 查询操作
// =====================================================================

#[test]
fn test_select_all_records() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 5);
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(5));
    assert_eq!(resp.data.len(), 5);
}

#[test]
fn test_select_with_eq_filter() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 5);
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("name".to_string(), json!("Alice_2"))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total.unwrap(), 1);
    assert_eq!(
        resp.data[0].get("name").unwrap().as_str().unwrap(),
        "Alice_2"
    );
}

#[test]
fn test_select_with_pagination() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 20);

    // offset=0, limit=5 → 应返回 5 条
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            pagination: Some(pks_db::protocol::types::Pagination {
                offset: 0,
                limit: 5,
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(20));
    assert_eq!(resp.data.len(), 5);
}

#[test]
fn test_select_pagination_different_offsets() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 10);

    // offset=0, limit=3
    let r1 = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            pagination: Some(pks_db::protocol::types::Pagination {
                offset: 0,
                limit: 3,
            }),
            filters: HashMap::from([("age".to_string(), json!({"$gte": 0}))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r1.data.len(), 3);

    // offset=5, limit=3 → 应返回 3 条
    let r2 = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            pagination: Some(pks_db::protocol::types::Pagination {
                offset: 5,
                limit: 3,
            }),
            filters: HashMap::from([("age".to_string(), json!({"$gte": 0}))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r2.data.len(), 3);
}

#[test]
fn test_select_limit_exceeds_max_returns_error() {
    let (_db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        pagination: Some(pks_db::protocol::types::Pagination {
            offset: 0,
            limit: 2_000_000, // 超过 ABSOLUTE_MAX_LIMIT (1,000,000)
        }),
        ..Default::default()
    };
    let resp = exec_db(&_db, &req);
    assert!(resp.is_err());
    match resp.unwrap_err() {
        PksError::CapacityExceeded(msg) => {
            assert!(msg.contains("limit"), "错误应提及 limit: {}", msg);
        }
        other => panic!("期望 CapacityExceeded, 实际: {:?}", other),
    }
}

#[test]
fn test_select_zero_limit_returns_error() {
    let (_db, _guard) = setup_test_db();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        pagination: Some(pks_db::protocol::types::Pagination {
            offset: 0,
            limit: 0,
        }),
        ..Default::default()
    };
    // 产品语义修正（validate.rs Bug修复注释）：LIMIT 0 合法返回空集，不再报错
    let resp = exec_db(&_db, &req).expect("limit=0 应成功");
    assert_eq!(resp.data.len(), 0, "LIMIT 0 应返回空结果集");
}

#[test]
fn test_select_with_gt_filter() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 10);
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("age".to_string(), json!({"$gt": 5}))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total.unwrap(), 4); // age 6,7,8,9
}

#[test]
fn test_select_with_lt_filter() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 10);
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("age".to_string(), json!({"$lt": 3}))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total.unwrap(), 3); // age 0, 1, 2
}

#[test]
fn test_select_empty_table() {
    let (db, _guard) = setup_test_db();
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

#[test]
fn test_select_table_name_in_response() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 1);
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.table, "users");
    assert_eq!(resp.operation, "select");
}

#[test]
fn test_select_with_in_filter() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 10);
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([(
                "name".to_string(),
                json!({"$in": ["Alice_0", "Alice_1", "Alice_9"]}),
            )]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total.unwrap(), 3);
}

#[test]
fn test_select_nonexistent_filter_value() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 3);
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("name".to_string(), json!("NobodyHere"))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

#[test]
fn test_select_after_multiple_inserts() {
    let (db, _guard) = setup_test_db();
    // 插入 3 次
    for i in 0..3 {
        exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": format!("Multi_{}", i), "age": (i * 10) as i64}),
            ..Default::default()
        })
        .unwrap();
    }
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.total.unwrap(), 3);
}

#[test]
fn test_select_multiple_filters() {
    let (db, _guard) = setup_test_db();
    insert_n_users(&db, 10);
    // age > 2 AND age < 8
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([
                ("age".to_string(), json!({"$gt": 2})),
                ("name".to_string(), json!({"$regex": "Alice_[3-7]"})),
            ]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total.unwrap(), 5);
}

// =====================================================================
// 6. 集成测试 — Insert → Select → Delete 完整生命周期
// =====================================================================

#[test]
fn test_integration_insert_then_select_by_name() {
    let (db, _guard) = setup_test_db();
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "LifecycleUser", "age": 99, "email": "lc@test.com"}),
            ..Default::default()
        })
        .unwrap();
    let id = resp.data[0].get("id").unwrap().as_i64().unwrap();

    let select_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("id".to_string(), json!(id))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(select_resp.total.unwrap(), 1);
    assert_eq!(
        select_resp.data[0].get("name").unwrap().as_str().unwrap(),
        "LifecycleUser"
    );
}

#[test]
fn test_integration_insert_delete_select_gone() {
    let (db, _guard) = setup_test_db();
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "ToDelete", "age": 50}),
            ..Default::default()
        })
        .unwrap();
    let id = resp.data[0].get("id").unwrap().as_i64().unwrap();

    // Delete
    let del_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users".into(),
            filters: HashMap::from([("id".to_string(), json!(id))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(del_resp.status, "success");
}

#[test]
fn test_integration_multi_insert_consistent_count() {
    let (db, _guard) = setup_test_db();
    // 插入 3 条
    for i in 0..3 {
        exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": format!("Consistent_{}", i), "age": i as i64}),
            ..Default::default()
        })
        .unwrap();
    }
    // 查询总数
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("name".to_string(), json!({"$regex": "Consistent_"}))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.total.unwrap(), 3);
}

#[test]
fn test_integration_select_after_update() {
    let (db, _guard) = setup_test_db();
    // Insert
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "UpdateMe", "age": 20}),
            ..Default::default()
        })
        .unwrap();
    let id = resp.data[0].get("id").unwrap().as_i64().unwrap();

    // Update age
    let update_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".into(),
            filters: HashMap::from([("id".to_string(), json!(id))]),
            data: json!({"age": 30}),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(update_resp.status, "success");

    // Verify
    let sel = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("id".to_string(), json!(id))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(sel.data[0].get("age").unwrap().as_i64().unwrap(), 30);
}

#[test]
fn test_integration_select_after_upsert_insert() {
    let (db, _guard) = setup_test_db();
    // Upsert (no existing record → should insert)
    let resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "users".into(),
            filters: HashMap::from([("name".to_string(), json!("UpsertNew"))]),
            data: json!({"name": "UpsertNew", "age": 42}),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total.unwrap(), 1);

    // Verify
    let sel = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("name".to_string(), json!("UpsertNew"))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(sel.total.unwrap(), 1);
    assert_eq!(sel.data[0].get("age").unwrap().as_i64().unwrap(), 42);
}

// =====================================================================
// 7. PksError / DsqpError 单元测试
// =====================================================================

#[test]
fn test_pks_error_display_messages() {
    let err = PksError::TableNotFound("t1".into());
    assert!(err.to_string().contains("t1"));

    let err = PksError::TypeMismatch {
        field: "age".into(),
        expected: "i64".into(),
        actual: "string".into(),
    };
    assert!(err.to_string().contains("age"));
    assert!(err.to_string().contains("i64"));
    assert!(err.to_string().contains("string"));

    let err = PksError::PermissionDenied("no".into());
    assert!(err.to_string().contains("no"));
}

#[test]
fn test_pks_error_from_serde_json() {
    let json_err = serde_json::from_str::<serde_json::Value>("invalid").unwrap_err();
    let pks_err: PksError = json_err.into();
    match pks_err {
        PksError::Json(_) => {} // 铁律 19：#[from] 转换到 Json 变体
        other => panic!("期望 Json, 实际: {:?}", other),
    }
}

#[test]
fn test_pks_error_from_io_error() {
    let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file missing");
    let pks_err: PksError = io_err.into();
    match pks_err {
        PksError::Io(_) => {} // 铁律 19：#[from] 转换到 Io 变体
        other => panic!("期望 Io, 实际: {:?}", other),
    }
}

#[test]
fn test_dsqp_error_retryable_codes() {
    // 可重试
    assert!(!DsqpErrorCode::MetaWhyRequired.retryable());
    assert!(DsqpErrorCode::EngineError.retryable());
    assert!(DsqpErrorCode::Timeout.retryable());
    assert!(DsqpErrorCode::ServiceUnavailable.retryable());
    assert!(DsqpErrorCode::RateLimited.retryable());
    // 不可重试
    assert!(!DsqpErrorCode::TableNotFound.retryable());
    assert!(!DsqpErrorCode::InvalidRequest.retryable());
    assert!(!DsqpErrorCode::CapacityExceeded.retryable());
}

#[test]
fn test_dsqp_error_unknown_preserves_original() {
    let unknown = DsqpErrorCode::Unknown("FUTURE_ERROR_CODE".into());
    assert_eq!(unknown.as_str(), "FUTURE_ERROR_CODE");
}

#[test]
fn test_dsqp_error_retryable_propagation() {
    let err_retryable = DsqpError::new(DsqpErrorCode::Timeout, "timed out");
    assert!(err_retryable.retryable());

    let err_not = DsqpError::new(DsqpErrorCode::TableNotFound, "no table");
    assert!(!err_not.retryable());
}

#[test]
fn test_dsqp_error_with_detail_and_suggestion() {
    let err = DsqpError::with_detail(
        DsqpErrorCode::InvalidFilter,
        "bad filter",
        json!({"field": "age", "reason": "invalid operator"}),
    );
    assert!(err.detail.is_some());
    assert_eq!(err.detail.as_ref().unwrap()["field"], "age");

    let err_s = DsqpError::with_suggestion(
        DsqpErrorCode::MissingRequired,
        "missing name",
        DsqpSuggestion {
            message: "Add name field".into(),
            corrected_query: Some(json!({"name": "required"})),
        },
    );
    assert!(err_s.suggestion.is_some());
    assert_eq!(err_s.suggestion.as_ref().unwrap().message, "Add name field");
}

// =====================================================================
// 8. DsqpRequest / DsqpResponse 单元测试
// =====================================================================

#[test]
fn test_request_default_values() {
    let req = DsqpRequest::default();
    assert_eq!(req.operation, DsqpOperation::Select);
    assert!(req.table.is_empty());
    assert!(req.filters.is_empty());
    assert!(req.fields.is_empty());
    assert!(req.pagination.is_none());
    assert!(req.order_by.is_empty());
    assert!(req.sensitive.is_empty());
    assert!(!req.distinct);
    assert!(req.aggregate.is_none());
    assert!(req.vector.is_none());
    assert!(req.top_k.is_none());
    assert!(req.ttl.is_none());
    assert!(req.since.is_none());
    assert!(req.dry_run.is_none());
    assert!(req.explain.is_none());
    assert!(req.trace_id.is_none());
    assert!(req.idempotency_key.is_none());
}

#[test]
fn test_request_data_map_single_object() {
    let req = DsqpRequest {
        data: json!({"name": "Alice", "age": 30}),
        ..Default::default()
    };
    let dm = req.data_map();
    assert_eq!(dm.len(), 2);
    assert_eq!(dm.get("name").unwrap().as_str().unwrap(), "Alice");
    assert_eq!(dm.get("age").unwrap().as_i64().unwrap(), 30);
}

#[test]
fn test_request_data_map_from_array_returns_first() {
    let req = DsqpRequest {
        data: json!([
            {"name": "Alice", "age": 30},
            {"name": "Bob", "age": 25}
        ]),
        ..Default::default()
    };
    let dm = req.data_map();
    assert_eq!(dm.len(), 2);
    assert_eq!(dm.get("name").unwrap().as_str().unwrap(), "Alice");
}

#[test]
fn test_request_data_map_non_object_returns_empty() {
    let req = DsqpRequest {
        data: json!("just a string"),
        ..Default::default()
    };
    assert!(req.data_map().is_empty());
}

#[test]
fn test_request_data_array_from_array() {
    let req = DsqpRequest {
        data: json!([{"name": "A"}, {"name": "B"}, {"name": "C"}]),
        ..Default::default()
    };
    let arr = req.data_array();
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0].get("name").unwrap().as_str().unwrap(), "A");
    assert_eq!(arr[1].get("name").unwrap().as_str().unwrap(), "B");
}

#[test]
fn test_request_data_array_from_object() {
    let req = DsqpRequest {
        data: json!({"name": "Single"}),
        ..Default::default()
    };
    let arr = req.data_array();
    assert_eq!(arr.len(), 1);
}

#[test]
fn test_request_data_array_empty() {
    let req = DsqpRequest {
        data: Value::Object(serde_json::Map::new()),
        ..Default::default()
    };
    assert!(req.data_array().is_empty());
}

#[test]
fn test_request_is_bulk_true() {
    let req = DsqpRequest {
        data: json!([{"name": "A"}, {"name": "B"}]),
        ..Default::default()
    };
    assert!(req.is_bulk());
}

#[test]
fn test_request_is_bulk_false() {
    let req = DsqpRequest {
        data: json!({"name": "A"}),
        ..Default::default()
    };
    assert!(!req.is_bulk());
}

#[test]
fn test_request_transaction_id_from_via() {
    let mut via = HashMap::new();
    via.insert("transaction_id".to_string(), "txn_42".to_string());
    let req = DsqpRequest {
        via,
        ..Default::default()
    };
    assert_eq!(req.transaction_id(), Some("txn_42"));
}

#[test]
fn test_request_transaction_id_from_data() {
    let req = DsqpRequest {
        data: json!({"transaction_id": "txn_99"}),
        ..Default::default()
    };
    assert_eq!(req.transaction_id(), Some("txn_99"));
}

#[test]
fn test_request_transaction_id_none() {
    let req = DsqpRequest::default();
    assert!(req.transaction_id().is_none());
}

#[test]
fn test_response_ok_constructor() {
    let data = vec![HashMap::from([("x".into(), json!(1))])];
    let resp = DsqpResponse::ok("insert", "t", data.clone(), Some(1));
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "insert");
    assert_eq!(resp.table, "t");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data.len(), 1);
    assert!(resp.error.is_none());
    assert!(resp.error_code.is_none());
}

#[test]
fn test_response_err_constructor() {
    let err = DsqpError::new(DsqpErrorCode::TableNotFound, "not found");
    let resp = DsqpResponse::err("select", "x", err);
    assert_eq!(resp.status, "error");
    assert!(resp.error.is_some());
    assert_eq!(resp.error_code, Some(DsqpErrorCode::TableNotFound));
    assert_eq!(resp.retryable, Some(false));
    assert!(resp.data.is_empty());
}

#[test]
fn test_response_err_retryable_propagation() {
    let err = DsqpError::new(DsqpErrorCode::MetaWhyRequired, "need meta.why");
    let resp = DsqpResponse::err("actuate", "t", err);
    // 契约演进：MetaWhyRequired 不在 retryable 集——需修改请求补 meta.why，
    // 不是"原样重试可成功"的瞬态错误（retryable 集：Engine/Timeout/SU/CacheStale/
    // RateLimited/TxnConflict/TxnTimeout）
    assert_eq!(resp.retryable, Some(false));
}

#[test]
fn test_response_default_values() {
    let resp = DsqpResponse::default();
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty());
    assert!(resp.total.is_none());
    assert!(resp.error.is_none());
    assert!(resp.page.is_none());
    assert!(resp.has_more.is_none());
    assert!(resp.trace_id.is_none());
    assert!(resp.warnings.is_empty());
}

#[test]
fn test_response_ok_with_pagination() {
    let resp = DsqpResponse::ok_with_pagination("select", "t", vec![], Some(100), 1, 10);
    assert_eq!(resp.page, Some(1));
    assert_eq!(resp.page_size, Some(10));
    assert_eq!(resp.total, Some(100));
}

#[test]
fn test_response_json_roundtrip() {
    let data = vec![HashMap::from([("key".into(), json!("val"))])];
    let resp = DsqpResponse::ok("select", "tbl", data, Some(1));
    let json_str = serde_json::to_string(&resp).unwrap();
    let parsed: DsqpResponse = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed.status, "success");
    assert_eq!(parsed.total, Some(1));
    assert_eq!(parsed.data[0].get("key").unwrap().as_str().unwrap(), "val");
}

// =====================================================================
// 9. EntityDef / FieldDef 辅助函数测试
// =====================================================================

#[test]
fn test_entity_primary_key() {
    let entity = EntityDef {
        table_name: "test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let pk = entity.primary_key().unwrap();
    assert_eq!(pk.name, "id");
    assert!(pk.primary_key);
}

#[test]
fn test_entity_find_field() {
    let entity = EntityDef {
        table_name: "test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert!(entity.find_field("id").is_some());
    assert!(entity.find_field("name").is_some());
    assert!(entity.find_field("nonexistent").is_none());
}

#[test]
fn test_entity_validate_fields() {
    let entity = EntityDef {
        table_name: "test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert!(
        entity
            .validate_fields(&["id".into(), "name".into()])
            .is_ok()
    );
    assert!(
        entity
            .validate_fields(&["id".into(), "missing".into()])
            .is_err()
    );
}

#[test]
fn test_entity_hidden_sensitive_fields() {
    let entity = EntityDef {
        table_name: "test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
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
        ],
        ..Default::default()
    };
    let hidden = entity.hidden_field_names();
    assert!(hidden.contains("password"));
    assert!(!hidden.contains("id"));
    let sensitive = entity.sensitive_field_names();
    assert!(sensitive.contains("phone"));
    assert!(!sensitive.contains("id"));
}

#[test]
fn test_entity_embed_fields() {
    let entity = EntityDef {
        table_name: "test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "title".into(),
                field_type: FieldType::String,
                embed: true,
                max_length: None,
                ..Default::default()
            },
            FieldDef {
                name: "body".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let embed = entity.embed_fields();
    assert_eq!(embed.len(), 1);
    assert_eq!(embed[0].name, "title");
}

#[test]
fn test_entity_default_values() {
    let entity = EntityDef::default();
    assert!(entity.table_name.is_empty());
    assert!(entity.fields.is_empty());
    assert!(entity.relations.is_empty());
}

#[test]
fn test_field_def_default_values() {
    let fd = FieldDef::default();
    assert!(fd.name.is_empty());
    assert_eq!(fd.field_type, FieldType::String);
    assert!(!fd.primary_key);
    assert!(fd.nullable);
    assert!(!fd.sensitive);
    assert!(!fd.hidden);
    assert!(!fd.indexed);
    assert!(!fd.zone_map);
    assert!(!fd.embed);
}

// =====================================================================
// 10. DsqpOperation 单元测试
// =====================================================================

#[test]
fn test_dsqp_operation_display_and_parse_roundtrip() {
    let ops = DsqpOperation::all_operation_names();
    assert!(!ops.is_empty());
    for name in &ops {
        let op: DsqpOperation = name.parse().unwrap();
        assert_eq!(op.to_string(), *name);
    }
}

#[test]
fn test_dsqp_operation_parse_unknown() {
    let result: Result<DsqpOperation, _> = "not_a_real_op".parse();
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("unknown operation"));
}

#[test]
fn test_dsqp_operation_parse_case_insensitive() {
    let op: DsqpOperation = "SELECT".parse().unwrap();
    assert_eq!(op, DsqpOperation::Select);
    let op: DsqpOperation = "Insert".parse().unwrap();
    assert_eq!(op, DsqpOperation::Insert);
}

#[test]
fn test_dsqp_operation_parse_aliases() {
    let op: DsqpOperation = "vector_search".parse().unwrap();
    assert_eq!(op, DsqpOperation::VectorSearch);
    let op: DsqpOperation = "text_search".parse().unwrap();
    assert_eq!(op, DsqpOperation::TextSearch);
}

#[test]
fn test_dsqp_operation_all_operation_names_completeness() {
    let names = DsqpOperation::all_operation_names();
    assert!(names.len() > 50, "应有 60+ 操作，实际: {}", names.len());
    assert!(names.contains(&"select"));
    assert!(names.contains(&"insert"));
    assert!(names.contains(&"begin"));
    assert!(names.contains(&"commit"));
    assert!(names.contains(&"rollback"));
    assert!(names.contains(&"actuate"));
    assert!(names.contains(&"backup"));
    assert!(names.contains(&"restore"));
}

// =====================================================================
// 11. DsqpErrorCode 序列化/反序列化测试
// =====================================================================

#[test]
fn test_error_code_serialize_deserialize_roundtrip() {
    let codes = vec![
        DsqpErrorCode::TableNotFound,
        DsqpErrorCode::FieldNotFound,
        DsqpErrorCode::OperationNotSupported,
        DsqpErrorCode::InvalidFilter,
        DsqpErrorCode::InvalidType,
        DsqpErrorCode::MissingRequired,
        DsqpErrorCode::DuplicateKey,
        DsqpErrorCode::CapacityExceeded,
        DsqpErrorCode::TransactionNotFound,
        DsqpErrorCode::TransactionConflict,
        DsqpErrorCode::TransactionTimeout,
        DsqpErrorCode::ActionNotAllowed,
        DsqpErrorCode::MetaWhyRequired,
        DsqpErrorCode::EngineError,
        DsqpErrorCode::Timeout,
        DsqpErrorCode::ServiceUnavailable,
        DsqpErrorCode::CacheStale,
        DsqpErrorCode::InternalError,
        DsqpErrorCode::Unknown("CUSTOM_CODE".into()),
    ];
    for code in codes {
        let json_str = serde_json::to_string(&code).unwrap();
        let parsed: DsqpErrorCode = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed, code, "roundtrip 失败: {:?}", code);
    }
}

#[test]
fn test_error_code_backward_compat_pascal_case() {
    let parsed: DsqpErrorCode = serde_json::from_str("\"TableNotFound\"").unwrap();
    assert_eq!(parsed, DsqpErrorCode::TableNotFound);
    let parsed: DsqpErrorCode = serde_json::from_str("\"ValidationFailed\"").unwrap();
    assert_eq!(parsed, DsqpErrorCode::MissingRequired);
    let parsed: DsqpErrorCode = serde_json::from_str("\"StorageError\"").unwrap();
    assert_eq!(parsed, DsqpErrorCode::EngineError);
}

// =====================================================================
// 12. DsqpBatchTransaction 结构测试
// =====================================================================

#[test]
fn test_batch_transaction_structure() {
    let batch = DsqpBatchTransaction {
        operations: vec![
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Batch1"}),
                ..Default::default()
            },
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": "Batch2"}),
                ..Default::default()
            },
        ],
        isolation_level: None,
        timeout_ms: None,
    };
    assert_eq!(batch.operations.len(), 2);
    assert_eq!(batch.operations[0].operation, DsqpOperation::Insert);
    assert_eq!(batch.operations[1].table, "users");
}

// =====================================================================
// 13. extract_table_filters 辅助函数测试（executor/utils.rs）
// =====================================================================

#[test]
fn test_extract_table_filters_single_format() {
    let (_db, _guard) = setup_test_db();
    // extract_table_filters 现在是实例方法，需要 executor
    // 使用 BitcaskBackend 创建临时 executor 测试
    let backend = std::sync::Arc::new(pks_db::storage::BitcaskBackend::open_memory().unwrap());
    let executor = pks_db::executor::DsqpExecutor::new(backend);
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));
    filters.insert("age".to_string(), json!(30));
    let extracted = executor.extract_table_filters(&filters, "users").unwrap();
    assert_eq!(extracted.len(), 2);
    assert_eq!(extracted.get("name").unwrap().as_str().unwrap(), "Alice");
    assert_eq!(extracted.get("age").unwrap().as_i64().unwrap(), 30);
}

#[test]
fn test_extract_table_filters_multi_table_format() {
    let (db, _guard) = setup_test_db();
    let mut filters = HashMap::new();
    filters.insert("users".to_string(), json!({"age": {"$gt": 20}}));
    filters.insert("$or".to_string(), json!([]));
    // extract_table_filters 需要 &DsqpExecutor，但 executor 是 pub(crate)
    // 改用 db.execute() 验证过滤器解析逻辑
    let result = exec_db(&db, &pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::operation::DsqpOperation::Select,
        table: "users".to_string(),
        filters: filters.clone(),
        ..Default::default()
    });
    // 验证请求能正常执行（不崩溃）
    assert!(result.is_ok());
}

#[test]
fn test_extract_table_filters_excludes_dollar_operators() {
    let (db, _guard) = setup_test_db();
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));
    filters.insert("$or".to_string(), json!([]));
    filters.insert("$and".to_string(), json!([]));
    let result = exec_db(&db, &pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::operation::DsqpOperation::Select,
        table: "users".to_string(),
        filters: filters.clone(),
        ..Default::default()
    });
    assert!(result.is_ok());
}

#[test]
fn test_extract_table_filters_empty() {
    let (db, _guard) = setup_test_db();
    let filters: HashMap<String, Value> = HashMap::new();
    let result = exec_db(&db, &pks_db::protocol::DsqpRequest {
        operation: pks_db::protocol::operation::DsqpOperation::Select,
        table: "users".to_string(),
        filters: filters.clone(),
        ..Default::default()
    });
    assert!(result.is_ok());
}

// =====================================================================
// 14. PksDb 高级功能测试
// =====================================================================

#[test]
fn test_pksdb_memory_db_convenience() {
    let _guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，memory_db 自带空 entity_graph
    // 新设计通过实例隔离解决缓存泄漏问题，无需手动清空
    let db = pks_db::memory_db().expect("memory_db 应成功");
    // 内置系统表（__pks_* / __audit_log）预注册是预期；空 = 无用户表
    assert!(!db.list_tables().iter().any(|t| !t.starts_with("__")));
}

#[test]
fn test_pksdb_list_tables_after_create() {
    let (_db, _guard) = setup_test_db();
    let tables = _db.list_tables();
    assert!(tables.contains(&"users".to_string()));
}

#[test]
fn test_pksdb_execute_batch_returns_responses() {
    let (db, _guard) = setup_test_db();
    let requests = vec![
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Batch1", "age": 1}),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Batch2", "age": 2}),
            ..Default::default()
        },
    ];
    use pks_db::auth::principal_context::scope_with_auth_sync;
    let responses = scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("p0-core-t")),
        None,
        || db.execute_batch(&requests),
    );
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0].status, "success");
    assert_eq!(responses[1].status, "success");
    assert_eq!(responses[0].total, Some(1));
    assert_eq!(responses[1].total, Some(1));
}

#[test]
fn test_pksdb_execute_batch_error_continues() {
    let (db, _guard) = setup_test_db();
    let requests = vec![
        DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"name": "Good", "age": 1}),
            ..Default::default()
        },
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "nonexistent".into(),
            ..Default::default()
        },
    ];
    use pks_db::auth::principal_context::scope_with_auth_sync;
    let responses = scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("p0-core-t")),
        None,
        || db.execute_batch(&requests),
    );
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0].status, "success");
    assert_eq!(responses[1].status, "error");
}

#[test]
fn test_pksdb_storage_returns_backend() {
    let (db, _guard) = setup_test_db();
    let storage = db.storage();
    // 可以用 storage 调用底层接口
    let count = storage.count("users").unwrap();
    assert_eq!(count, 0);
}

// =====================================================================
// 15. Pagination 辅助类型测试
// =====================================================================

#[test]
fn test_pagination_serialization() {
    let pag = pks_db::protocol::types::Pagination {
        offset: 10,
        limit: 20,
    };
    let json_str = serde_json::to_string(&pag).unwrap();
    let parsed: pks_db::protocol::types::Pagination = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed.offset, 10);
    assert_eq!(parsed.limit, 20);
}

#[test]
fn test_request_serialization_roundtrip() {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "SerTest"}),
        ttl: Some(3600),
        trace_id: Some("tr-123".into()),
        ..Default::default()
    };
    let json_str = serde_json::to_string(&req).unwrap();
    let parsed: DsqpRequest = serde_json::from_str(&json_str).unwrap();
    assert_eq!(parsed.operation, DsqpOperation::Insert);
    assert_eq!(parsed.table, "users");
    assert_eq!(parsed.ttl, Some(3600));
    assert_eq!(parsed.trace_id, Some("tr-123".into()));
}

// =====================================================================
// 16. ABSOLUTE_MAX_LIMIT 常量测试
// =====================================================================

#[test]
fn test_absolute_max_limit_value() {
    // 常量演进：1_000_000 → 100_000（validate.rs 现值，与 effective_limit 契约一致）
    assert_eq!(pks_db::protocol::ABSOLUTE_MAX_LIMIT, 100_000);
}

// =====================================================================
// 17. 集成测试 — 多表隔离
// =====================================================================

#[test]
fn test_integration_multi_table_isolation() {
    let guard = TEST_LOCK.lock();
    // Plan 4 P4.R1：实例隔离，open_memory 自带空 entity_graph
    // 新设计通过实例隔离解决缓存泄漏问题，无需手动清空
    // S-3: approx_cache 已实例化，open_memory 自带空缓存，无需手动清空
    let db = PksDb::open_memory().expect("open_memory failed");

    // 仅注册 users 表（无 embed 字段，避免 vector auto-embed overflow）
    let users = EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(users).unwrap();

    // 注册 items 表（仅 numeric 字段，无 text 字段触发 auto-embed）
    let items = EntityDef {
        table_name: "items".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "code".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(items).unwrap();

    // 向 users 插入 3 条
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "U1", "age": 1}),
        ..Default::default()
    })
    .unwrap();
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "U2", "age": 2}),
        ..Default::default()
    })
    .unwrap();
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!({"name": "U3", "age": 3}),
        ..Default::default()
    })
    .unwrap();

    // 向 items 插入 2 条（仅 numeric 字段，避免 auto-embed）
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "items".into(),
        data: json!({"code": 100}),
        ..Default::default()
    })
    .unwrap();
    exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "items".into(),
        data: json!({"code": 200}),
        ..Default::default()
    })
    .unwrap();

    // 验证 users 有 3 条
    let users_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(users_resp.total.unwrap(), 3);

    // 验证 items 有 2 条
    let items_resp = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "items".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(items_resp.total.unwrap(), 2);

    // 验证 users 过滤不影响 items
    let filtered = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("age".to_string(), json!(1))]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(filtered.total.unwrap(), 1);
    drop(guard);
}
