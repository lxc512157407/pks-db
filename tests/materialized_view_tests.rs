#![cfg(feature = "mat-view")]
//! materialized_view 模块测试
//!
//! 测试物化视图的核心功能：
//! - 视图定义和类型
//! - 视图管理器
//! - 投影、过滤、聚合视图
//! - 视图查询和删除

use pks_db::storage::materialized_view::*;
use pks_db::storage::observer::ObserverSystem;
use serde_json::json;
use std::sync::Arc;

#[test]
fn test_view_definition_creation() {
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "user_summary".to_string(),
        source_table: "users".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string(), "name".to_string(), "email".to_string()],
        },
    };

    assert_eq!(definition.name, "user_summary");
    assert_eq!(definition.source_table, "users");
}

#[test]
fn test_view_type_projection() {
    let view_type = ViewType::Projection {
        fields: vec!["id".to_string(), "name".to_string()],
    };

    match view_type {
        ViewType::Projection { fields } => {
            assert_eq!(fields.len(), 2);
            assert!(fields.contains(&"id".to_string()));
            assert!(fields.contains(&"name".to_string()));
        }
        _ => panic!("Expected Projection view type"),
    }
}

#[test]
fn test_view_type_filter() {
    let mut condition = std::collections::HashMap::new();
    condition.insert("status".to_string(), json!("active"));

    let view_type = ViewType::Filter { condition };

    match view_type {
        ViewType::Filter { condition } => {
            assert_eq!(condition.len(), 1);
            assert_eq!(condition["status"], "active");
        }
        _ => panic!("Expected Filter view type"),
    }
}

#[test]
fn test_view_type_aggregate() {
    let view_type = ViewType::Aggregate {
        field: "price".to_string(),
        function: AggFn::Sum,
    };

    match view_type {
        ViewType::Aggregate { field, function } => {
            assert_eq!(field, "price");
            assert!(matches!(function, AggFn::Sum));
        }
        _ => panic!("Expected Aggregate view type"),
    }
}

#[test]
fn test_agg_fn_count() {
    let agg_fn = AggFn::Count;
    // 测试聚合函数枚举创建
    assert!(matches!(agg_fn, AggFn::Count));
}

#[test]
fn test_agg_fn_sum() {
    let agg_fn = AggFn::Sum;
    assert!(matches!(agg_fn, AggFn::Sum));
}

#[test]
fn test_agg_fn_avg() {
    let agg_fn = AggFn::Avg;
    assert!(matches!(agg_fn, AggFn::Avg));
}

#[test]
fn test_view_definition_serialization() {
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "test_view".to_string(),
        source_table: "test_table".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["field1".to_string(), "field2".to_string()],
        },
    };

    let json = serde_json::to_string(&definition).unwrap();
    let deserialized: ViewDefinition = serde_json::from_str(&json).unwrap();

    assert_eq!(deserialized.name, definition.name);
    assert_eq!(deserialized.source_table, definition.source_table);
}

#[test]
fn test_agg_fn_serialization() {
    let agg_functions = vec![AggFn::Count, AggFn::Sum, AggFn::Avg];

    for agg_fn in agg_functions {
        let json = serde_json::to_string(&agg_fn).unwrap();
        let deserialized: AggFn = serde_json::from_str(&json).unwrap();

        match (&agg_fn, &deserialized) {
            (AggFn::Count, AggFn::Count) => {}
            (AggFn::Sum, AggFn::Sum) => {}
            (AggFn::Avg, AggFn::Avg) => {}
            _ => panic!("AggFn serialization failed"),
        }
    }
}

#[test]
fn test_materialized_view_manager_default() {
    let manager = MaterializedViewManager::default();
    let views = manager.list_views();
    assert_eq!(views.len(), 0);
}

#[test]
fn test_materialized_view_manager_new() {
    let manager = MaterializedViewManager::new();
    let views = manager.list_views();
    assert_eq!(views.len(), 0);
}

