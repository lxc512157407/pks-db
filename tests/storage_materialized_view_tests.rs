#![allow(clippy::unnecessary_get_then_check)]
#![cfg(feature = "mat-view")]
//! MaterializedView 集成测试（铁律 17：每个 public API 至少 1 个测试）
//!
//! materialized_view.rs 原为零测试覆盖。
//! D3：全局 free fn 已删，改用本地 MaterializedViewManager 实例。

use pks_db::protocol::{ChangeEvent, ChangeEventType};
use pks_db::storage::materialized_view::*;
use pks_db::storage::observer::ObserverSystem;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

fn new_observers() -> Arc<ObserverSystem> {
    Arc::new(ObserverSystem::new())
}

/// 投影视图创建后应可通过名称查询
#[test]
fn create_projection_view_then_query() {
    let observers = new_observers();
    let mgr = MaterializedViewManager::new();
    let def = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_proj_view".into(),
        source_table: "test_source".into(),
        view_type: ViewType::Projection {
            fields: vec!["id".into(), "name".into()],
        },
    };
    let result = mgr.create_view(&*observers.as_ref(), def);
    assert!(result.is_ok(), "创建投影视图应成功");

    let query_result = mgr.query_view("test_proj_view");
    assert!(query_result.is_some(), "查询已创建的视图应返回 Some");

    mgr.drop_view(&*observers.as_ref(), "test_proj_view");
}

/// 聚合视图创建后应返回初始零值
#[test]
fn create_aggregate_view_returns_initial_zero() {
    let observers = new_observers();
    let mgr = MaterializedViewManager::new();
    let def = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_agg_view".into(),
        source_table: "test_source".into(),
        view_type: ViewType::Aggregate {
            field: "amount".into(),
            function: AggFn::Count,
        },
    };
    mgr.create_view(&*observers.as_ref(), def).unwrap();

    let result = mgr.query_view("test_agg_view");
    assert!(result.is_some());

    mgr.drop_view(&*observers.as_ref(), "test_agg_view");
}

/// 删除已存在的视图应返回 true，删除不存在的视图应返回 false
#[test]
fn drop_view_returns_true_for_existing_false_for_missing() {
    let observers = new_observers();
    let mgr = MaterializedViewManager::new();
    let def = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_drop_view".into(),
        source_table: "test_source".into(),
        view_type: ViewType::Projection {
            fields: vec!["id".into()],
        },
    };
    mgr.create_view(&*observers.as_ref(), def).unwrap();

    assert!(
        mgr.drop_view(&*observers.as_ref(), "test_drop_view"),
        "删除存在的视图应返回 true"
    );
    assert!(
        !mgr.drop_view(&*observers.as_ref(), "test_drop_view"),
        "再次删除应返回 false"
    );
}

/// list_views 应包含已创建的视图
#[test]
fn list_views_includes_created_view() {
    let observers = new_observers();
    let mgr = MaterializedViewManager::new();
    let view_name = "test_list_view";
    let def = ViewDefinition {
        primary_key: "id".to_string(),
        name: view_name.into(),
        source_table: "test_source".into(),
        view_type: ViewType::Filter {
            condition: HashMap::new(),
        },
    };
    mgr.create_view(&*observers.as_ref(), def).unwrap();

    let views = mgr.list_views();
    assert!(
        views.iter().any(|v| v.name == view_name),
        "list_views 应包含刚创建的视图"
    );

    mgr.drop_view(&*observers.as_ref(), view_name);
}

/// 查询不存在的视图应返回 None
#[test]
fn query_nonexistent_view_returns_none() {
    let mgr = MaterializedViewManager::new();
    assert!(mgr.query_view("nonexistent_view_xyz").is_none());
}

// ==================== 从 storage_materialized_view_coverage_tests.rs 合并的测试 ====================

/// 全局唯一视图名生成器——避免并发测试间命名冲突（VIEWS 为全局 static）
static NAME_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_name(prefix: &str) -> String {
    format!("{}_{}", prefix, NAME_SEQ.fetch_add(1, Ordering::SeqCst))
}

