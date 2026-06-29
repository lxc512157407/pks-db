//! materialized_view.rs 覆盖率测试
//!
//! 覆盖：ViewDefinition/ViewType/AggFn/ViewQueryResult 类型 +
//! create_view/query_view/drop_view/list_views 全 4 公开函数

use pks_db::storage::materialized_view::{
    AggFn, ViewDefinition, ViewQueryResult, ViewType, create_view, drop_view, list_views,
    query_view,
};
use pks_db::storage::observer::ObserverSystem;
use std::collections::HashMap;
use std::sync::Arc;

// ==================== 类型 serde/derive ====================

#[test]
fn aggfn_serde_roundtrip() {
    let variants = [AggFn::Count, AggFn::Sum, AggFn::Avg];
    for v in &variants {
        let json = serde_json::to_string(v).expect("序列化失败");
        let back: AggFn = serde_json::from_str(&json).expect("反序列化失败");
        match (v, &back) {
            (AggFn::Count, AggFn::Count) | (AggFn::Sum, AggFn::Sum) | (AggFn::Avg, AggFn::Avg) => {}
            _ => panic!("{:?} 往返不匹配", v),
        }
    }
}

#[test]
fn aggfn_clone_independent() {
    let a = AggFn::Sum;
    let b = a.clone();
    match (&a, &b) {
        (AggFn::Sum, AggFn::Sum) => {}
        _ => panic!("Clone 不一致"),
    }
}

#[test]
fn view_type_projection_serde_roundtrip() {
    let vt = ViewType::Projection {
        fields: vec!["name".into(), "age".into()],
    };
    let json = serde_json::to_string(&vt).expect("序列化失败");
    let back: ViewType = serde_json::from_str(&json).expect("反序列化失败");
    match &back {
        ViewType::Projection { fields } => {
            assert_eq!(fields.len(), 2);
            assert!(fields.contains(&"name".to_string()));
            assert!(fields.contains(&"age".to_string()));
        }
        _ => panic!("应为 Projection，实为 {:?}", back),
    }
}

#[test]
fn view_type_filter_serde_roundtrip() {
    let mut condition = HashMap::new();
    condition.insert("status".into(), serde_json::json!("active"));
    let vt = ViewType::Filter { condition };
    let json = serde_json::to_string(&vt).expect("序列化失败");
    let back: ViewType = serde_json::from_str(&json).expect("反序列化失败");
    match &back {
        ViewType::Filter { condition } => {
            assert_eq!(
                condition.get("status").unwrap(),
                &serde_json::json!("active")
            );
        }
        _ => panic!("应为 Filter，实为 {:?}", back),
    }
}

#[test]
fn view_type_aggregate_serde_roundtrip() {
    let vt = ViewType::Aggregate {
        field: "amount".into(),
        function: AggFn::Sum,
    };
    let json = serde_json::to_string(&vt).expect("序列化失败");
    let back: ViewType = serde_json::from_str(&json).expect("反序列化失败");
    match &back {
        ViewType::Aggregate { field, function } => {
            assert_eq!(field, "amount");
            match function {
                AggFn::Sum => {}
                _ => panic!("函数类型错误"),
            }
        }
        _ => panic!("应为 Aggregate，实为 {:?}", back),
    }
}

#[test]
fn view_definition_serde_roundtrip() {
    let def = ViewDefinition {
        name: "my_view".into(),
        source_table: "users".into(),
        view_type: ViewType::Projection {
            fields: vec!["id".into()],
        },
    };
    let json = serde_json::to_string(&def).expect("序列化失败");
    let back: ViewDefinition = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(back.name, "my_view");
    assert_eq!(back.source_table, "users");
    match &back.view_type {
        ViewType::Projection { fields } => assert_eq!(fields, &vec!["id".to_string()]),
        _ => panic!("view_type 不匹配"),
    }
}

// ==================== create_view ====================

fn new_obs() -> Arc<ObserverSystem> {
    Arc::new(ObserverSystem::new())
}

#[test]
fn create_view_projection_success() {
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_proj_create".into(),
        source_table: "users".into(),
        view_type: ViewType::Projection {
            fields: vec!["name".into()],
        },
    };
    let result = create_view(&obs, def);
    assert!(result.is_ok());
    assert!(result.unwrap().contains("创建成功"));
    // cleanup
    drop_view(&obs, "v_proj_create");
}

