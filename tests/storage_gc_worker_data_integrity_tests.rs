#![allow(clippy::cognitive_complexity)]
// ── Helpers ──────────────────────────────────────────────────────

fn make_sealed_mgr(dead_ratio: f64) -> std::sync::Arc<pks_db::storage::region::RegionManager> {
    use pks_db::storage::region::{RegionManager, StripeStats};
    use std::collections::HashMap;
    use std::sync::Arc;

    let mgr = Arc::new(RegionManager::with_config(10, 64));
    for _ in 0..10 {
        mgr.record_write(100);
    }
    mgr.seal_and_rotate();
    let meta = mgr.get_region(0).unwrap();
    mgr.complete_seal(
        0,
        vec![StripeStats {
            stripe_id: 0,
            record_count: 10,
            field_min: HashMap::new(),
            field_max: HashMap::new(),
            field_null_count: HashMap::new(),
        }],
    );
    let dead_count = (meta.record_count as f64 * dead_ratio).ceil() as u32;
    for _ in 0..dead_count {
        mgr.record_dead(0);
    }
    mgr
}

fn make_table_managers(
    entries: Vec<(&str, std::sync::Arc<pks_db::storage::region::RegionManager>)>,
) -> std::sync::Arc<
    parking_lot::RwLock<
        std::collections::HashMap<String, std::sync::Arc<pks_db::storage::region::RegionManager>>,
    >,
> {
    
    use std::sync::Arc;

    Arc::new(parking_lot::RwLock::new(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    ))
}

use pks_db::storage::gc_worker::GcWorker;
use pks_db::storage::region::{RegionManager, RegionState, StripeStats};
use pks_db::storage::storage_strategy::global_config;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

// ── Dead ratio boundary: exactly at threshold ───────────────────

#[test]
fn test_gc_dead_ratio_exact_threshold_does_not_trigger() {
    let mgr = make_sealed_mgr(0.5);
    let meta = mgr.get_region(0).unwrap();
    let actual_ratio = meta.dead_count as f64 / meta.record_count as f64;
    assert!(actual_ratio >= 0.5);
    if actual_ratio == 0.5 {
        let needing = mgr.regions_needing_gc();
        assert!(
            needing.is_empty(),
            "Exactly at 50% should NOT trigger GC (> is strict)"
        );
    }
    let mgr2 = make_sealed_mgr(0.51);
    assert!(!mgr2.regions_needing_gc().is_empty());
}

// ── GC trigger: dead ratio just above threshold ──────────────────

#[test]
fn test_gc_trigger_dead_ratio_just_above_threshold() {
    let mgr = make_sealed_mgr(0.51);
    assert!(
        !mgr.regions_needing_gc().is_empty(),
        "dead_ratio 0.51 should trigger GC when threshold is 0.5"
    );
}

// ── GC no trigger: dead ratio just below threshold ───────────────

#[test]
fn test_gc_no_trigger_dead_ratio_just_below_threshold() {
    let mgr = make_sealed_mgr(0.49);
    assert!(
        mgr.regions_needing_gc().is_empty(),
        "dead_ratio 0.49 should NOT trigger GC when threshold is 0.5"
    );
}

// ── Data integrity: RegionMeta preserved across GC setup ────────

#[test]
fn test_gc_data_integrity_after_dead_marking() {
    let mgr = Arc::new(RegionManager::with_config(100, 64));
    for _ in 0..100 {
        mgr.record_write(200);
    }
    mgr.seal_and_rotate();
    let original_meta = mgr.get_region(0).unwrap();
    assert_eq!(original_meta.record_count, 100);
    assert_eq!(original_meta.state, RegionState::Sealing);
    mgr.complete_seal(
        0,
        vec![StripeStats {
            stripe_id: 0,
            record_count: 100,
            field_min: HashMap::from([("id".into(), serde_json::json!(1))]),
            field_max: HashMap::from([("id".into(), serde_json::json!(100))]),
            field_null_count: HashMap::new(),
        }],
    );
    for _ in 0..60 {
        mgr.record_dead(0);
    }
    let updated = mgr.get_region(0).unwrap();
    assert_eq!(
        updated.record_count, 100,
        "record_count unchanged by dead marking"
    );
    assert_eq!(updated.dead_count, 60);
    assert_eq!(updated.state, RegionState::Sealed);
    assert_eq!(updated.stripe_stats.len(), 1);
    assert_eq!(
        updated.stripe_stats[0].field_min["id"],
        serde_json::json!(1)
    );
    assert_eq!(
        updated.stripe_stats[0].field_max["id"],
        serde_json::json!(100)
    );
    assert!(updated.needs_gc());
}

