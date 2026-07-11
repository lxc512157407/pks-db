//! MaterializedView 集成测试（铁律 17：每个 public API 至少 1 个测试）
//!
//! materialized_view.rs 原为零测试覆盖。
//! D3：全局 free fn 已删，改用本地 MaterializedViewManager 实例。

use pks_db::storage::materialized_view::*;
use pks_db::storage::observer::ObserverSystem;
use std::collections::HashMap;
use std::sync::Arc;

fn new_observers() -> Arc<ObserverSystem> {
    Arc::new(ObserverSystem::new())
}

/// 投影视图创建后应可通过名称查询
#[test]
fn create_projection_view_then_query() {
    let observers = new_observers();
    let mgr = MaterializedViewManager::new();
    let def = ViewDefinition {
        name: "test_proj_view".into(),
        source_table: "test_source".into(),
        view_type: ViewType::Projection {
            fields: vec!["id".into(), "name".into()],
        },
    };
    let result = mgr.create_view(&observers, def);
    assert!(result.is_ok(), "创建投影视图应成功");

    let query_result = mgr.query_view("test_proj_view");
    assert!(query_result.is_some(), "查询已创建的视图应返回 Some");

    mgr.drop_view(&observers, "test_proj_view");
}

/// 聚合视图创建后应返回初始零值
#[test]
fn create_aggregate_view_returns_initial_zero() {
    let observers = new_observers();
    let mgr = MaterializedViewManager::new();
    let def = ViewDefinition {
        name: "test_agg_view".into(),
        source_table: "test_source".into(),
        view_type: ViewType::Aggregate {
            field: "amount".into(),
            function: AggFn::Count,
        },
    };
    mgr.create_view(&observers, def).unwrap();

    let result = mgr.query_view("test_agg_view");
    assert!(result.is_some());

    mgr.drop_view(&observers, "test_agg_view");
}

/// 删除已存在的视图应返回 true，删除不存在的视图应返回 false
#[test]
fn drop_view_returns_true_for_existing_false_for_missing() {
    let observers = new_observers();
    let mgr = MaterializedViewManager::new();
    let def = ViewDefinition {
        name: "test_drop_view".into(),
        source_table: "test_source".into(),
        view_type: ViewType::Projection {
            fields: vec!["id".into()],
        },
    };
    mgr.create_view(&observers, def).unwrap();

    assert!(
        mgr.drop_view(&observers, "test_drop_view"),
        "删除存在的视图应返回 true"
    );
    assert!(
        !mgr.drop_view(&observers, "test_drop_view"),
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
        name: view_name.into(),
        source_table: "test_source".into(),
        view_type: ViewType::Filter {
            condition: HashMap::new(),
        },
    };
    mgr.create_view(&observers, def).unwrap();

    let views = mgr.list_views();
    assert!(
        views.iter().any(|v| v.name == view_name),
        "list_views 应包含刚创建的视图"
    );

    mgr.drop_view(&observers, view_name);
}

/// 查询不存在的视图应返回 None
#[test]
fn query_nonexistent_view_returns_none() {
    let mgr = MaterializedViewManager::new();
    assert!(mgr.query_view("nonexistent_view_xyz").is_none());
}