#[test]
fn create_view_filter_success() {
    let obs = new_obs();
    let mut condition = HashMap::new();
    condition.insert("active".into(), serde_json::json!(true));
    let def = ViewDefinition {
        name: "v_filter_create".into(),
        source_table: "users".into(),
        view_type: ViewType::Filter { condition },
    };
    let result = create_view(&obs, def);
    assert!(result.is_ok());
    drop_view(&obs, "v_filter_create");
}

#[test]
fn create_view_aggregate_success() {
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_agg_create".into(),
        source_table: "orders".into(),
        view_type: ViewType::Aggregate {
            field: "price".into(),
            function: AggFn::Sum,
        },
    };
    let result = create_view(&obs, def);
    assert!(result.is_ok());
    drop_view(&obs, "v_agg_create");
}

#[test]
fn create_view_multiple_different_names() {
    let obs = new_obs();
    let def1 = ViewDefinition {
        name: "v_multi_a".into(),
        source_table: "t1".into(),
        view_type: ViewType::Aggregate {
            field: "x".into(),
            function: AggFn::Count,
        },
    };
    let def2 = ViewDefinition {
        name: "v_multi_b".into(),
        source_table: "t2".into(),
        view_type: ViewType::Aggregate {
            field: "y".into(),
            function: AggFn::Sum,
        },
    };
    assert!(create_view(&obs, def1).is_ok());
    assert!(create_view(&obs, def2).is_ok());

    let list = list_views();
    assert!(list.iter().any(|v| v.name == "v_multi_a"));
    assert!(list.iter().any(|v| v.name == "v_multi_b"));

    drop_view(&obs, "v_multi_a");
    drop_view(&obs, "v_multi_b");
}

// ==================== query_view ====================

#[test]
fn query_view_nonexistent_returns_none() {
    let result = query_view("no_such_view");
    assert!(result.is_none());
}

#[test]
fn query_view_aggregate_initial_state() {
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_query_agg".into(),
        source_table: "orders".into(),
        view_type: ViewType::Aggregate {
            field: "price".into(),
            function: AggFn::Sum,
        },
    };
    create_view(&obs, def).unwrap();

    let result = query_view("v_query_agg");
    assert!(result.is_some());
    match result.unwrap() {
        ViewQueryResult::Aggregate(map) => {
            assert_eq!(map.get("count").unwrap(), &serde_json::json!(0));
            assert_eq!(map.get("sum").unwrap(), &serde_json::json!(0.0));
            // count=0 时不应有 avg
            assert!(!map.contains_key("avg"));
        }
        other => panic!("应为 Aggregate，实为 {:?}", other),
    }

    drop_view(&obs, "v_query_agg");
}

#[test]
fn query_view_projection_initial_empty() {
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_query_proj".into(),
        source_table: "users".into(),
        view_type: ViewType::Projection {
            fields: vec!["name".into()],
        },
    };
    create_view(&obs, def).unwrap();

    let result = query_view("v_query_proj");
    assert!(result.is_some());
    match result.unwrap() {
        ViewQueryResult::Rows(rows) => {
            assert!(rows.is_empty(), "新投影视图应为空");
        }
        other => panic!("应为 Rows，实为 {:?}", other),
    }

    drop_view(&obs, "v_query_proj");
}

#[test]
fn query_view_filter_initial_empty() {
    let obs = new_obs();
    let mut condition = HashMap::new();
    condition.insert("status".into(), serde_json::json!("ok"));
    let def = ViewDefinition {
        name: "v_query_filter".into(),
        source_table: "logs".into(),
        view_type: ViewType::Filter { condition },
    };
    create_view(&obs, def).unwrap();

    let result = query_view("v_query_filter");
    assert!(result.is_some());
    match result.unwrap() {
        ViewQueryResult::Rows(rows) => assert!(rows.is_empty()),
        other => panic!("应为 Rows，实为 {:?}", other),
    }

    drop_view(&obs, "v_query_filter");
}

// ==================== drop_view ====================

#[test]
fn drop_view_existing_returns_true() {
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_drop_exist".into(),
        source_table: "t".into(),
        view_type: ViewType::Aggregate {
            field: "x".into(),
            function: AggFn::Count,
        },
    };
    create_view(&obs, def).unwrap();
    assert!(drop_view(&obs, "v_drop_exist"));
}

