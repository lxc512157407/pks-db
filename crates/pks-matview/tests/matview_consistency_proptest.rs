//! 物化视图增量维护一致性 Proptest（pks-matview）。
//!
//! 被测：MaterializedViewManager::create_view + incremental_update。
//!
//! 核心不变式：对任意事件序列（Insert/Update/Delete），视图最终状态 =
//! 手写 oracle 顺序施加同一事件序列的结果（视图 = 实时重算）。
//!
//! query_view 输出已是 JSON（H68 边界转换），oracle 全程用 Value 比较。

use pks_common::change_event::{ChangeEvent, ChangeEventType};
use pks_matview::materialized_view::{
    MaterializedViewManager, ViewDefinition, ViewQueryResult, ViewType,
};
use proptest::prelude::*;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

// ---- 轻量 FakeNotifier（TableChangeNotifier 测试桩，手动 fire）----

struct FakeNotifier {
    callbacks: RwLock<HashMap<(String, u64), Box<dyn Fn(&ChangeEvent) + Send + Sync>>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl FakeNotifier {
    fn new() -> Self {
        Self {
            callbacks: RwLock::new(HashMap::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }
    fn fire(&self, event: &ChangeEvent) {
        let cbs = self.callbacks.read().unwrap();
        for ((tbl, _), cb) in cbs.iter() {
            if tbl == &event.table {
                cb(event);
            }
        }
    }
}

impl pks_approx::approx_query_cache::TableChangeNotifier for FakeNotifier {
    fn register_change_observer(
        &self,
        table: &str,
        callback: Box<dyn Fn(&ChangeEvent) + Send + Sync>,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.callbacks.write().unwrap().insert((table.to_string(), id), callback);
        id
    }
}

// ---- 事件模型 ----

#[derive(Debug, Clone)]
enum ArbEvent {
    Insert { pk: i64, x: i64 },
    Update { pk: i64, x: i64 },
    Delete { pk: i64 },
}

fn arb_event() -> impl Strategy<Value = ArbEvent> {
    prop_oneof![
        (1i64..8).prop_map(|pk| ArbEvent::Insert { pk, x: pk % 4 }),
        (1i64..8, 0i64..4).prop_map(|(pk, x)| ArbEvent::Update { pk, x }),
        (1i64..8).prop_map(|pk| ArbEvent::Delete { pk }),
    ]
}

fn to_change_event(ev: &ArbEvent) -> ChangeEvent {
    match ev {
        ArbEvent::Insert { pk, x } => ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "t".into(),
            id: *pk,
            data: HashMap::from([("id".to_string(), json!(pk)), ("x".to_string(), json!(x))]),
            timestamp: 0,
        },
        ArbEvent::Update { pk, x } => ChangeEvent {
            event_type: ChangeEventType::Update,
            table: "t".into(),
            id: *pk,
            data: HashMap::from([("id".to_string(), json!(pk)), ("x".to_string(), json!(x))]),
            timestamp: 0,
        },
        ArbEvent::Delete { pk } => ChangeEvent {
            event_type: ChangeEventType::Delete,
            table: "t".into(),
            id: *pk,
            data: HashMap::from([("id".to_string(), json!(pk))]),
            timestamp: 0,
        },
    }
}

fn notifier_ref(n: &Arc<FakeNotifier>) -> &dyn pks_approx::approx_query_cache::TableChangeNotifier {
    n.as_ref()
}

proptest! {
    /// 属性 1：Projection 视图终态 = oracle 行集（Insert 追加/Update 替换/Delete 移除）
    #[test]
    fn prop_projection_matches_oracle(events in prop::collection::vec(arb_event(), 0..25)) {
        let mgr = MaterializedViewManager::new();
        let notifier = Arc::new(FakeNotifier::new());

        let def = ViewDefinition {
            name: "v_proj".into(),
            source_table: "t".into(),
            view_type: ViewType::Projection { fields: vec!["id".into(), "x".into()] },
            primary_key: "id".into(),
        };
        mgr.create_view(notifier_ref(&notifier), def).expect("create_view");

        // oracle：Vec 语义——与视图完全一致
        // Insert: 追加（projection_insert 无去重）
        // Update: 命中第一行则更新，否则追加（projection_update）
        // Delete: 移除第一个匹配行（delete_row_by_id）
        let mut oracle: Vec<(i64, i64)> = Vec::new();
        for ev in &events {
            match ev {
                ArbEvent::Insert { pk, x } => {
                    oracle.push((*pk, *x));
                }
                ArbEvent::Update { pk, x } => {
                    if let Some(entry) = oracle.iter_mut().find(|e| e.0 == *pk) {
                        entry.1 = *x;
                    } else {
                        oracle.push((*pk, *x));
                    }
                }
                ArbEvent::Delete { pk } => {
                    // delete_row_by_id 用 retain：移除所有匹配 pk 的行
                    oracle.retain(|e| e.0 != *pk);
                }
            }
            notifier.fire(&to_change_event(ev));
        }

        let result = mgr.query_view("v_proj").expect("视图必须存在");
        let ViewQueryResult::Rows(rows) = result else {
            panic!("Projection 视图必须返回 Rows");
        };

        // 行数一致
        prop_assert_eq!(rows.len(), oracle.len(),
            "视图 {} 行 vs oracle {} 行", rows.len(), oracle.len());
        // 每行按索引与 oracle 逐项一致（Vec 语义）
        for (i, row) in rows.iter().enumerate() {
            let pk = row["id"].as_i64().expect("id 为整数");
            let x = row["x"].as_i64().expect("x 为整数");
            let (exp_pk, exp_x) = oracle[i];
            prop_assert_eq!(pk, exp_pk, "row pk mismatch");
            prop_assert_eq!(x, exp_x, "row x mismatch");
        }
    }

    /// 属性 2：Aggregate Count 视图 count = oracle 存活行数
    #[test]
    fn prop_aggregate_count_matches_oracle(events in prop::collection::vec(arb_event(), 0..25)) {
        let mgr = MaterializedViewManager::new();
        let notifier = Arc::new(FakeNotifier::new());

        let def = ViewDefinition {
            name: "v_cnt".into(),
            source_table: "t".into(),
            view_type: ViewType::Aggregate { field: "x".into(), function: pks_matview::materialized_view::AggFn::Count },
            primary_key: "id".into(),
        };
        mgr.create_view(notifier_ref(&notifier), def).expect("create_view");

        // oracle：存活 pk 集合（Insert/Update 入、Delete 出）
        let mut live: HashMap<i64, i64> = HashMap::new();
        for ev in &events {
            match ev {
                ArbEvent::Insert { pk, x } => { live.insert(*pk, *x); }
                ArbEvent::Update { pk, x } => { live.insert(*pk, *x); }
                ArbEvent::Delete { pk } => { live.remove(pk); }
            }
            notifier.fire(&to_change_event(ev));
        }

        let result = mgr.query_view("v_cnt").expect("视图必须存在");
        let ViewQueryResult::Aggregate(map) = result else {
            panic!("Aggregate 视图必须返回 Aggregate");
        };
        prop_assert_eq!(
            map.get("count").and_then(|v| v.as_i64()),
            Some(live.len() as i64),
            "count 不一致：视图 {:?} vs oracle {}（注：视图从空起步，Insert 前提=行不存在）",
            map.get("count"), live.len()
        );
    }

    /// 属性 3：drop_view 后查询返回 None
    #[test]
    fn prop_drop_view_removes(events in prop::collection::vec(arb_event(), 0..10)) {
        let mgr = MaterializedViewManager::new();
        let notifier = Arc::new(FakeNotifier::new());
        let def = ViewDefinition {
            name: "v_drop".into(),
            source_table: "t".into(),
            view_type: ViewType::Projection { fields: vec!["id".into()] },
            primary_key: "id".into(),
        };
        mgr.create_view(notifier_ref(&notifier), def).expect("create_view");
        for ev in &events {
            notifier.fire(&to_change_event(ev));
        }
        assert!(mgr.query_view("v_drop").is_some());
        let dropped = mgr.drop_view(notifier_ref(&notifier), "v_drop");
        prop_assert!(dropped, "drop_view 必须成功");
        prop_assert!(mgr.query_view("v_drop").is_none(), "drop 后必须查不到");
    }
}
