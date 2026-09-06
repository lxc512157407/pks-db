use crate::region::RegionManager;
use crate::storage_strategy::global_config;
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
    gc_counter: Arc<Mutex<crate::crdt::GCounter>>,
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
        let trigger_ratio = config.gc_dead_ratio_trigger;
        let low_watermark_ratio = config.gc_dead_ratio_low_watermark;
        let check_interval = Duration::from_secs(config.gc_check_interval_secs.max(10));
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_clone = shutdown.clone();

        // S-3 FIXED: 每个 worker 实例独立的 GC counter
        let gc_counter = Arc::new(Mutex::new(crate::crdt::GCounter::new()));
        let gc_counter_clone = gc_counter.clone();

        let thread = std::thread::Builder::new()
            .name("pks-gc-worker".into())
            .spawn(move || {
                Self::run(
                    region_managers,
                    compact_fn,
                    interval,
                    threshold,
                    trigger_ratio,
                    low_watermark_ratio,
                    check_interval,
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

    /// Main loop: dual-clock GC with high-low watermark hysteresis (2026-09-05).
    ///
    /// - 大周期：`interval`（默认 60s），到点必定检查所有 Region
    /// - 快速检查：`check_interval`（默认 60s），仅检查是否达到提前触发线
    /// - 提前触发：`threshold × trigger_ratio`（例如 0.5 × 0.8 = 0.4）就触发
    /// - 低水位滞回：压缩后目标 dead_ratio < `threshold × low_watermark_ratio`
    fn run(
        region_managers: Arc<parking_lot::RwLock<HashMap<String, Arc<RegionManager>>>>,
        compact_fn: Arc<dyn Fn(&str) + Send + Sync>,
        interval: Duration,
        threshold: f64,
        trigger_ratio: f64,
        low_watermark_ratio: f64,
        check_interval: Duration,
        shutdown: Arc<AtomicBool>,
        gc_counter: Arc<Mutex<crate::crdt::GCounter>>,
    ) {
        tracing::info!(
            interval_secs = interval.as_secs(),
            threshold = threshold,
            trigger_ratio = trigger_ratio,
            low_watermark_ratio = low_watermark_ratio,
            check_interval_secs = check_interval.as_secs(),
            "GC worker started (dual-clock mode)"
        );

        // 提前触发线 = threshold × trigger_ratio（例如 0.5 × 0.8 = 0.4）
        let trigger_line = threshold * trigger_ratio.clamp(0.0, 1.0);
        // 低水位目标 = threshold × low_watermark_ratio（例如 0.5 × 0.3 = 0.15）
        let low_watermark = threshold * low_watermark_ratio.clamp(0.0, 1.0);
        let mut last_full_gc = std::time::Instant::now();

        loop {
            // Interruptible sleep
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            // 双时钟取小者：快速检查时钟先醒，判定是否提前触发
            let sleep_for = check_interval.min(interval);
            std::thread::park_timeout(sleep_for);
            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            // 判定是否该 GC：大周期到点，或水位达到提前触发线
            let due_by_interval = last_full_gc.elapsed() >= interval;
            let due_by_watermark = Self::check_watermark_trigger(
                &region_managers,
                trigger_line,
            );

            if !due_by_interval && !due_by_watermark {
                continue;
            }

            // Snapshot the table list (avoid holding lock during compaction)
            let tables: Vec<(String, Vec<u32>)> = {
                let mgrs = region_managers.read();
                mgrs.iter()
                    .filter_map(|(table, mgr)| {
                        let needing_gc = mgr.regions_needing_gc_with_hysteresis(
                            trigger_line,
                            low_watermark,
                        );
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
                tracing::info!(
                    table = %table,
                    regions = ?region_ids,
                    trigger = if due_by_watermark { "watermark" } else { "interval" },
                    "GC triggered (dual-clock)"
                );
                compact_fn(&table);
                // A49: 用 GCounter CRDT 记录 GC 触发次数（按表名作为副本维度）
                // S-3 FIXED: 使用实例 counter 而非全局静态变量
                if let Ok(mut counter) = gc_counter.lock() {
                    counter.increment(&table);
                }
            }

            if due_by_interval {
                last_full_gc = std::time::Instant::now();
            }
        }

        tracing::info!("GC worker stopped");
    }

    /// 快速检查：是否有任何 Region 达到提前触发线（dead_ratio ≥ trigger_line）。
    /// 用于双时钟的快速检查分支，避免每轮都遍历所有 Region。
    fn check_watermark_trigger(
        region_managers: &Arc<parking_lot::RwLock<HashMap<String, Arc<RegionManager>>>>,
        trigger_line: f64,
    ) -> bool {
        let mgrs = region_managers.read();
        for mgr in mgrs.values() {
            if mgr.has_region_above_dead_ratio(trigger_line) {
                return true;
            }
        }
        false
    }

    /// 回调模式启动：适用于 PksEngine 等单 RegionManager 架构。
    ///
    /// 不依赖具体的 RegionManager 类型，通过回调函数实现检查与压缩。
    /// - `check_fn`: 返回 true 表示需要 GC
    /// - `compact_fn`: 执行压缩
    ///
    /// 审计 AUDIT-2026-08-10-BATCH4-1.5：start_with_callbacks 模式设计
    ///
    /// - 状态：⚠️ 已确认（设计约束，非阻塞）
    /// - 原因：回调模式不依赖 RegionManager，check_fn/compact_fn 由外部注入。
    ///   gc_counter 按表名聚合，回调模式下表名固定为 "callback"，无法区分具体表。
    ///   这是为单 RegionManager 架构（如 PksEngine）提供的简化模式。
    /// - 修复方向：当前产品仅用于 Embedded 单表场景，不构成问题；
    ///   若需多表精确统计，应切换到 RegionManager 模式。
    pub fn start_with_callbacks(
        check_fn: Arc<dyn Fn() -> bool + Send + Sync>,
        compact_fn: Arc<dyn Fn() + Send + Sync>,
    ) -> Option<Self> {
        let config = global_config();
        if !config.gc_background_thread {
            return None;
        }

        let interval = Duration::from_secs(config.gc_interval_secs.max(10));
        let check_interval = Duration::from_secs(config.gc_check_interval_secs.max(10));
        let trigger_ratio = config.gc_dead_ratio_trigger;
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_clone = shutdown.clone();

        // S-3 FIXED: 每个 worker 实例独立的 GC counter
        let gc_counter = Arc::new(Mutex::new(crate::crdt::GCounter::new()));
        let gc_counter_clone = gc_counter.clone();

        let thread = std::thread::Builder::new()
            .name("pks-gc-worker".into())
            .spawn(move || {
                Self::run_callbacks(
                    check_fn,
                    compact_fn,
                    interval,
                    check_interval,
                    trigger_ratio,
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

    /// 回调模式主循环（2026-09-05 v11：双时钟）。
    ///
    /// 与 RegionManager 模式同思想：小周期 `check_interval` 醒来问 check_fn，
    /// 大周期 `interval` 到点强制 GC；check_fn 内部已封装水位/触发线判定。
    fn run_callbacks(
        check_fn: Arc<dyn Fn() -> bool + Send + Sync>,
        compact_fn: Arc<dyn Fn() + Send + Sync>,
        interval: Duration,
        check_interval: Duration,
        _trigger_ratio: f64,
        shutdown: Arc<AtomicBool>,
        gc_counter: Arc<Mutex<crate::crdt::GCounter>>,
    ) {
        tracing::info!(
            interval_secs = interval.as_secs(),
            check_interval_secs = check_interval.as_secs(),
            "GC worker (callback mode, dual-clock) started"
        );

        let mut last_full_gc = std::time::Instant::now();
        let sleep_for = check_interval.min(interval);

        loop {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            std::thread::park_timeout(sleep_for);
            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            let due_by_interval = last_full_gc.elapsed() >= interval;
            let due_by_watermark = check_fn();

            if due_by_interval || due_by_watermark {
                tracing::info!(
                    trigger = if due_by_watermark { "watermark" } else { "interval" },
                    "GC triggered (callback mode, dual-clock)"
                );
                compact_fn();
                if let Ok(mut counter) = gc_counter.lock() {
                    counter.increment("callback");
                }
                last_full_gc = std::time::Instant::now();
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

/// 审计 AUDIT-2026-08-10-BATCH4-3.4：Drop::drop 中 join 可能阻塞
/// 状态：⚠️ 已确认（标准模式，非阻塞）
/// 原因：shutdown 设置标志并 unpark 后，drop 中 join 等待线程退出。
///       若线程在 park_timeout 睡眠，最多等待 interval 时长（默认 >= 10s）。
///       这是 std::thread 标准退出模式，非设计缺陷。
/// 修复方向：如需异步退出，可改用 tokio::task 或增加 shutdown 等待超时。
impl Drop for GcWorker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}
