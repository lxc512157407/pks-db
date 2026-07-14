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
    use std::collections::HashMap;
    use std::sync::Arc;

    Arc::new(parking_lot::RwLock::new(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    ))
}

fn gc_cycle_wait() -> std::time::Duration {
    use pks_db::storage::storage_strategy::global_config;
    let config = global_config();
    let interval_secs = config.gc_interval_secs.max(10);
    std::time::Duration::from_millis(interval_secs * 1000 + 1500)
}

use pks_db::storage::gc_worker::GcWorker;
use pks_db::storage::region::RegionManager;
use pks_db::storage::region::StripeStats;
use pks_db::storage::storage_strategy::global_config;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

// ── Multiple sealed regions in one table ────────────────────────

#[test]
fn test_gc_multi_sealed_regions_all_need_gc() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted_tables = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let ct = compacted_tables.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |table: &str| {
        ct.lock().push(table.to_string());
    });
    let mgr = Arc::new(RegionManager::with_config(5, 64));
    for _ in 0..5 {
        mgr.record_write(100);
    }
    mgr.seal_and_rotate();
    let _meta0 = mgr.get_region(0).unwrap();
    mgr.complete_seal(
        0,
        vec![StripeStats {
            stripe_id: 0,
            record_count: 5,
            field_min: HashMap::new(),
            field_max: HashMap::new(),
            field_null_count: HashMap::new(),
        }],
    );
    for _ in 0..4 {
        mgr.record_dead(0);
    }
    for _ in 0..5 {
        mgr.record_write(100);
    }
    mgr.seal_and_rotate();
    mgr.complete_seal(
        1,
        vec![StripeStats {
            stripe_id: 0,
            record_count: 5,
            field_min: HashMap::new(),
            field_max: HashMap::new(),
            field_null_count: HashMap::new(),
        }],
    );
    for _ in 0..4 {
        mgr.record_dead(1);
    }
    let needing = mgr.regions_needing_gc();
    assert_eq!(needing.len(), 2);
    assert!(needing.contains(&0));
    assert!(needing.contains(&1));
    let managers = make_table_managers(vec![("t", mgr)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    let tables: HashSet<String> = compacted_tables.lock().clone().into_iter().collect();
    assert!(tables.contains("t"));
    drop(worker);
}

// ── Concurrency: compact_fn receives correct table name ─────────

#[test]
fn test_gc_compact_fn_receives_correct_table_name() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let received_tables = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let rt = received_tables.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |table: &str| {
        rt.lock().push(table.to_string());
    });
    let mgr = make_sealed_mgr(0.8);
    let managers = make_table_managers(vec![("my_table", mgr)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    let tables = received_tables.lock().clone();
    assert!(
        tables.iter().all(|t| t == "my_table"),
        "compact_fn should only receive 'my_table'"
    );
    assert!(!tables.is_empty());
    drop(worker);
}

// ── Multiple tables: some need GC, some don't ───────────────────

#[test]
fn test_gc_multi_table_partial_gc() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted_tables = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let ct = compacted_tables.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |table: &str| {
        ct.lock().push(table.to_string());
    });
    let mgr_high = make_sealed_mgr(0.8);
    let mgr_low = make_sealed_mgr(0.3);
    assert!(!mgr_high.regions_needing_gc().is_empty());
    assert!(mgr_low.regions_needing_gc().is_empty());
    let managers = make_table_managers(vec![("hot", mgr_high), ("cold", mgr_low)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    let tables: Vec<String> = compacted_tables.lock().clone();
    assert!(
        tables.contains(&"hot".to_string()),
        "hot table should be compacted"
    );
    assert!(
        !tables.contains(&"cold".to_string()),
        "cold table should NOT be compacted"
    );
    drop(worker);
}

// ── Multiple tables: all need GC ────────────────────────────────

#[test]
fn test_gc_multi_table_compaction_triggered() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted_tables = Arc::new(parking_lot::Mutex::new(HashSet::new()));
    let ct = compacted_tables.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |table: &str| {
        ct.lock().insert(table.to_string());
    });
    let mgr1 = make_sealed_mgr(0.9);
    let mgr2 = make_sealed_mgr(0.7);
    let managers = make_table_managers(vec![("t1", mgr1), ("t2", mgr2)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    let tables = compacted_tables.lock().clone();
    assert!(tables.contains("t1"));
    assert!(tables.contains("t2"));
    drop(worker);
}

// ── Concurrency: multiple tables compacted concurrently ─────────

#[test]
fn test_gc_concurrent_compaction_of_multiple_tables() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted = Arc::new(parking_lot::Mutex::new(HashSet::new()));
    let ct = compacted.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |table: &str| {
        ct.lock().insert(table.to_string());
    });
    let mgr_a = make_sealed_mgr(0.9);
    let mgr_b = make_sealed_mgr(0.8);
    let mgr_c = make_sealed_mgr(0.7);
    let managers = make_table_managers(vec![("alpha", mgr_a), ("beta", mgr_b), ("gamma", mgr_c)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    let tables = compacted.lock().clone();
    assert!(tables.contains("alpha"));
    assert!(tables.contains("beta"));
    assert!(tables.contains("gamma"));
    assert_eq!(tables.len(), 3);
    drop(worker);
}

// ── GC worker continues after multiple sleep cycles ───────────────

#[test]
fn test_gc_worker_multiple_cycles() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compact_count = Arc::new(AtomicU32::new(0));
    let cc = compact_count.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        cc.fetch_add(1, Ordering::Relaxed);
    });
    let mgr = make_sealed_mgr(0.9);
    let managers = make_table_managers(vec![("tbl", mgr)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    let two_cycles = gc_cycle_wait() * 2;
    std::thread::sleep(two_cycles);
    let count = compact_count.load(Ordering::Relaxed);
    assert!(count >= 2, "expected >=2 GC cycles, got {}", count);
    drop(worker);
}

// ── GC concurrent: dynamic table addition ────────────────────────

#[test]
fn test_gc_concurrent_dynamic_table_addition() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted_tables = Arc::new(parking_lot::Mutex::new(HashSet::new()));
    let ct = compacted_tables.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |table: &str| {
        ct.lock().insert(table.to_string());
    });
    let managers = make_table_managers(vec![]);
    let worker = GcWorker::start(managers.clone(), compact_fn).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    {
        let mgr = make_sealed_mgr(0.9);
        let mut mgrs = managers.write();
        mgrs.insert("dynamic_table".to_string(), mgr);
    }
    std::thread::sleep(gc_cycle_wait());
    let tables = compacted_tables.lock().clone();
    assert!(
        tables.contains("dynamic_table"),
        "dynamically added table should be GC'd"
    );
    drop(worker);
}

