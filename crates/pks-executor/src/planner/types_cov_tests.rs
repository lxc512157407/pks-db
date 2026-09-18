//! planner/types 单元测试（plan41.1 P0 批次C：零内嵌测试清偿）。
//!
//! 覆盖：QueryPlan/JoinStep serde 往返（计划缓存序列化面）+ Clone 语义 +
//! IndexLookupResult 组装。

use super::{IndexLookupResult, JoinStep, QueryPlan};
use crate::storage::field_index::Bitmap;

fn sample_plan() -> QueryPlan {
    QueryPlan {
        primary_table: "users".into(),
        involved_tables: vec!["users".into(), "orders".into()],
        join_hops: vec![JoinStep {
            from_table: "users".into(),
            to_table: "orders".into(),
            source_key: "id".into(),
            target_key: "user_id".into(),
        }],
        fast_path: false,
        candidate_regions: vec![0, 3, 7],
        indexed_filter_fields: vec!["status".into()],
        fingerprint: "fp_abc123".into(),
    }
}

#[test]
fn query_plan_serde_roundtrip() {
    let plan = sample_plan();
    let json = serde_json::to_string(&plan).expect("serialize");
    let back: QueryPlan = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back.primary_table, "users");
    assert_eq!(back.involved_tables.len(), 2);
    assert_eq!(back.join_hops.len(), 1);
    assert_eq!(back.join_hops[0].to_table, "orders");
    assert_eq!(back.join_hops[0].target_key, "user_id");
    assert!(!back.fast_path);
    assert_eq!(back.candidate_regions, vec![0, 3, 7]);
    assert_eq!(back.indexed_filter_fields, vec!["status".to_string()]);
    assert_eq!(back.fingerprint, "fp_abc123");
}

#[test]
fn query_plan_clone_and_debug() {
    let plan = sample_plan();
    let cloned = plan.clone();
    assert_eq!(cloned.primary_table, plan.primary_table);
    assert_eq!(cloned.join_hops.len(), plan.join_hops.len());
    // Debug 可格式化（日志面契约）
    let dbg = format!("{:?}", plan);
    assert!(dbg.contains("users"));
}

#[test]
fn fast_path_flag_roundtrip() {
    let mut plan = sample_plan();
    plan.fast_path = true;
    let json = serde_json::to_string(&plan).unwrap();
    let back: QueryPlan = serde_json::from_str(&json).unwrap();
    assert!(back.fast_path);
}

#[test]
fn index_lookup_result_assembly() {
    let mut bitmap = Bitmap::new();
    bitmap.set(0);
    bitmap.set(5);
    let r = IndexLookupResult {
        bitmap,
        matched_count: 2,
    };
    assert!(!r.bitmap.is_empty());
    assert_eq!(r.matched_count, 2);
}