// ── Data integrity: region_count preserved ──────────────────────

#[test]
fn test_gc_data_integrity_region_count_preserved() {
    let mgr = Arc::new(RegionManager::with_config(10, 64));
    for _ in 0..3 {
        for _ in 0..10 {
            mgr.record_write(100);
        }
        let new_id = mgr.seal_and_rotate();
        let rid = new_id - 1;
        mgr.complete_seal(
            rid,
            vec![StripeStats {
                stripe_id: 0,
                record_count: 10,
                field_min: HashMap::new(),
                field_max: HashMap::new(),
                field_null_count: HashMap::new(),
            }],
        );
    }
    for rid in 0..3 {
        for _ in 0..8 {
            mgr.record_dead(rid);
        }
    }
    assert_eq!(mgr.region_count(), 4);
    let needing = mgr.regions_needing_gc();
    assert_eq!(needing.len(), 3);
    assert_eq!(mgr.region_count(), 4);
}

// ── Data integrity: total_record_count unaffected ───────────────

#[test]
fn test_gc_data_integrity_total_records_unaffected() {
    let mgr = Arc::new(RegionManager::with_config(50, 64));
    for _ in 0..50 {
        mgr.record_write(100);
    }
    let total_before = mgr.total_record_count();
    assert_eq!(total_before, 50);
    mgr.seal_and_rotate();
    mgr.complete_seal(
        0,
        vec![StripeStats {
            stripe_id: 0,
            record_count: 50,
            field_min: HashMap::new(),
            field_max: HashMap::new(),
            field_null_count: HashMap::new(),
        }],
    );
    for _ in 0..40 {
        mgr.record_dead(0);
    }
    assert_eq!(
        mgr.total_record_count(),
        50,
        "total_record_count must be unchanged by dead marking"
    );
    assert_eq!(mgr.get_region(0).unwrap().record_count, 50);
    assert_eq!(mgr.get_region(0).unwrap().dead_count, 40);
}

// ── Active region excluded from GC ──────────────────────────────

#[test]
fn test_gc_active_region_excluded_from_gc() {
    let compacted = Arc::new(AtomicU32::new(0));
    let compacted_clone = compacted.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        compacted_clone.fetch_add(1, Ordering::Relaxed);
    });
    let mgr = Arc::new(RegionManager::with_config(10, 64));
    for _ in 0..10 {
        mgr.record_write(100);
    }
    mgr.seal_and_rotate();
    mgr.complete_seal(
        0,
        vec![StripeStats {
            stripe_id: 0,
            record_count: 10,
            field_min: HashMap::new(),
            field_max: HashMap::new(),
            field_null_count: HashMap::new(),
        }],
    );
    for _ in 0..9 {
        mgr.record_dead(0);
    }
    let region1 = mgr
        .get_region(1)
        .expect("region 1 should exist after seal_and_rotate");
    assert_eq!(region1.record_count, 0);
    assert_eq!(region1.state, RegionState::Active);
    let needing = mgr.regions_needing_gc();
    assert_eq!(needing.len(), 1);
    assert!(needing.contains(&0));
    assert!(!needing.contains(&1));
    let config = global_config();
    if config.gc_background_thread {
        let managers = make_table_managers(vec![("t", mgr)]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(compacted.load(Ordering::Relaxed), 0);
        drop(worker);
    }
}