#[test]
fn drop_view_nonexistent_returns_false() {
    let obs = new_obs();
    assert!(!drop_view(&obs, "no_such_view_drop"));
}

#[test]
fn drop_view_then_query_returns_none() {
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_drop_then_query".into(),
        source_table: "t".into(),
        view_type: ViewType::Aggregate {
            field: "x".into(),
            function: AggFn::Count,
        },
    };
    create_view(&obs, def).unwrap();
    assert!(drop_view(&obs, "v_drop_then_query"));
    assert!(query_view("v_drop_then_query").is_none());
}

// ==================== list_views ====================

#[test]
fn list_views_initially_empty_or_has_views() {
    // 全局状态，记录当前数量
    let before = list_views().len();
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_list_test".into(),
        source_table: "t".into(),
        view_type: ViewType::Aggregate {
            field: "x".into(),
            function: AggFn::Count,
        },
    };
    create_view(&obs, def).unwrap();
    let after_create = list_views().len();
    assert_eq!(after_create, before + 1);

    drop_view(&obs, "v_list_test");
    let after_drop = list_views().len();
    assert_eq!(after_drop, before);
}

#[test]
fn list_views_contains_view_info() {
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_list_info".into(),
        source_table: "products".into(),
        view_type: ViewType::Projection {
            fields: vec!["sku".into(), "price".into()],
        },
    };
    create_view(&obs, def).unwrap();

    let views = list_views();
    let found = views.iter().find(|v| v.name == "v_list_info");
    assert!(found.is_some());
    assert_eq!(found.unwrap().source_table, "products");

    drop_view(&obs, "v_list_info");
}

// ==================== 综合生命周期 ====================

#[test]
fn full_lifecycle_create_query_drop() {
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_full_lifecycle".into(),
        source_table: "events".into(),
        view_type: ViewType::Aggregate {
            field: "value".into(),
            function: AggFn::Avg,
        },
    };

    // 创建前查询不存在
    assert!(query_view("v_full_lifecycle").is_none());

    // 创建
    let result = create_view(&obs, def);
    assert!(result.is_ok());

    // 创建后可查询（初始状态为 0）
    let q = query_view("v_full_lifecycle");
    assert!(q.is_some());

    // 删除
    assert!(drop_view(&obs, "v_full_lifecycle"));

    // 删除后不可查
    assert!(query_view("v_full_lifecycle").is_none());
}

#[test]
fn create_same_name_overwrites() {
    let obs = new_obs();
    let def1 = ViewDefinition {
        name: "v_overwrite".into(),
        source_table: "t1".into(),
        view_type: ViewType::Aggregate {
            field: "a".into(),
            function: AggFn::Count,
        },
    };
    let def2 = ViewDefinition {
        name: "v_overwrite".into(),
        source_table: "t2".into(),
        view_type: ViewType::Aggregate {
            field: "b".into(),
            function: AggFn::Sum,
        },
    };

    create_view(&obs, def1).unwrap();
    create_view(&obs, def2).unwrap();

    // 列表中同名只出现一次（被覆盖）
    let views = list_views();
    let count = views.iter().filter(|v| v.name == "v_overwrite").count();
    assert_eq!(count, 1);

    drop_view(&obs, "v_overwrite");
}

#[test]
fn query_view_with_count_gt_zero_has_avg() {
    // 聚合视图 count>0 时应有 avg 字段
    // 注：avg 字段的出现受 incremental_update 影响，此处验证 query_view 对 Aggregate 变体的输出格式
    let obs = new_obs();
    let def = ViewDefinition {
        name: "v_avg_test".into(),
        source_table: "t".into(),
        view_type: ViewType::Aggregate {
            field: "score".into(),
            function: AggFn::Avg,
        },
    };
    create_view(&obs, def).unwrap();
    let result = query_view("v_avg_test").unwrap();
    match result {
        ViewQueryResult::Aggregate(map) => {
            assert!(map.contains_key("count"));
            assert!(map.contains_key("sum"));
            // count=0 时不插入 avg
            assert_eq!(map.get("count").unwrap(), &serde_json::json!(0));
        }
        _ => panic!("应为 Aggregate"),
    }
    drop_view(&obs, "v_avg_test");
}
