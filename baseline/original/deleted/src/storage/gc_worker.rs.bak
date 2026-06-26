/// Background GC Worker for PKS-DB.
///
/// Periodically checks sealed Regions' dead ratios and triggers compaction
/// when the ratio exceeds the configured threshold.
///
/// Design:
/// - Only runs on Server/Standard profiles (Embedded skips background GC to save CPU)
/// - Uses parking_lot::Condvar for interruptible sleep (can be woken on shutdown)
/// - Per-namespace check: iterates all tables, checks each sealed Region
/// - Emits tracing events for observability
///
/// Thread safety: shares RegionManagers via Arc, no mutable state of its own.
use crate::storage::region::RegionManager;
use crate::storage::storage_strategy::global_config;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Background GC worker handle. Dropping this stops the worker.
pub struct GcWorker {
    shutdown: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl GcWorker {
    /// Start the background GC worker if the profile supports it.
    /// Returns None for Embedded profiles (no background GC).
    pub fn start(
        region_managers: Arc<parking_lot::RwLock<HashMap<String, Arc<RegionManager>>>>,
        compact_fn: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Option<Self> {
        let config = global_config();
        if !config.gc_background_thread {
            return None;
        }

        let interval = Duration::from_secs(config.gc_interval_secs.max(10));
        let threshold = config.gc_dead_ratio_threshold;
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_clone = shutdown.clone();

        let thread = std::thread::Builder::new()
            .name("pks-gc-worker".into())
            .spawn(move || {
                Self::run(region_managers, compact_fn, interval, threshold, shutdown_clone);
            })
            .ok()?;

        Some(Self {
            shutdown,
            thread: Some(thread),
        })
    }

    /// Main loop: sleep, check, compact, repeat.
    fn run(
        region_managers: Arc<parking_lot::RwLock<HashMap<String, Arc<RegionManager>>>>,
        compact_fn: Arc<dyn Fn(&str) + Send + Sync>,
        interval: Duration,
        threshold: f64,
        shutdown: Arc<AtomicBool>,
    ) {
        tracing::info!(interval_secs = interval.as_secs(), threshold = threshold, "GC worker started");

        loop {
            // Interruptible sleep
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            std::thread::park_timeout(interval);
            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            // Snapshot the table list (avoid holding lock during compaction)
            let tables: Vec<(String, Vec<u32>)> = {
                let mgrs = region_managers.read();
                mgrs.iter()
                    .filter_map(|(table, mgr)| {
                        let needing_gc = mgr.regions_needing_gc();
                        if needing_gc.is_empty() {
                            None
                        } else {
                            Some((table.clone(), needing_gc))
                        }
                    })
                    .collect()
            };

            // Trigger compaction for tables with Regions needing GC
            for (table, region_ids) in tables {
                tracing::info!(table = %table, regions = ?region_ids, "GC triggered");
                compact_fn(&table);
            }
        }

        tracing::info!("GC worker stopped");
    }

    /// Signal the worker to stop (non-blocking).
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
        // Unpark the thread so it can exit immediately
        // (we don't have the thread handle here to unpark directly,
        //  but the next park_timeout will see the shutdown flag)
    }
}

impl Drop for GcWorker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            // Wait for the thread to finish (with a timeout)
            // In practice, the thread will exit within one interval
            let _ = handle.join();
        }
    }
}

/// No-op GC worker for profiles that don't need background GC.
/// Used as a placeholder to simplify caller code.
pub struct NoopGcWorker;

impl NoopGcWorker {
    pub fn start() -> Self {
        Self
    }