/// 构造 ChangeEvent helper（id 字段不影响增量更新逻辑，统一填 0）
fn make_event(event_type: ChangeEventType, table: &str, data: Vec<(&str, Value)>) -> ChangeEvent {
    ChangeEvent {
        event_type,
        table: table.into(),
        id: 0,
        data: data.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        timestamp: 0,
    }
}

fn proj_def(name: &str, table: &str, fields: &[&str]) -> ViewDefinition {
    ViewDefinition {
        name: name.into(),
        source_table: table.into(),
        view_type: ViewType::Projection {
            fields: fields.iter().map(|f| (*f).into()).collect(),
        },
        primary_key: "id".to_string(),
    }
}

fn filter_def(name: &str, table: &str, condition: Vec<(&str, Value)>) -> ViewDefinition {
    ViewDefinition {
        name: name.into(),
        source_table: table.into(),
        view_type: ViewType::Filter {
            condition: condition.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        },
        primary_key: "id".to_string(),
    }
}

fn agg_def(name: &str, table: &str, field: &str, function: AggFn) -> ViewDefinition {
    ViewDefinition {
        name: name.into(),
        source_table: table.into(),
        view_type: ViewType::Aggregate {
            field: field.into(),
            function,
        },
        primary_key: "id".to_string(),
    }
}

// ===========================================================================
// create_view — 三种视图类型
// ===========================================================================

/// 创建投影视图应返回 Ok，消息包含视图名与源表名
#[test]
fn mv_create_projection_returns_ok_with_names() {
    // Arrange
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj");
    let def = proj_def(&name, "users", &["id", "name"]);

    // Act
    let result = create_view(&*observers.as_ref(), def);

    // Assert
    assert!(result.is_ok());
    let msg = result.unwrap();
    assert!(msg.contains(&name), "消息应包含视图名");
    assert!(msg.contains("users"), "消息应包含源表名");

    // Cleanup
    let _ = drop_view(&*observers.as_ref(), &name);
}

/// 创建过滤视图应返回 Ok
#[test]
fn mv_create_filter_returns_ok() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt");
    let def = filter_def(&name, "orders", vec![("status", json!("active"))]);

    let result = create_view(&*observers.as_ref(), def);

    assert!(result.is_ok());
    assert!(result.unwrap().contains(&name));
    let _ = drop_view(&*observers.as_ref(), &name);
}

/// 创建聚合视图应返回 Ok
#[test]
fn mv_create_aggregate_returns_ok() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("agg");
    let def = agg_def(&name, "sales", "amount", AggFn::Sum);

    let result = create_view(&*observers.as_ref(), def);

    assert!(result.is_ok());
    assert!(result.unwrap().contains(&name));
    let _ = drop_view(&*observers.as_ref(), &name);
}

/// 查询不存在的视图返回 None
#[test]
fn mv_query_nonexistent_returns_none() {
    assert!(query_view("does_not_exist_xyz_999").is_none());
}

/// Insert 后投影视图应只保留指定字段（extra 被过滤掉）
#[test]
fn mv_projection_insert_appends_projected_fields_only() {
    // Arrange
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj_ins");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id", "name"])).unwrap();

    // Act — data 含 extra 字段，投影只保留 id/name
    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![
            ("id", json!(1)),
            ("name", json!("alice")),
            ("extra", json!(42)),
        ],
    ));

    // Assert
    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get("id"), Some(&json!(1)));
            assert_eq!(rows[0].get("name"), Some(&json!("alice")));
            assert!(!rows[0].get("extra").is_some(), "投影应只保留指定字段");
        }
        _ => panic!("应返回 Rows"),
    }
}