#[test]
fn test_materialized_view_manager_create_projection_view() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "user_projection".to_string(),
        source_table: "users".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string(), "name".to_string()],
        },
    };

    let result = manager.create_view(&*observers.as_ref(), definition);

    assert!(result.is_ok());
    assert!(result.unwrap().contains("created successfully"));

    let views = manager.list_views();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].name, "user_projection");
}

#[test]
fn test_materialized_view_manager_create_filter_view() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    let mut condition = std::collections::HashMap::new();
    condition.insert("status".to_string(), json!("active"));

    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "active_users".to_string(),
        source_table: "users".to_string(),
        view_type: ViewType::Filter { condition },
    };

    let result = manager.create_view(&*observers.as_ref(), definition);

    assert!(result.is_ok());

    let views = manager.list_views();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].name, "active_users");
}

#[test]
fn test_materialized_view_manager_create_aggregate_view() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "order_summary".to_string(),
        source_table: "orders".to_string(),
        view_type: ViewType::Aggregate {
            field: "total".to_string(),
            function: AggFn::Sum,
        },
    };

    let result = manager.create_view(&*observers.as_ref(), definition);

    assert!(result.is_ok());

    let views = manager.list_views();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].name, "order_summary");
}

#[test]
fn test_materialized_view_manager_query_nonexistent_view() {
    let manager = MaterializedViewManager::new();
    let result = manager.query_view("nonexistent");

    assert!(result.is_none());
}

#[test]
fn test_materialized_view_manager_query_aggregate_view_empty() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "empty_aggregate".to_string(),
        source_table: "test".to_string(),
        view_type: ViewType::Aggregate {
            field: "value".to_string(),
            function: AggFn::Count,
        },
    };

    manager.create_view(&*observers.as_ref(), definition).unwrap();

    let result = manager.query_view("empty_aggregate");

    assert!(result.is_some());

    match result.unwrap() {
        ViewQueryResult::Aggregate(data) => {
            assert_eq!(data["count"], 0);
            // sum 语义是 f64（支持小数聚合），空视图返回 Number(0.0)
            assert_eq!(data["sum"], 0.0);
        }
        _ => panic!("Expected Aggregate result"),
    }
}

#[test]
fn test_materialized_view_manager_query_projection_view_empty() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "empty_projection".to_string(),
        source_table: "test".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    manager.create_view(&*observers.as_ref(), definition).unwrap();

    let result = manager.query_view("empty_projection");

    assert!(result.is_some());

    match result.unwrap() {
        ViewQueryResult::Rows(rows) => {
            assert_eq!(rows.len(), 0);
        }
        _ => panic!("Expected Rows result"),
    }
}

#[test]
fn test_materialized_view_manager_drop_existing_view() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "to_drop".to_string(),
        source_table: "test".to_string(),
        view_type: ViewType::Projection {
            fields: vec!["id".to_string()],
        },
    };

    manager.create_view(&*observers.as_ref(), definition).unwrap();
    assert_eq!(manager.list_views().len(), 1);

    let dropped = manager.drop_view(&*observers.as_ref(), "to_drop");

    assert!(dropped);
    assert_eq!(manager.list_views().len(), 0);
}

#[test]
fn test_materialized_view_manager_drop_nonexistent_view() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    let dropped = manager.drop_view(&*observers.as_ref(), "nonexistent");

    assert!(!dropped);
}

#[test]
fn test_materialized_view_manager_list_multiple_views() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    for i in 0..3 {
        let definition = ViewDefinition {
            primary_key: "id".to_string(),
            name: format!("view_{}", i),
            source_table: "test".to_string(),
            view_type: ViewType::Projection {
                fields: vec!["id".to_string()],
            },
        };

        manager.create_view(&*observers.as_ref(), definition).unwrap();
    }

    let views = manager.list_views();
    assert_eq!(views.len(), 3);
}