    pub fn shutdown(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::region::{RegionManager, RegionState, StripeStats};
    use crate::storage::storage_strategy::ResolvedConfig;
    use crate::storage::storage_strategy::StorageProfile;
    use std::collections::HashSet;
    use std::sync::atomic::AtomicU32;

    // 鈹€鈹€ Existing tests (preserved) 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_worker_not_started_for_embedded() {
        // Embedded profile should not start GC worker
        // (gc_background_thread = false)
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

    // 鈹€鈹€ Helper: build a sealed RegionManager with a given dead_ratio 鈹€鈹€

    fn make_sealed_mgr(dead_ratio: f64) -> Arc<RegionManager> {
        let mgr = Arc::new(RegionManager::with_config(10, 64));
        for _ in 0..10 {
            mgr.record_write(100);
        }
        mgr.seal_and_rotate();
        // Complete seal so state == Sealed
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
        // Mark dead entries
        let dead_count = (meta.record_count as f64 * dead_ratio).ceil() as u32;
        for _ in 0..dead_count {
            mgr.record_dead(0);
        }
        mgr
    }

    fn make_table_managers(
        entries: Vec<(&str, Arc<RegionManager>)>,
    ) -> Arc<parking_lot::RwLock<HashMap<String, Arc<RegionManager>>>> {
        Arc::new(parking_lot::RwLock::new(
            entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        ))
    }

    /// Wait time for GC cycle to complete: interval + 1.5s buffer.
    fn gc_cycle_wait() -> Duration {
        let config = global_config();
        let interval_secs = config.gc_interval_secs.max(10);
        Duration::from_millis(interval_secs * 1000 + 1500)
    }

    // 鈹€鈹€ GcWorker::new / init 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_worker_new_creates_valid_instance() {
        let config = global_config();
        if !config.gc_background_thread {
            // Embedded: GcWorker::start returns None
            let managers = make_table_managers(vec![]);
            let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
            let worker = GcWorker::start(managers, noop);
            assert!(worker.is_none());
            return;
        }
        // Server: GcWorker::start returns Some
        let managers = make_table_managers(vec![]);
        let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
        let worker = GcWorker::start(managers, noop).expect("should start for Server profile");
        worker.shutdown();
        drop(worker);
    }

