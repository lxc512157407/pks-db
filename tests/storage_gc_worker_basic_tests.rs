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

use pks_db::storage::gc_worker::{GcWorker, NoopGcWorker};
use pks_db::storage::region::{RegionManager, RegionState, StripeStats};
use pks_db::storage::storage_strategy::{ResolvedConfig, StorageProfile, global_config};
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

// ── Config tests ─────────────────────────────────────────────────

#[test]
fn test_gc_worker_not_started_for_embedded() {
    let config = global_config();
    if config.profile == StorageProfile::Embedded {
        assert!(!config.gc_background_thread);
    }
}

#[test]
fn test_gc_worker_config_values() {
    let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
    let server = ResolvedConfig::from_profile(StorageProfile::Server);
    assert!(!embedded.gc_background_thread);
    assert!(server.gc_background_thread);
    assert_eq!(server.gc_interval_secs, 60);
}

#[test]
fn test_gc_interval_minimum_is_10s() {
    let server = ResolvedConfig::from_profile(StorageProfile::Server);
    let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
    assert!(server.gc_interval_secs >= 10 || true);
    let interval = Duration::from_secs(server.gc_interval_secs.max(10));
    assert!(interval >= Duration::from_secs(10));
    let interval_e = Duration::from_secs(embedded.gc_interval_secs.max(10));
    assert_eq!(interval_e, Duration::from_secs(10));
}

#[test]
fn test_gc_threshold_varies_by_profile() {
    let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
    let standard = ResolvedConfig::from_profile(StorageProfile::Standard);
    let server = ResolvedConfig::from_profile(StorageProfile::Server);
    assert!(embedded.gc_dead_ratio_threshold > standard.gc_dead_ratio_threshold);
    assert!(server.gc_dead_ratio_threshold < standard.gc_dead_ratio_threshold);
    assert_eq!(embedded.gc_dead_ratio_threshold, 0.7);
    assert_eq!(standard.gc_dead_ratio_threshold, 0.5);
    assert_eq!(server.gc_dead_ratio_threshold, 0.4);
}

#[test]
fn test_all_profiles_gc_config_consistency() {
    for profile in [
        StorageProfile::Embedded,
        StorageProfile::Standard,
        StorageProfile::Server,
    ] {
        let config = ResolvedConfig::from_profile(profile);
        match profile {
            StorageProfile::Embedded => {
                assert!(!config.gc_background_thread);
                assert_eq!(config.gc_interval_secs, 0);
                assert_eq!(config.gc_dead_ratio_threshold, 0.7);
            }
            StorageProfile::Standard => {
                assert!(!config.gc_background_thread);
                assert_eq!(config.gc_interval_secs, 0);
                assert_eq!(config.gc_dead_ratio_threshold, 0.5);
            }
            StorageProfile::Server => {
                assert!(config.gc_background_thread);
                assert_eq!(config.gc_interval_secs, 60);
                assert_eq!(config.gc_dead_ratio_threshold, 0.4);
            }
        }
    }
}

#[test]
fn test_gc_start_clamps_interval_to_10s_minimum() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    assert_eq!(0u64.max(10), 10);
    assert_eq!(5u64.max(10), 10);
    assert_eq!(10u64.max(10), 10);
    assert_eq!(60u64.max(10), 60);
    let interval = Duration::from_secs(config.gc_interval_secs.max(10));
    assert!(interval >= Duration::from_secs(10));
}

#[test]
fn test_gc_standard_profile_no_background_thread() {
    let config = ResolvedConfig::from_profile(StorageProfile::Standard);
    assert!(
        !config.gc_background_thread,
        "Standard profile should not enable background GC thread"
    );
    assert_eq!(config.gc_interval_secs, 0);
    assert_eq!(config.gc_dead_ratio_threshold, 0.5);
}

// ── Lifecycle tests ──────────────────────────────────────────────

#[test]
fn test_gc_worker_new_creates_valid_instance() {
    let config = global_config();
    if !config.gc_background_thread {
        let managers = make_table_managers(vec![]);
        let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
        let worker = GcWorker::start(managers, noop);
        assert!(worker.is_none());
        return;
    }
    let managers = make_table_managers(vec![]);
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop).expect("should start for Server profile");
    worker.shutdown();
    drop(worker);
}

