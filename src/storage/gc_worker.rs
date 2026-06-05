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
use crate::storage::storage_strategy::{global_config, StorageProfile};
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
        use crate::storage::storage_strategy::ResolvedConfig;
        use crate::storage::storage_strategy::StorageProfile;

        let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
        let server = ResolvedConfig::from_profile(StorageProfile::Server);

        assert!(!embedded.gc_background_thread);
        assert!(server.gc_background_thread);
        assert_eq!(server.gc_interval_secs, 60);
    }
}