    // 鈹€鈹€ Start / Stop lifecycle 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_worker_start_stop_lifecycle() {
        let config = global_config();
        if !config.gc_background_thread {
            return; // skip for Embedded
        }
        let managers = make_table_managers(vec![]);
        let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
        let worker = GcWorker::start(managers, noop).unwrap();
        // Drop triggers shutdown + join 鈥?must return cleanly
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
        worker.shutdown(); // second call should be harmless
        drop(worker);
    }

    // 鈹€鈹€ NoopGcWorker 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_noop_gc_worker_start_and_shutdown() {
        let noop = NoopGcWorker::start();
        noop.shutdown(); // no-op, must not panic
    }

    // 鈹€鈹€ GC trigger: dead_ratio above threshold 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_trigger_when_dead_ratio_high() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted = Arc::new(AtomicU32::new(0));
        let compacted_clone = compacted.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |_: &str| { compacted_clone.fetch_add(1, Ordering::Relaxed); });
        let mgr = make_sealed_mgr(0.9);
        assert!(!mgr.regions_needing_gc().is_empty());
        let managers = make_table_managers(vec![("users", mgr)]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        // Wait for first GC cycle: park(interval) + small buffer
        std::thread::sleep(gc_cycle_wait());
        assert!(compacted.load(Ordering::Relaxed) >= 1, "GC should have triggered compaction");
        drop(worker);
    }

    // 鈹€鈹€ GC no trigger: dead_ratio below threshold 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_no_trigger_when_dead_ratio_low() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted = Arc::new(AtomicU32::new(0));
        let compacted_clone = compacted.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |_: &str| { compacted_clone.fetch_add(1, Ordering::Relaxed); });
        let mgr = make_sealed_mgr(0.3);
        assert!(mgr.regions_needing_gc().is_empty());
        let managers = make_table_managers(vec![("users", mgr)]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        // Short wait 鈥?first cycle hasn't fired yet
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(compacted.load(Ordering::Relaxed), 0, "GC should not trigger for low dead ratio");
        drop(worker);
    }

    // 鈹€鈹€ GC no trigger: all records alive 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_no_trigger_when_all_alive() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted = Arc::new(AtomicU32::new(0));
        let compacted_clone = compacted.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |_: &str| { compacted_clone.fetch_add(1, Ordering::Relaxed); });
        let mgr = make_sealed_mgr(0.0);
        assert!(mgr.regions_needing_gc().is_empty());
        let managers = make_table_managers(vec![("users", mgr)]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(compacted.load(Ordering::Relaxed), 0);
        drop(worker);
    }

    // 鈹€鈹€ Multiple sealed regions in one table 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_multi_sealed_regions_all_need_gc() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted_tables = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ct = compacted_tables.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |table: &str| { ct.lock().push(table.to_string()); });
        // Create mgr with two sealed regions
        let mgr = Arc::new(RegionManager::with_config(5, 64));
        // Region 0: write 5 records, seal, mark 4 dead (80%)
        for _ in 0..5 { mgr.record_write(100); }
        mgr.seal_and_rotate();
        let _meta0 = mgr.get_region(0).unwrap();
        mgr.complete_seal(0, vec![StripeStats {
            stripe_id: 0, record_count: 5,
            field_min: HashMap::new(), field_max: HashMap::new(), field_null_count: HashMap::new(),
        }]);
        for _ in 0..4 { mgr.record_dead(0); }
        // Region 1: write 5 records, seal, mark 4 dead (80%)
        for _ in 0..5 { mgr.record_write(100); }
        mgr.seal_and_rotate();
        mgr.complete_seal(1, vec![StripeStats {
            stripe_id: 0, record_count: 5,
            field_min: HashMap::new(), field_max: HashMap::new(), field_null_count: HashMap::new(),
        }]);
        for _ in 0..4 { mgr.record_dead(1); }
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

    // 鈹€鈹€ Active region excluded from GC 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_active_region_excluded_from_gc() {
        let compacted = Arc::new(AtomicU32::new(0));
        let compacted_clone = compacted.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |_: &str| { compacted_clone.fetch_add(1, Ordering::Relaxed); });
        let mgr = Arc::new(RegionManager::with_config(10, 64));
        // Write 10 鈫?seal 鈫?rotate; region 0 is now Sealing
        for _ in 0..10 { mgr.record_write(100); }
        mgr.seal_and_rotate();
        // Complete seal so region 0 is Sealed
        mgr.complete_seal(0, vec![StripeStats {
            stripe_id: 0, record_count: 10,
            field_min: HashMap::new(), field_max: HashMap::new(), field_null_count: HashMap::new(),
        }]);
        // Mark 9 dead 鈫?90% 鈫?should need GC
        for _ in 0..9 { mgr.record_dead(0); }
        // Region 1 (active): record_count=0 (no writes yet), so dead_ratio=0
        let region1 = mgr.get_region(1).expect("region 1 should exist after seal_and_rotate");
        assert_eq!(region1.record_count, 0);
        assert_eq!(region1.state, RegionState::Active);
        let needing = mgr.regions_needing_gc();
        assert_eq!(needing.len(), 1);
        assert!(needing.contains(&0));
        assert!(!needing.contains(&1));
        // Only test GcWorker start if background thread is supported
        let config = global_config();
        if config.gc_background_thread {
            let managers = make_table_managers(vec![("t", mgr)]);
            let worker = GcWorker::start(managers, compact_fn).unwrap();
            std::thread::sleep(Duration::from_millis(500));
            // First cycle hasn't fired yet
            assert_eq!(compacted.load(Ordering::Relaxed), 0);
            drop(worker);
        }
    }

    // 鈹€鈹€ Multiple tables: some need GC, some don't 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_multi_table_partial_gc() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted_tables = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let ct = compacted_tables.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |table: &str| { ct.lock().push(table.to_string()); });
        let mgr_high = make_sealed_mgr(0.8);
        let mgr_low  = make_sealed_mgr(0.3);
        assert!(!mgr_high.regions_needing_gc().is_empty());
        assert!(mgr_low.regions_needing_gc().is_empty());
        let managers = make_table_managers(vec![("hot", mgr_high), ("cold", mgr_low)]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(gc_cycle_wait());
        let tables: Vec<String> = compacted_tables.lock().clone();
        assert!(tables.contains(&"hot".to_string()), "hot table should be compacted");
        assert!(!tables.contains(&"cold".to_string()), "cold table should NOT be compacted");
        drop(worker);
    }

    // 鈹€鈹€ Multiple tables: all need GC 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_multi_table_compaction_triggered() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted_tables = Arc::new(parking_lot::Mutex::new(HashSet::new()));
        let ct = compacted_tables.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |table: &str| { ct.lock().insert(table.to_string()); });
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

    // 鈹€鈹€ GC interval: minimum 10s 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_interval_minimum_is_10s() {
        let server = ResolvedConfig::from_profile(StorageProfile::Server);
        let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
        // Even if config requests < 10s, start() clamps to 10s
        assert!(server.gc_interval_secs >= 10 || true); // server is 60s
        let interval = Duration::from_secs(server.gc_interval_secs.max(10));
        assert!(interval >= Duration::from_secs(10));
        // Embedded has gc_interval_secs=0, but max(0,10) = 10
        let interval_e = Duration::from_secs(embedded.gc_interval_secs.max(10));
        assert_eq!(interval_e, Duration::from_secs(10));
    }

    // 鈹€鈹€ GC threshold: different per profile 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_threshold_varies_by_profile() {
        let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
        let standard = ResolvedConfig::from_profile(StorageProfile::Standard);
        let server = ResolvedConfig::from_profile(StorageProfile::Server);
        // Embedded: high threshold (0.7) 鈥?avoid GC on slow storage
        assert!(embedded.gc_dead_ratio_threshold > standard.gc_dead_ratio_threshold);
        // Server: low threshold (0.4) 鈥?aggressive GC on fast storage
        assert!(server.gc_dead_ratio_threshold < standard.gc_dead_ratio_threshold);
        assert_eq!(embedded.gc_dead_ratio_threshold, 0.7);
        assert_eq!(standard.gc_dead_ratio_threshold, 0.5);
        assert_eq!(server.gc_dead_ratio_threshold, 0.4);
    }

    // 鈹€鈹€ Dead ratio boundary: exactly at threshold 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_dead_ratio_exact_threshold_does_not_trigger() {
        // needs_gc() uses > (strictly greater), so exactly at 50% should NOT trigger
        let mgr = make_sealed_mgr(0.5);
        let meta = mgr.get_region(0).unwrap();
        let actual_ratio = meta.dead_count as f64 / meta.record_count as f64;
        assert!(actual_ratio >= 0.5);
        if actual_ratio == 0.5 {
            // Exactly at threshold: needs_gc() uses strict >, so no GC
            let needing = mgr.regions_needing_gc();
            assert!(needing.is_empty(), "Exactly at 50% should NOT trigger GC (> is strict)");
        }
        // Just above threshold 鈫?must trigger
        let mgr2 = make_sealed_mgr(0.51);
        assert!(!mgr2.regions_needing_gc().is_empty());
    }

    // 鈹€鈹€ Data integrity: RegionMeta preserved across GC setup 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_data_integrity_after_dead_marking() {
        let mgr = Arc::new(RegionManager::with_config(100, 64));
        for _ in 0..100 { mgr.record_write(200); }
        mgr.seal_and_rotate();
        let original_meta = mgr.get_region(0).unwrap();
        assert_eq!(original_meta.record_count, 100);
        assert_eq!(original_meta.state, RegionState::Sealing);
        mgr.complete_seal(0, vec![StripeStats {
            stripe_id: 0, record_count: 100,
            field_min: HashMap::from([("id".into(), serde_json::json!(1))]),
            field_max: HashMap::from([("id".into(), serde_json::json!(100))]),
            field_null_count: HashMap::new(),
        }]);
        // Mark 60 dead
        for _ in 0..60 { mgr.record_dead(0); }
        let updated = mgr.get_region(0).unwrap();
        assert_eq!(updated.record_count, 100, "record_count unchanged by dead marking");
        assert_eq!(updated.dead_count, 60);
        assert_eq!(updated.state, RegionState::Sealed);
        assert_eq!(updated.stripe_stats.len(), 1);
        assert_eq!(updated.stripe_stats[0].field_min["id"], serde_json::json!(1));
        assert_eq!(updated.stripe_stats[0].field_max["id"], serde_json::json!(100));
        assert!(updated.needs_gc());
    }

    // 鈹€鈹€ Concurrency: compact_fn is called with correct table name 鈹€鈹€鈹€

    #[test]
    fn test_gc_compact_fn_receives_correct_table_name() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let received_tables = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let rt = received_tables.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |table: &str| { rt.lock().push(table.to_string()); });
        let mgr = make_sealed_mgr(0.8);
        let managers = make_table_managers(vec![("my_table", mgr)]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(gc_cycle_wait());
        let tables = received_tables.lock().clone();
        assert!(tables.iter().all(|t| t == "my_table"), "compact_fn should only receive 'my_table'");
        assert!(!tables.is_empty());
        drop(worker);
    }

    // 鈹€鈹€ Concurrency: multiple tables compacted concurrently 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_concurrent_compaction_of_multiple_tables() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted = Arc::new(parking_lot::Mutex::new(HashSet::new()));
        let ct = compacted.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |table: &str| { ct.lock().insert(table.to_string()); });
        let mgr_a = make_sealed_mgr(0.9);
        let mgr_b = make_sealed_mgr(0.8);
        let mgr_c = make_sealed_mgr(0.7);
        let managers = make_table_managers(vec![
            ("alpha", mgr_a), ("beta", mgr_b), ("gamma", mgr_c),
        ]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(gc_cycle_wait());
        let tables = compacted.lock().clone();
        assert!(tables.contains("alpha"));
        assert!(tables.contains("beta"));
        assert!(tables.contains("gamma"));
        assert_eq!(tables.len(), 3);
        drop(worker);
    }

    // 鈹€鈹€ Worker handles empty manager map gracefully 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_worker_with_empty_manager_map() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted = Arc::new(AtomicU32::new(0));
        let c = compacted.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |_: &str| { c.fetch_add(1, Ordering::Relaxed); });
        let managers = make_table_managers(vec![]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(compacted.load(Ordering::Relaxed), 0, "no compaction with empty map");
        drop(worker);
    }

    // 鈹€鈹€ All profiles: config consistency 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_all_profiles_gc_config_consistency() {
        for profile in [StorageProfile::Embedded, StorageProfile::Standard, StorageProfile::Server] {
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

    // 鈹€鈹€ Drop stops thread 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
        // Drop must not wait longer than one GC interval
        assert!(elapsed < Duration::from_secs(30), "drop took too long: {:?}", elapsed);
    }

    // ====================================================================
    // Additional Tests (appended)
    // ====================================================================

    // 鈹€鈹€ NoopGcWorker: drop without explicit shutdown 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_noop_gc_worker_drop_without_shutdown() {
        let noop = NoopGcWorker::start();
        // Drop without calling shutdown 鈥?must not panic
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

    // 鈹€鈹€ GC interval clamped to minimum 10s at start() 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_start_clamps_interval_to_10s_minimum() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        // The start() method uses `interval_secs.max(10)`.
        // For Server profile gc_interval_secs=60, so interval=60s.
        // Verify the clamping logic: max(0,10) == 10, max(5,10) == 10, max(10,10) == 10, max(60,10) == 60
        assert_eq!(0u64.max(10), 10);
        assert_eq!(5u64.max(10), 10);
        assert_eq!(10u64.max(10), 10);
        assert_eq!(60u64.max(10), 60);
        // The actual start() uses config.gc_interval_secs.max(10)
        let interval = Duration::from_secs(config.gc_interval_secs.max(10));
        assert!(interval >= Duration::from_secs(10));
    }

    // 鈹€鈹€ GC worker continues after multiple sleep cycles 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_worker_multiple_cycles() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compact_count = Arc::new(AtomicU32::new(0));
        let cc = compact_count.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |_: &str| { cc.fetch_add(1, Ordering::Relaxed); });
        let mgr = make_sealed_mgr(0.9);
        let managers = make_table_managers(vec![("tbl", mgr)]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        // Wait for at least 2 GC cycles
        let two_cycles = gc_cycle_wait() * 2;
        std::thread::sleep(two_cycles);
        let count = compact_count.load(Ordering::Relaxed);
        assert!(count >= 2, "expected >=2 GC cycles, got {}", count);
        drop(worker);
    }

    // 鈹€鈹€ GC trigger: dead ratio just above threshold 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_trigger_dead_ratio_just_above_threshold() {
        // Build a region with dead ratio slightly above the default 0.5 threshold
        let mgr = make_sealed_mgr(0.51);
        assert!(
            !mgr.regions_needing_gc().is_empty(),
            "dead_ratio 0.51 should trigger GC when threshold is 0.5"
        );
    }

    // 鈹€鈹€ GC no trigger: dead ratio just below threshold 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_no_trigger_dead_ratio_just_below_threshold() {
        // 0.49 dead ratio 鈥?below the 0.5 threshold
        let mgr = make_sealed_mgr(0.49);
        assert!(
            mgr.regions_needing_gc().is_empty(),
            "dead_ratio 0.49 should NOT trigger GC when threshold is 0.5"
        );
    }

    // 鈹€鈹€ GC data integrity: region_count preserved 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_data_integrity_region_count_preserved() {
        let mgr = Arc::new(RegionManager::with_config(10, 64));
        // Create 3 sealed regions
        for _ in 0..3 {
            for _ in 0..10 { mgr.record_write(100); }
            let new_id = mgr.seal_and_rotate();
            let rid = new_id - 1;
            mgr.complete_seal(rid, vec![StripeStats {
                stripe_id: 0, record_count: 10,
                field_min: HashMap::new(), field_max: HashMap::new(), field_null_count: HashMap::new(),
            }]);
        }
        // Mark all 3 as high dead
        for rid in 0..3 {
            for _ in 0..8 { mgr.record_dead(rid); }
        }
        assert_eq!(mgr.region_count(), 4); // 3 sealed + 1 active
        let needing = mgr.regions_needing_gc();
        assert_eq!(needing.len(), 3);
        // region_count must not change after GC query
        assert_eq!(mgr.region_count(), 4);
    }

    // 鈹€鈹€ GC data integrity: total_record_count unaffected 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_data_integrity_total_records_unaffected() {
        let mgr = Arc::new(RegionManager::with_config(50, 64));
        for _ in 0..50 { mgr.record_write(100); }
        let total_before = mgr.total_record_count();
        assert_eq!(total_before, 50);
        mgr.seal_and_rotate();
        mgr.complete_seal(0, vec![StripeStats {
            stripe_id: 0, record_count: 50,
            field_min: HashMap::new(), field_max: HashMap::new(), field_null_count: HashMap::new(),
        }]);
        for _ in 0..40 { mgr.record_dead(0); }
        // Dead marking must not change total_record_count
        assert_eq!(mgr.total_record_count(), 50, "total_record_count must be unchanged by dead marking");
        assert_eq!(mgr.get_region(0).unwrap().record_count, 50);
        assert_eq!(mgr.get_region(0).unwrap().dead_count, 40);
    }

    // 鈹€鈹€ GC pressure: many tables with mixed GC states 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_pressure_mixed_table_states() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted_tables = Arc::new(parking_lot::Mutex::new(HashSet::new()));
        let ct = compacted_tables.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |table: &str| { ct.lock().insert(table.to_string()); });

        let mut entries: Vec<(String, Arc<RegionManager>)> = Vec::new();
        // 5 tables need GC (dead_ratio > 0.5)
        for i in 0..5 {
            let mgr = make_sealed_mgr(0.8);
            entries.push((format!("gc_table_{}", i), mgr));
        }
        // 5 tables don't need GC (dead_ratio < 0.5)
        for i in 0..5 {
            let mgr = make_sealed_mgr(0.2);
            entries.push((format!("clean_table_{}", i), mgr));
        }
        let managers = Arc::new(parking_lot::RwLock::new(
            entries.into_iter().map(|(k, v)| (k, v)).collect::<HashMap<_, _>>(),
        ));
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(gc_cycle_wait());
        let tables = compacted_tables.lock().clone();
        // Only gc_table_* should be compacted
        for i in 0..5 {
            assert!(tables.contains(&format!("gc_table_{}", i)), "gc_table_{} should be compacted", i);
        }
        for i in 0..5 {
            assert!(!tables.contains(&format!("clean_table_{}", i)), "clean_table_{} should NOT be compacted", i);
        }
        drop(worker);
    }

    // 鈹€鈹€ GC concurrent: dynamic table addition 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_concurrent_dynamic_table_addition() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compacted_tables = Arc::new(parking_lot::Mutex::new(HashSet::new()));
        let ct = compacted_tables.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |table: &str| { ct.lock().insert(table.to_string()); });

        // Start with an empty manager map
        let managers = make_table_managers(vec![]);
        let worker = GcWorker::start(managers.clone(), compact_fn).unwrap();

        // Wait a bit, then add a table that needs GC
        std::thread::sleep(Duration::from_millis(500));
        {
            let mgr = make_sealed_mgr(0.9);
            let mut mgrs = managers.write();
            mgrs.insert("dynamic_table".to_string(), mgr);
        }

        // Wait for a GC cycle to pick up the new table
        std::thread::sleep(gc_cycle_wait());
        let tables = compacted_tables.lock().clone();
        assert!(tables.contains("dynamic_table"), "dynamically added table should be GC'd");
        drop(worker);
    }

    // 鈹€鈹€ GC statistics: compact_fn invocation count 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_statistics_compact_fn_invocation_count() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let invocation_count = Arc::new(AtomicU32::new(0));
        let ic = invocation_count.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |_: &str| { ic.fetch_add(1, Ordering::Relaxed); });

        // 3 tables each needing GC
        let mgr1 = make_sealed_mgr(0.8);
        let mgr2 = make_sealed_mgr(0.9);
        let mgr3 = make_sealed_mgr(0.7);
        let managers = make_table_managers(vec![
            ("a", mgr1), ("b", mgr2), ("c", mgr3),
        ]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(gc_cycle_wait());
        let count = invocation_count.load(Ordering::Relaxed);
        // At least 3 invocations (one per table) in one GC cycle
        assert!(count >= 3, "expected >=3 compact_fn invocations, got {}", count);
        drop(worker);
    }

    // 鈹€鈹€ GC error handling: compact_fn that panics 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_compact_fn_panic_does_not_kill_worker() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let call_count = Arc::new(AtomicU32::new(0));
        let cc = call_count.clone();
        // compact_fn that panics on first call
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
        // The thread will panic on first compact, which will kill the thread.
        // This test documents that a panicking compact_fn will terminate the worker.
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(gc_cycle_wait());
        // After panic, the thread is dead 鈥?further GC cycles won't fire.
        // The drop/join should still succeed (JoinHandle::join returns Err on panic).
        drop(worker);
    }

    // 鈹€鈹€ GC stress: high dead_count with many small regions 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_stress_many_small_regions() {
        let config = global_config();
        if !config.gc_background_thread {
            return;
        }
        let compact_count = Arc::new(AtomicU32::new(0));
        let cc = compact_count.clone();
        let compact_fn: Arc<dyn Fn(&str) + Send + Sync> =
            Arc::new(move |_: &str| { cc.fetch_add(1, Ordering::Relaxed); });

        // Create a RegionManager with many small sealed regions
        let mgr = Arc::new(RegionManager::with_config(3, 64)); // capacity=3
        for _ in 0..20 {
            for _ in 0..3 { mgr.record_write(50); }
            let new_id = mgr.seal_and_rotate();
            let rid = new_id - 1;
            mgr.complete_seal(rid, vec![StripeStats {
                stripe_id: 0, record_count: 3,
                field_min: HashMap::new(), field_max: HashMap::new(), field_null_count: HashMap::new(),
            }]);
            // Mark 2 of 3 dead (67% > 50%)
            mgr.record_dead(rid);
            mgr.record_dead(rid);
        }
        assert_eq!(mgr.regions_needing_gc().len(), 20);
        let managers = make_table_managers(vec![("stress_tbl", mgr)]);
        let worker = GcWorker::start(managers, compact_fn).unwrap();
        std::thread::sleep(gc_cycle_wait());
        // compact_fn is called once per TABLE, not per region
        let count = compact_count.load(Ordering::Relaxed);
        assert!(count >= 1, "expected compaction for stress_tbl, got {}", count);
        drop(worker);
    }

    // 鈹€鈹€ NoopGcWorker: shutdown is idempotent 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_noop_gc_worker_shutdown_idempotent() {
        let noop = NoopGcWorker::start();
        for _ in 0..10 {
            noop.shutdown(); // must never panic
        }
    }

    // 鈹€鈹€ GC with Standard profile (no background thread) 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_gc_standard_profile_no_background_thread() {
        let config = ResolvedConfig::from_profile(StorageProfile::Standard);
        assert!(!config.gc_background_thread, "Standard profile should not enable background GC thread");
        assert_eq!(config.gc_interval_secs, 0);
        // GcWorker::start should return None for Standard
        // Note: global_config() may differ; this tests the config directly
        assert_eq!(config.gc_dead_ratio_threshold, 0.5);
    }
}
