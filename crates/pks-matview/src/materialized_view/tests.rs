use super::*;
use pks_approx::approx_query_cache::TableChangeNotifier;
use pks_common::change_event::{ChangeEvent, ChangeEventType};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Mock 通知源：记录注册/注销，保存回调可手动触发事件。
struct MockNotifier {
    next_id: AtomicU64,
    registered: Mutex<Vec<(String, u64)>>,
    unregistered: Mutex<Vec<u64>>,
    callbacks: Mutex<Vec<(u64, Box<dyn Fn(&ChangeEvent) + Send + Sync>)>>,
}

impl MockNotifier {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            registered: Mutex::new(Vec::new()),
            unregistered: Mutex::new(Vec::new()),
            callbacks: Mutex::new(Vec::new()),
        }
    }

    /// 触发所有已注册回调（模拟源表变更广播）
    fn fire(&self, event: &ChangeEvent) {
        let cbs = self.callbacks.lock().unwrap();
        for (_, cb) in cbs.iter() {
            cb(event);
        }
    }
}

impl TableChangeNotifier for MockNotifier {
    fn register_change_observer(
        &self,
        table: &str,
        callback: Box<dyn Fn(&ChangeEvent) + Send + Sync>,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.registered.lock().unwrap().push((table.to_string(), id));
        self.callbacks.lock().unwrap().push((id, callback));
        id
    }

    fn unregister_change_observer(&self, observer_id: u64) -> bool {
        self.unregistered.lock().unwrap().push(observer_id);
        let mut cbs = self.callbacks.lock().unwrap();
        let before = cbs.len();
        cbs.retain(|(id, _)| *id != observer_id);
        cbs.len() < before
    }
}

fn event(et: ChangeEventType, id: i64, data: serde_json::Value) -> ChangeEvent {
    ChangeEvent {
        event_type: et,
        table: "orders".to_string(),
        id,
        data: serde_json::from_value(data).expect("event data must be a JSON object"),
        timestamp: 0,
    }
}

#[test]
fn manager_create_query_drop_lifecycle() {
    let mgr = MaterializedViewManager::new();
    let notifier = MockNotifier::new();

    let def = ViewDefinition {
        name: "v1".into(),
        source_table: "orders".into(),
        view_type: ViewType::Projection {
            fields: vec!["id".into(), "amount".into()],
        },
        primary_key: "id".into(),
    };
    let msg = mgr.create_view(&notifier, def).expect("create should succeed");
    assert!(msg.contains("v1"), "返回消息应含视图名：{msg}");

    // 注册了一个 observer
    assert_eq!(notifier.registered.lock().unwrap().len(), 1);
    assert_eq!(mgr.list_views().len(), 1);

    // 查询存在的视图
    assert!(mgr.query_view("v1").is_some());
    // 查询不存在的视图
    assert!(mgr.query_view("ghost").is_none());

    // 删除
    assert!(mgr.drop_view(&notifier, "v1"));
    assert!(mgr.query_view("v1").is_none());
    assert!(mgr.list_views().is_empty());
    // observer 被注销
    assert_eq!(notifier.unregistered.lock().unwrap().len(), 1);

    // 再删返回 false
    assert!(!mgr.drop_view(&notifier, "v1"));
}