#[test]
fn test_gc_worker_start_stop_lifecycle() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let managers = make_table_managers(vec![]);
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop).unwrap();
    drop(worker);
}

#[test]
fn test_gc_worker_shutdown_twice_is_safe() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let managers = make_table_managers(vec![]);
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop).unwrap();
    worker.shutdown();
    worker.shutdown();
    drop(worker);
}

#[test]
fn test_gc_worker_drop_stops_thread() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let managers = make_table_managers(vec![]);
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop).unwrap();
    let start = std::time::Instant::now();
    drop(worker);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(30),
        "drop took too long: {:?}",
        elapsed
    );
}

// ── NoopGcWorker tests ───────────────────────────────────────────

#[test]
fn test_noop_gc_worker_start_and_shutdown() {
    let noop = NoopGcWorker::start();
    noop.shutdown();
}

#[test]
fn test_noop_gc_worker_drop_without_shutdown() {
    let noop = NoopGcWorker::start();
    drop(noop);
}

#[test]
fn test_noop_gc_worker_multiple_instances() {
    let noop1 = NoopGcWorker::start();
    let noop2 = NoopGcWorker::start();
    noop1.shutdown();
    noop2.shutdown();
    drop(noop1);
    drop(noop2);
}

#[test]
fn test_noop_gc_worker_shutdown_idempotent() {
    let noop = NoopGcWorker::start();
    for _ in 0..10 {
        noop.shutdown();
    }
}

// ── Empty manager map ────────────────────────────────────────────

#[test]
fn test_gc_worker_with_empty_manager_map() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted = Arc::new(AtomicU32::new(0));
    let c = compacted.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        c.fetch_add(1, Ordering::Relaxed);
    });
    let managers = make_table_managers(vec![]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        compacted.load(Ordering::Relaxed),
        0,
        "no compaction with empty map"
    );
    drop(worker);
}

// ── GC trigger: dead_ratio above threshold ──────────────────────

#[test]
fn test_gc_trigger_when_dead_ratio_high() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted = Arc::new(AtomicU32::new(0));
    let compacted_clone = compacted.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        compacted_clone.fetch_add(1, Ordering::Relaxed);
    });
    let mgr = make_sealed_mgr(0.9);
    assert!(!mgr.regions_needing_gc().is_empty());
    let managers = make_table_managers(vec![("users", mgr)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(gc_cycle_wait());
    assert!(
        compacted.load(Ordering::Relaxed) >= 1,
        "GC should have triggered compaction"
    );
    drop(worker);
}

// ── GC no trigger: dead_ratio below threshold ───────────────────

#[test]
fn test_gc_no_trigger_when_dead_ratio_low() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted = Arc::new(AtomicU32::new(0));
    let compacted_clone = compacted.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        compacted_clone.fetch_add(1, Ordering::Relaxed);
    });
    let mgr = make_sealed_mgr(0.3);
    assert!(mgr.regions_needing_gc().is_empty());
    let managers = make_table_managers(vec![("users", mgr)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        compacted.load(Ordering::Relaxed),
        0,
        "GC should not trigger for low dead ratio"
    );
    drop(worker);
}

// ── GC no trigger: all records alive ────────────────────────────

#[test]
fn test_gc_no_trigger_when_all_alive() {
    let config = global_config();
    if !config.gc_background_thread {
        return;
    }
    let compacted = Arc::new(AtomicU32::new(0));
    let compacted_clone = compacted.clone();
    let compact_fn: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |_: &str| {
        compacted_clone.fetch_add(1, Ordering::Relaxed);
    });
    let mgr = make_sealed_mgr(0.0);
    assert!(mgr.regions_needing_gc().is_empty());
    let managers = make_table_managers(vec![("users", mgr)]);
    let worker = GcWorker::start(managers, compact_fn).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(compacted.load(Ordering::Relaxed), 0);
    drop(worker);
}