/// 投影空结果：不存在的字段返回空 Rows（而非追加新行）
#[test]
fn mv_projection_nonexistent_field_returns_empty_rows() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj_empty");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["nonexistent_field"])).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![("id", json!(1)), ("name", json!("bob"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert!(rows.is_empty(), "空投影不应追加行");
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Delete 按 id 移除匹配行，保留其他行
#[test]
fn mv_projection_delete_removes_matching_id() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj_del");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id", "name"])).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![("id", json!(1)), ("name", json!("a"))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![("id", json!(2)), ("name", json!("b"))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Delete,
        "users",
        vec![("id", json!(1))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get("id"), Some(&json!(2)));
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Delete 无 id 字段 → noop（update_projection 中 data.get("id") 返回 None）
#[test]
fn mv_projection_delete_without_id_is_noop() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj_del_noid");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id", "name"])).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![("id", json!(1)), ("name", json!("a"))],
    ));
    // Delete 无 id 字段
    observers.dispatch_event(make_event(
        ChangeEventType::Delete,
        "users",
        vec![("name", json!("a"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1, "无 id 的 Delete 应为 noop");
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Update 命中已有行 → 逐字段更新投影字段
#[test]
fn mv_projection_update_existing_row_modifies_fields() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj_upd");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id", "name"])).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![("id", json!(1)), ("name", json!("old"))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "users",
        vec![("id", json!(1)), ("name", json!("new"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get("name"), Some(&json!("new")));
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Update 不在视图中的 id → 按 Insert 处理（projection_update 走 else 分支）
#[test]
fn mv_projection_update_absent_row_inserts() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj_upd_ins");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id", "name"])).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "users",
        vec![("id", json!(99)), ("name", json!("inserted"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1, "Update 不存在的行应按 Insert 追加");
            assert_eq!(rows[0].get("id"), Some(&json!(99)));
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Update 无 id 字段 → noop（projection_update 中 data.get("id") 返回 None）
#[test]
fn mv_projection_update_without_id_is_noop() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj_upd_noid");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id", "name"])).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![("id", json!(1)), ("name", json!("a"))],
    ));
    // Update 无 id → noop
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "users",
        vec![("name", json!("changed"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows[0].get("name"),
                Some(&json!("a")),
                "无 id Update 不应修改"
            );
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Insert 满足条件 → 追加全字段行
#[test]
fn mv_filter_insert_matching_appends_full_row() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt_ins_match");
    create_view(
        observers.as_ref(),
        filter_def(&name, "orders", vec![("status", json!("active"))]),
    )
    .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "orders",
        vec![
            ("id", json!(1)),
            ("status", json!("active")),
            ("amount", json!(100)),
        ],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1);
            // 过滤视图保留全字段（非投影）
            assert_eq!(rows[0].get("amount"), Some(&json!(100)));
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Insert 不满足条件 → 跳过
#[test]
fn mv_filter_insert_non_matching_skips() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt_ins_nomatch");
    create_view(
        observers.as_ref(),
        filter_def(&name, "orders", vec![("status", json!("active"))]),
    )
    .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "orders",
        vec![("id", json!(1)), ("status", json!("closed"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert!(rows.is_empty(), "不匹配条件不应追加");
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Update (now_matches=true, existed=true) → replace_row_by_id 替换全行
#[test]
fn mv_filter_update_still_matching_replaces_row() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt_upd_tt");
    create_view(
        observers.as_ref(),
        filter_def(&name, "orders", vec![("status", json!("active"))]),
    )
    .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "orders",
        vec![
            ("id", json!(1)),
            ("status", json!("active")),
            ("amount", json!(100)),
        ],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "orders",
        vec![
            ("id", json!(1)),
            ("status", json!("active")),
            ("amount", json!(200)),
        ],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get("amount"), Some(&json!(200)), "应替换为新数据");
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Update (now_matches=true, existed=false) → push 新行
#[test]
fn mv_filter_update_now_matching_inserts_row() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt_upd_tf");
    create_view(
        observers.as_ref(),
        filter_def(&name, "orders", vec![("status", json!("active"))]),
    )
    .unwrap();

    // 直接 Update 一个全新的行（视图里没有），且满足条件
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "orders",
        vec![
            ("id", json!(1)),
            ("status", json!("active")),
            ("amount", json!(50)),
        ],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1, "Update 使行变为匹配应插入");
            assert_eq!(rows[0].get("id"), Some(&json!(1)));
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Update (now_matches=false, existed=true) → delete_row_by_id 移除
#[test]
fn mv_filter_update_no_longer_matching_removes_row() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt_upd_ft");
    create_view(
        observers.as_ref(),
        filter_def(&name, "orders", vec![("status", json!("active"))]),
    )
    .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "orders",
        vec![("id", json!(1)), ("status", json!("active"))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "orders",
        vec![("id", json!(1)), ("status", json!("closed"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert!(rows.is_empty(), "Update 使行不再匹配应移除");
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Update (now_matches=false, existed=false) → noop
#[test]
fn mv_filter_update_neither_matched_is_noop() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt_upd_ff");
    create_view(
        observers.as_ref(),
        filter_def(&name, "orders", vec![("status", json!("active"))]),
    )
    .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "orders",
        vec![("id", json!(1)), ("status", json!("active"))],
    ));
    // Update 一个不在视图且不匹配的行
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "orders",
        vec![("id", json!(2)), ("status", json!("closed"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1, "noop 不应改变行数");
            assert_eq!(rows[0].get("id"), Some(&json!(1)));
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Update 无 id 字段 → filter_update early return（noop）
#[test]
fn mv_filter_update_without_id_is_noop() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt_upd_noid");
    create_view(
        observers.as_ref(),
        filter_def(&name, "orders", vec![("status", json!("active"))]),
    )
    .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "orders",
        vec![("id", json!(1)), ("status", json!("active"))],
    ));
    // Update 无 id → filter_update 的 let-else early return
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "orders",
        vec![("status", json!("closed"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1, "无 id Update 应为 noop");
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Delete 按 id 移除匹配行
#[test]
fn mv_filter_delete_removes_matching_id() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("filt_del");
    create_view(
        observers.as_ref(),
        filter_def(&name, "orders", vec![("status", json!("active"))]),
    )
    .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "orders",
        vec![("id", json!(1)), ("status", json!("active"))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Delete,
        "orders",
        vec![("id", json!(1))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert!(rows.is_empty());
        }
        _ => panic!("应返回 Rows"),
    }
}

/// Insert 递增 count 并累加 sum，查询时计算 avg
#[test]
fn mv_aggregate_insert_increments_count_and_sum() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("agg_ins");
    create_view(&*observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum)).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("s1")), ("amount", json!(100.0))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("s2")), ("amount", json!(50.0))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(map.get("count").and_then(|v| v.as_u64()), Some(2));
            assert_eq!(map.get("sum").and_then(|v| v.as_f64()), Some(150.0));
            assert_eq!(map.get("avg").and_then(|v| v.as_f64()), Some(75.0));
        }
        _ => panic!("应返回 Aggregate"),
    }
}