#[test]
fn manager_projection_view_receives_events() {
    let mgr = MaterializedViewManager::new();
    let notifier = MockNotifier::new();

    mgr.create_view(
        &notifier,
        ViewDefinition {
            name: "vproj".into(),
            source_table: "orders".into(),
            view_type: ViewType::Projection {
                fields: vec!["id".into(), "amount".into()],
            },
            primary_key: "id".into(),
        },
    )
    .expect("create should succeed");

    // 源表插入两行 → 视图应增量收行
    notifier.fire(&event(ChangeEventType::Insert, 1, serde_json::json!({"id": 1, "amount": 10, "secret": "x"})));
    notifier.fire(&event(ChangeEventType::Insert, 2, serde_json::json!({"id": 2, "amount": 20})));

    match mgr.query_view("vproj") {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 2);
            // 投影字段保留，非投影字段被过滤
            assert!(rows[0].contains_key("amount"));
            assert!(!rows[0].contains_key("secret"));
        }
        other => panic!("期望 Rows，实际 {other:?}"),
    }

    // 删除一行 → 视图同步减行
    notifier.fire(&event(ChangeEventType::Delete, 1, serde_json::json!({"id": 1})));
    match mgr.query_view("vproj") {
        Some(ViewQueryResult::Rows(rows)) => assert_eq!(rows.len(), 1),
        other => panic!("期望 Rows，实际 {other:?}"),
    }
}

#[test]
fn manager_aggregate_view_incremental_maintenance() {
    let mgr = MaterializedViewManager::new();
    let notifier = MockNotifier::new();

    mgr.create_view(
        &notifier,
        ViewDefinition {
            name: "vagg".into(),
            source_table: "orders".into(),
            view_type: ViewType::Aggregate {
                field: "amount".into(),
                function: AggFn::Sum,
            },
            primary_key: "id".into(),
        },
    )
    .expect("create should succeed");

    // 插 3 行，sum=60
    for (i, amt) in [(1, 10.0), (2, 20.0), (3, 30.0)] {
        notifier.fire(&event(
            ChangeEventType::Insert,
            i,
            serde_json::json!({"id": i, "amount": amt}),
        ));
    }

    match mgr.query_view("vagg") {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(map.get("count").and_then(|v| v.as_u64()), Some(3));
            let sum = map.get("sum").and_then(|v| v.as_f64()).unwrap();
            assert!((sum - 60.0).abs() < 1e-9, "sum 应为 60，实际 {sum}");
            let avg = map.get("avg").and_then(|v| v.as_f64()).unwrap();
            assert!((avg - 20.0).abs() < 1e-9);
        }
        other => panic!("期望 Aggregate，实际 {other:?}"),
    }

    // 更新 rec2: 20 → 50，sum 应变 90
    notifier.fire(&event(ChangeEventType::Update, 2, serde_json::json!({"id": 2, "amount": 50.0})));
    match mgr.query_view("vagg") {
        Some(ViewQueryResult::Aggregate(map)) => {
            let sum = map.get("sum").and_then(|v| v.as_f64()).unwrap();
            assert!((sum - 90.0).abs() < 1e-9, "更新后 sum 应为 90，实际 {sum}");
        }
        other => panic!("期望 Aggregate，实际 {other:?}"),
    }

    // 删 rec3，sum 应变 60、count=2
    notifier.fire(&event(ChangeEventType::Delete, 3, serde_json::json!({"id": 3})));
    match mgr.query_view("vagg") {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(map.get("count").and_then(|v| v.as_u64()), Some(2));
            let sum = map.get("sum").and_then(|v| v.as_f64()).unwrap();
            assert!((sum - 60.0).abs() < 1e-9);
        }
        other => panic!("期望 Aggregate，实际 {other:?}"),
    }
}

#[test]
fn manager_views_are_isolated_per_instance() {
    // S-3 修复的核心语义：两个 Manager 实例互不可见对方视图
    let mgr_a = MaterializedViewManager::new();
    let mgr_b = MaterializedViewManager::new();
    let notifier = MockNotifier::new();

    mgr_a
        .create_view(
            &notifier,
            ViewDefinition {
                name: "va".into(),
                source_table: "orders".into(),
                view_type: ViewType::Projection { fields: vec!["id".into()] },
                primary_key: "id".into(),
            },
        )
        .expect("create A should succeed");

    assert_eq!(mgr_a.list_views().len(), 1);
    assert_eq!(mgr_b.list_views().len(), 0, "实例 B 不应看到 A 的视图");
    assert!(mgr_b.query_view("va").is_none());
}