#[test]
fn test_view_query_result_rows() {
    let mut row = std::collections::HashMap::new();
    row.insert("id".to_string(), json!(1));
    row.insert("name".to_string(), json!("Alice"));

    let result = ViewQueryResult::Rows(vec![row.clone()]);

    match result {
        ViewQueryResult::Rows(rows) => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["id"], 1);
            assert_eq!(rows[0]["name"], "Alice");
        }
        _ => panic!("Expected Rows result"),
    }
}

#[test]
fn test_view_query_result_aggregate() {
    let mut data = std::collections::HashMap::new();
    data.insert("count".to_string(), json!(10));
    data.insert("sum".to_string(), json!(100.5));
    data.insert("avg".to_string(), json!(10.05));

    let result = ViewQueryResult::Aggregate(data.clone());

    match result {
        ViewQueryResult::Aggregate(result_data) => {
            assert_eq!(result_data["count"], 10);
            assert_eq!(result_data["sum"], 100.5);
            assert_eq!(result_data["avg"], 10.05);
        }
        _ => panic!("Expected Aggregate result"),
    }
}

#[test]
fn test_view_type_aggregate_count() {
    let view_type = ViewType::Aggregate {
        field: "id".to_string(),
        function: AggFn::Count,
    };

    match view_type {
        ViewType::Aggregate { field, function } => {
            assert_eq!(field, "id");
            assert!(matches!(function, AggFn::Count));
        }
        _ => panic!("Expected Aggregate view type"),
    }
}

#[test]
fn test_view_type_aggregate_avg() {
    let view_type = ViewType::Aggregate {
        field: "score".to_string(),
        function: AggFn::Avg,
    };

    match view_type {
        ViewType::Aggregate { field, function } => {
            assert_eq!(field, "score");
            assert!(matches!(function, AggFn::Avg));
        }
        _ => panic!("Expected Aggregate view type"),
    }
}

#[test]
fn test_view_definition_with_empty_fields() {
    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "empty_projection".to_string(),
        source_table: "test".to_string(),
        view_type: ViewType::Projection { fields: vec![] },
    };

    match definition.view_type {
        ViewType::Projection { fields } => {
            assert_eq!(fields.len(), 0);
        }
        _ => panic!("Expected Projection view type"),
    }
}

#[test]
fn test_view_definition_with_complex_filter() {
    let mut condition = std::collections::HashMap::new();
    condition.insert("status".to_string(), json!("active"));
    condition.insert("verified".to_string(), json!(true));
    condition.insert("score".to_string(), json!(100));

    let definition = ViewDefinition {
        primary_key: "id".to_string(),
        name: "complex_filter".to_string(),
        source_table: "users".to_string(),
        view_type: ViewType::Filter { condition },
    };

    match definition.view_type {
        ViewType::Filter { condition } => {
            assert_eq!(condition.len(), 3);
            assert_eq!(condition["status"], "active");
            assert_eq!(condition["verified"], true);
            assert_eq!(condition["score"], 100);
        }
        _ => panic!("Expected Filter view type"),
    }
}

#[test]
fn test_materialized_view_manager_multiple_operations() {
    let manager = MaterializedViewManager::new();
    let observers = Arc::new(ObserverSystem::new());

    // 创建多个视图
    let views = vec![
        ViewDefinition {
            primary_key: "id".to_string(),
            name: "view1".to_string(),
            source_table: "table1".to_string(),
            view_type: ViewType::Projection {
                fields: vec!["id".to_string()],
            },
        },
        ViewDefinition {
            primary_key: "id".to_string(),
            name: "view2".to_string(),
            source_table: "table2".to_string(),
            view_type: ViewType::Projection {
                fields: vec!["name".to_string()],
            },
        },
    ];

    for definition in views {
        manager.create_view(&*observers.as_ref(), definition).unwrap();
    }

    assert_eq!(manager.list_views().len(), 2);

    // 删除一个视图
    manager.drop_view(&*observers.as_ref(), "view1");
    assert_eq!(manager.list_views().len(), 1);
}