/// Insert data 无聚合字段 → count 递增但 sum 不变（field 的 as_f64 返回 None）
#[test]
fn mv_aggregate_insert_without_field_only_increments_count() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("agg_ins_nofield");
    create_view(&*observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum)).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("s1")), ("note", json!("no amount"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(
                map.get("count").and_then(|v| v.as_u64()),
                Some(1),
                "count 应递增"
            );
            assert_eq!(
                map.get("sum").and_then(|v| v.as_f64()),
                Some(0.0),
                "无字段值 sum 不变"
            );
        }
        _ => panic!("应返回 Aggregate"),
    }
}

/// Delete 通过 record_values 获取旧值，精确递减 count 与 sum
#[test]
fn mv_aggregate_delete_decrements_using_record_values() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("agg_del");
    create_view(&*observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum)).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("s1")), ("amount", json!(100.0))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("s2")), ("amount", json!(50.0))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Delete,
        "sales",
        vec![("id", json!("s1"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(map.get("count").and_then(|v| v.as_u64()), Some(1));
            assert_eq!(map.get("sum").and_then(|v| v.as_f64()), Some(50.0));
        }
        _ => panic!("应返回 Aggregate"),
    }
}

/// Delete 未知 id（record_values 中无记录）→ noop
#[test]
fn mv_aggregate_delete_unknown_id_is_noop() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("agg_del_unknown");
    create_view(&*observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum)).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("s1")), ("amount", json!(100.0))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Delete,
        "sales",
        vec![("id", json!("unknown"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(map.get("count").and_then(|v| v.as_u64()), Some(1));
            assert_eq!(map.get("sum").and_then(|v| v.as_f64()), Some(100.0));
        }
        _ => panic!("应返回 Aggregate"),
    }
}