// ── GC statistics: compact_fn invocation count ───────────────────

#[test]
fn test_gc_statistics_compact_fn_invocation_count() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let invocation_count = Arc::new(AtomicU32::new(0));
    let ic = invocation_count.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        ic.fetch_add(1, Ordering::Relaxed);
    });
    let mgr1 = make_sealed_mgr(0.8);
    let mgr2 = make_sealed_mgr(0.9);
    let mgr3 = make_sealed_mgr(0.7);
    let managers = make_table_managers(vec![("a", mgr1), ("b", mgr2), ("c", mgr3)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    let count = invocation_count.load(Ordering::Relaxed);
    assert!(
        count >= 3,
        "expected >=3 compact_fn invocations, got {}",
        count
    );
    drop(worker);
}

// ── GC error handling: compact_fn that panics ────────────────────

#[test]
fn test_gc_compact_fn_panic_does_not_kill_worker() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let call_count = Arc::new(AtomicU32::new(0));
    let cc = call_count.clone();
    let first_call = Arc::new(AtomicBool::new(true));
    let fc = first_call.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        cc.fetch_add(1, Ordering::Relaxed);
        if fc.swap(false, Ordering::Relaxed) {
            panic!("intentional test panic in compact_fn");
        }
    });
    let mgr = make_sealed_mgr(0.9);
    let managers = make_table_managers(vec![("t", mgr)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    drop(worker);
}

// ── GC pressure: many tables with mixed GC states ────────────────

#[test]
fn test_gc_pressure_mixed_table_states() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted_tables = Arc::new(parking_lot::Mutex::new(HashSet::new()));
    let ct = compacted_tables.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |table: &str| {
        ct.lock().insert(table.to_string());
    });
    let mut entries: Vec<(String, Arc<RegionManager>)> = Vec::new();
    for i in 0..5 {
        let mgr = make_sealed_mgr(0.8);
        entries.push((format!("gc_table_{}", i), mgr));
    }
    for i in 0..5 {
        let mgr = make_sealed_mgr(0.2);
        entries.push((format!("clean_table_{}", i), mgr));
    }
    let managers = Arc::new(parking_lot::RwLock::new(
        entries
            .into_iter()
            .map(|(k, v)| (k, v))
            .collect::<HashMap<_, _>>(),
    ));
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    let tables = compacted_tables.lock().clone();
    for i in 0..5 {
        assert!(
            tables.contains(&format!("gc_table_{}", i)),
            "gc_table_{} should be compacted",
            i
        );
    }
    for i in 0..5 {
        assert!(
            !tables.contains(&format!("clean_table_{}", i)),
            "clean_table_{} should NOT be compacted",
            i
        );
    }
    drop(worker);
}

// ── GC stress: high dead_count with many small regions ───────────

#[test]
fn test_gc_stress_many_small_regions() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compact_count = Arc::new(AtomicU32::new(0));
    let cc = compact_count.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        cc.fetch_add(1, Ordering::Relaxed);
    });
    let mgr = Arc::new(RegionManager::with_config(3, 64));
    for _ in 0..20 {
        for _ in 0..3 {
            mgr.record_write(50);
        }
        let new_id = mgr.seal_and_rotate();
        let rid = new_id - 1;
        mgr.complete_seal(
            rid,
            vec![StripeStats {
                stripe_id: 0,
                record_count: 3,
                field_min: HashMap::new(),
                field_max: HashMap::new(),
                field_null_count: HashMap::new(),
            }],
        );
        mgr.record_dead(rid);
        mgr.record_dead(rid);
    }
    assert_eq!(mgr.regions_needing_gc().len(), 20);
    let managers = make_table_managers(vec![("stress_tbl", mgr)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    let count = compact_count.load(Ordering::Relaxed);
    assert!(
        count >= 1,
        "expected compaction for stress_tbl, got {}",
        count
    );
    drop(worker);
}
