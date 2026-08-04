use crate::storage::region::RegionManager;
use crate::storage::storage_strategy::global_config;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Background GC worker handle. Dropping this stops the worker.
pub struct GcWorker {
    shutdown: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    // S-3 FIXED: instance-ized GC counter — 支持多实例隔离
    gc_counter: Arc<Mutex<crate::storage::crdt::GCounter>>,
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

        // S-3 FIXED: 每个 worker 实例独立的 GC counter
        let gc_counter = Arc::new(Mutex::new(crate::storage::crdt::GCounter::new()));
        let gc_counter_clone = gc_counter.clone();

        let thread = std::thread::Builder::new()
            .name("pks-gc-worker".into())
            .spawn(move || {
                Self::run(
                    region_managers,
                    compact_fn,
                    interval,
                    threshold,
                    shutdown_clone,
                    gc_counter_clone,
                );
            })
            .ok()?;

        Some(Self {
            shutdown,
            thread: Some(thread),
            gc_counter,
        })
    }

    /// Main loop: sleep, check, compact, repeat.
    fn run(
        region_managers: Arc<parking_lot::RwLock<HashMap<String, Arc<RegionManager>>>>,
        compact_fn: Arc<dyn Fn(&str) + Send + Sync>,
        interval: Duration,
        threshold: f64,
        shutdown: Arc<AtomicBool>,
        gc_counter: Arc<Mutex<crate::storage::crdt::GCounter>>,
    ) {
        tracing::info!(
            interval_secs = interval.as_secs(),
            threshold = threshold,
            "GC worker started"
        );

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
                // A49: 用 GCounter CRDT 记录 GC 触发次数（按表名作为副本维度）
                // S-3 FIXED: 使用实例 counter 而非全局静态变量
                if let Ok(mut counter) = gc_counter.lock() {
                    counter.increment(&table);
                }
            }
        }

        tracing::info!("GC worker stopped");
    }

    /// 回调模式启动：适用于 PksEngine 等单 RegionManager 架构。
    ///
    /// 不依赖具体的 RegionManager 类型，通过回调函数实现检查与压缩。
    /// - `check_fn`: 返回 true 表示需要 GC
    /// - `compact_fn`: 执行压缩
    pub fn start_with_callbacks(
        check_fn: Arc<dyn Fn() -> bool + Send + Sync>,
        compact_fn: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Self> {
        let config = global_config();
        if !config.gc_background_thread {
            return None;
        }

        let interval = Duration::from_secs(config.gc_interval_secs.max(10));
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_clone = shutdown.clone();

        // S-3 FIXED: 每个 worker 实例独立的 GC counter
        let gc_counter = Arc::new(Mutex::new(crate::storage::crdt::GCounter::new()));
        let gc_counter_clone = gc_counter.clone();

        let thread = std::thread::Builder::new()
            .name("pks-gc-worker".into())
            .spawn(move || {
                Self::run_callbacks(
                    check_fn,
                    compact_fn,
                    interval,
                    shutdown_clone,
                    gc_counter_clone,
                );
            })
            .ok()?;

        Some(Self {
            shutdown,
            thread: Some(thread),
            gc_counter,
        })
    }

    /// 回调模式主循环
    fn run_callbacks(
        check_fn: Arc<dyn Fn() -> bool + Send + Sync>,
        compact_fn: Arc<dyn Fn() + Send + Sync>,
        interval: Duration,
        shutdown: Arc<AtomicBool>,
        gc_counter: Arc<Mutex<crate::storage::crdt::GCounter>>,
    ) {
        tracing::info!(
            interval_secs = interval.as_secs(),
            "GC worker (callback mode) started"
        );

        loop {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            std::thread::park_timeout(interval);
            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            if check_fn() {
                tracing::info!("GC triggered (callback mode)");
                compact_fn();
                // A49: 用 GCounter CRDT 记录 GC 触发次数（回调模式）
                // S-3 FIXED: 使用实例 counter 而非全局静态变量
                if let Ok(mut counter) = gc_counter.lock() {
                    counter.increment("callback");
                }
            }
        }

        tracing::info!("GC worker (callback mode) stopped");
    }

    /// Signal the worker to stop (non-blocking).
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = &self.thread {
            handle.thread().unpark();
        }
    }

    /// A49: 获取 GC 触发总次数（GCounter CRDT 聚合值，可跨副本合并）
    /// S-3 FIXED: 实例方法而非全局静态方法
    pub fn gc_trigger_count(&self) -> u64 {
        match self.gc_counter.lock() {
            Ok(counter) => counter.value(),
            Err(_) => 0,
        }
    }
}

impl Drop for GcWorker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}