#[test]
fn manager_default_equals_new() {
    let mgr = MaterializedViewManager::default();
    assert!(mgr.list_views().is_empty());
    assert!(mgr.query_view("any").is_none());
}

#[test]
fn view_definition_serde_roundtrip() {
    let def = ViewDefinition {
        name: "v".into(),
        source_table: "t".into(),
        view_type: ViewType::Aggregate {
            field: "amt".into(),
            function: AggFn::Avg,
        },
        primary_key: "id".into(),
    };
    let json = serde_json::to_string(&def).unwrap();
    let back: ViewDefinition = serde_json::from_str(&json).unwrap();
    assert_eq!(back.name, "v");
    assert_eq!(back.source_table, "t");
    assert_eq!(back.primary_key, "id");
    assert!(matches!(back.view_type, ViewType::Aggregate { .. }));
}

#[test]
fn view_definition_serde_default_pk_backcompat() {
    // 旧格式 JSON 无 primary_key 字段 → serde default 填 "id"
    let json = r#"{"name":"v","source_table":"t","view_type":{"Projection":{"fields":["a"]}}}"#;
    let def: ViewDefinition = serde_json::from_str(json).expect("旧格式应可反序列化");
    assert_eq!(def.primary_key, "id");
}

// === Filter 视图端到端（helpers 有单测，Manager 全链路无覆盖）===

#[test]
fn manager_filter_view_end_to_end() {
    let mgr = MaterializedViewManager::new();
    let notifier = MockNotifier::new();
    mgr.create_view(
        &notifier,
        ViewDefinition {
            name: "vf".into(),
            source_table: "orders".into(),
            view_type: ViewType::Filter {
                condition: serde_json::from_value(serde_json::json!({"status": "active"}))
                    .expect("condition 是 JSON 对象"),
            },
            primary_key: "id".into(),
        },
    )
    .expect("create should succeed");

    // 匹配行进视图，不匹配行被过滤
    notifier.fire(&event(ChangeEventType::Insert, 1, serde_json::json!({"id": 1, "status": "active", "amt": 10})));
    notifier.fire(&event(ChangeEventType::Insert, 2, serde_json::json!({"id": 2, "status": "inactive", "amt": 20})));
    match mgr.query_view("vf") {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1, "只应有匹配行");
            assert_eq!(rows[0].get("id").and_then(|v| v.as_i64()), Some(1));
            // Filter 保留全字段（与 Projection 的字段裁剪相对）
            assert!(rows[0].contains_key("amt"), "Filter 视图保留非条件字段");
        }
        other => panic!("期望 Rows，实际 {other:?}"),
    }

    // Update 使行不再匹配 → 从视图移除（B109 (false,true) 分支）
    notifier.fire(&event(ChangeEventType::Update, 1, serde_json::json!({"id": 1, "status": "inactive"})));
    match mgr.query_view("vf") {
        Some(ViewQueryResult::Rows(rows)) => assert_eq!(rows.len(), 0, "不再匹配应移除"),
        other => panic!("期望 Rows，实际 {other:?}"),
    }

    // Update 使行从不在视图到匹配 → 插入（B109 (true,false) 分支）
    notifier.fire(&event(ChangeEventType::Update, 2, serde_json::json!({"id": 2, "status": "active"})));
    match mgr.query_view("vf") {
        Some(ViewQueryResult::Rows(rows)) => {
            assert_eq!(rows.len(), 1, "变为匹配应插入");
            assert_eq!(rows[0].get("id").and_then(|v| v.as_i64()), Some(2));
        }
        other => panic!("期望 Rows，实际 {other:?}"),
    }
}

// === AggFn::Avg 端到端（仅 Sum 有端到端）===