/// Update 已有记录 → record_values.insert 返回旧值，sum 精确调整
#[test]
fn mv_aggregate_update_existing_record_adjusts_sum() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("agg_upd_exist");
    create_view(&*observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum)).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("s1")), ("amount", json!(100.0))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "sales",
        vec![("id", json!("s1")), ("amount", json!(200.0))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(
                map.get("count").and_then(|v| v.as_u64()),
                Some(1),
                "Update 已有记录 count 不变"
            );
            assert_eq!(
                map.get("sum").and_then(|v| v.as_f64()),
                Some(200.0),
                "sum 应从 100 调整为 200"
            );
        }
        _ => panic!("应返回 Aggregate"),
    }
}

/// Update 新记录（record_values 中无）→ count 递增，sum 累加
#[test]
fn mv_aggregate_update_new_record_increments_count() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("agg_upd_new");
    create_view(&*observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum)).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "sales",
        vec![("id", json!("new")), ("amount", json!(30.0))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(
                map.get("count").and_then(|v| v.as_u64()),
                Some(1),
                "新记录 Update 应递增 count"
            );
            assert_eq!(map.get("sum").and_then(|v| v.as_f64()), Some(30.0));
        }
        _ => panic!("应返回 Aggregate"),
    }
}

/// count=0 时查询结果不应包含 avg 键
#[test]
fn mv_aggregate_zero_count_has_no_avg() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("agg_empty");
    create_view(&*observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Avg)).unwrap();

    match query_view(&name) {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(map.get("count").and_then(|v| v.as_u64()), Some(0));
            assert!(
                !map.get("avg").is_some(),
                "count=0 时不应有 avg（源码 if *count > 0 守卫）"
            );
        }
        _ => panic!("应返回 Aggregate"),
    }
}

/// drop_view 存在的视图返回 true，且注销 observer，之后查询为 None
#[test]
fn mv_drop_existing_view_returns_true_and_removes() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("drop_ok");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id"])).unwrap();

    let removed = drop_view(&*observers.as_ref(), &name);

    assert!(removed, "删除存在的视图应返回 true");
    assert!(query_view(&name).is_none(), "删除后查询应为 None");
}

/// drop_view 不存在的视图返回 false
#[test]
fn mv_drop_nonexistent_returns_false() {
    let observers = Arc::new(ObserverSystem::new());
    let removed = drop_view(&*observers.as_ref(), "never_created_view_999");
    assert!(!removed);
}

/// list_views 应包含刚创建的视图
#[test]
fn mv_list_views_includes_created_view() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("list");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id"])).unwrap();

    let views = list_views();
    let found = views.iter().any(|v| v.name == name);
    assert!(found, "list_views 应包含刚创建的视图");

    let _ = drop_view(&*observers.as_ref(), &name);
}

/// list_views 不应包含已 drop 的视图
#[test]
fn mv_list_views_excludes_dropped_view() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("list_drop");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id"])).unwrap();
    drop_view(&*observers.as_ref(), &name);

    let views = list_views();
    let found = views.iter().any(|v| v.name == name);
    assert!(!found, "drop 后 list_views 不应再包含该视图");
}

/// dispatch 到非源表的事件不应影响视图（observer 按表名过滤）
#[test]
fn mv_dispatch_to_wrong_table_does_not_update_view() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("isolate");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id"])).unwrap();

    // dispatch 到 orders 表（视图监听 users）
    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "orders",
        vec![("id", json!(1))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert!(rows.is_empty(), "非源表事件不应更新视图");
        }
        _ => panic!("应返回 Rows"),
    }
}

/// 多次 Insert 同 id 在投影视图中追加多行（无去重——投影按行追加）
#[test]
fn mv_projection_multiple_inserts_same_id_appends_multiple_rows() {
    let observers = Arc::new(ObserverSystem::new());
    let name = unique_name("proj_multi");
    create_view(&*observers.as_ref(), proj_def(&name, "users", &["id", "name"])).unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![("id", json!(1)), ("name", json!("a"))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "users",
        vec![("id", json!(1)), ("name", json!("b"))],
    ));

    match query_view(&name) {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 2, "投影 Insert 无去重，同 id 应追加两行");
        }
        _ => panic!("应返回 Rows"),
    }
}