#[test]
fn manager_aggregate_avg_function() {
    let mgr = MaterializedViewManager::new();
    let notifier = MockNotifier::new();
    mgr.create_view(
        &notifier,
        ViewDefinition {
            name: "vavg".into(),
            source_table: "orders".into(),
            view_type: ViewType::Aggregate {
                field: "amount".into(),
                function: AggFn::Avg,
            },
            primary_key: "id".into(),
        },
    )
    .expect("create should succeed");

    // 插入 [10, 20, 45] → sum=75, count=3, avg=25
    for (i, amt) in [(1, 10.0), (2, 20.0), (3, 45.0)] {
        notifier.fire(&event(
            ChangeEventType::Insert,
            i,
            serde_json::json!({"id": i, "amount": amt}),
        ));
    }
    match mgr.query_view("vavg") {
        Some(ViewQueryResult::Aggregate(map)) => {
            let avg = map.get("avg").and_then(|v| v.as_f64())
                .expect("count>0 时应有 avg");
            assert!((avg - 25.0).abs() < 1e-9, "avg 应为 25，实际 {avg}");
        }
        other => panic!("期望 Aggregate，实际 {other:?}"),
    }

    // 删 20 → avg = 55/2 = 27.5
    notifier.fire(&event(ChangeEventType::Delete, 2, serde_json::json!({"id": 2})));
    match mgr.query_view("vavg") {
        Some(ViewQueryResult::Aggregate(map)) => {
            let avg = map.get("avg").and_then(|v| v.as_f64()).unwrap();
            assert!((avg - 27.5).abs() < 1e-9, "删后 avg 应为 27.5，实际 {avg}");
        }
        other => panic!("期望 Aggregate，实际 {other:?}"),
    }
}

// === 聚合视图空态：count=0 时无 avg 键 ===

#[test]
fn manager_aggregate_empty_has_no_avg() {
    let mgr = MaterializedViewManager::new();
    let notifier = MockNotifier::new();
    mgr.create_view(
        &notifier,
        ViewDefinition {
            name: "vempty".into(),
            source_table: "orders".into(),
            view_type: ViewType::Aggregate {
                field: "amount".into(),
                function: AggFn::Sum,
            },
            primary_key: "id".into(),
        },
    )
    .expect("create should succeed");

    match mgr.query_view("vempty") {
        Some(ViewQueryResult::Aggregate(map)) => {
            assert_eq!(map.get("count").and_then(|v| v.as_u64()), Some(0));
            assert!(!map.contains_key("avg"), "count=0 时不应输出 avg（除零防御）");
        }
        other => panic!("期望 Aggregate，实际 {other:?}"),
    }
}

// === 同名重建视图：旧 observer 在覆盖前注销（泄漏修复后的契约）===

#[test]
fn manager_recreate_same_name_replaces_view() {
    let mgr = MaterializedViewManager::new();
    let notifier = MockNotifier::new();
    let def = ViewDefinition {
        name: "vdup".into(),
        source_table: "orders".into(),
        view_type: ViewType::Projection { fields: vec!["id".into()] },
        primary_key: "id".into(),
    };
    mgr.create_view(&notifier, def.clone()).expect("first create");
    mgr.create_view(&notifier, def).expect("second create");

    // 语义：HashMap insert 覆盖同名 state（视图仍唯一）
    assert_eq!(mgr.list_views().len(), 1, "同名重建后视图数应仍为 1");
    // observer 注册了两次（同名重建注册新 observer）
    assert_eq!(notifier.registered.lock().unwrap().len(), 2);
    // 覆盖时旧 observer 已被注销（防泄漏：insert 覆盖前 unregister 旧 id）
    assert_eq!(notifier.unregistered.lock().unwrap().len(), 1,
        "重建覆盖时旧 observer 应已注销，不泄漏");
    // drop 注销当前 observer
    assert!(mgr.drop_view(&notifier, "vdup"));
    assert_eq!(notifier.unregistered.lock().unwrap().len(), 2,
        "drop 后全部 observer 均已注销");
}
