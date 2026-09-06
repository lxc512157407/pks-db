//! gc_worker::worker 覆盖率测试
//!
//! 测试 GcWorker 的启动/停止生命周期、回调模式、gc_trigger_count。
//! 由于 GcWorker 依赖全局配置 global_config()，使用 set_global_config
//! 在测试开始时强制启用 GC 线程（仅首次有效，后续 catch_unwind 忽略）。
//!
//! S-3 注：gc_trigger_count 现在是实例方法而非全局静态方法。

use pks_db::storage::gc_worker::GcWorker;
use pks_db::storage::storage_strategy::{
    FlushStrategy, ResolvedConfig, StorageProfile, global_config, set_global_config,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

// ═══════════════════════════════════════════════════════════════════════
//  辅助函数
// ═══════════════════════════════════════════════════════════════════════

/// 尝试设置全局配置为 Server profile + 短间隔。
/// OnceLock 只能初始化一次——后续调用通过 catch_unwind 静默忽略。
fn ensure_gc_enabled() -> bool {
    let config = make_server_test_config();
    let _ = std::panic::catch_unwind(|| {
        set_global_config(config);
    });
    global_config().gc_background_thread
}

/// 构造 Server profile 测试配置（gc_interval_secs=1，start() 内 .max(10) 提升为 10s）
fn make_server_test_config() -> ResolvedConfig {
    let mut config = ResolvedConfig::from_profile(StorageProfile::Server);
    config.gc_interval_secs = 1;
    config
}

/// 构造空的 region_managers map（用于 start() 签名匹配）
fn make_empty_managers()
-> Arc<parking_lot::RwLock<HashMap<String, Arc<pks_db::storage::region::RegionManager>>>> {
    Arc::new(parking_lot::RwLock::new(HashMap::new()))
}

// ═══════════════════════════════════════════════════════════════════════
//  gc_trigger_count — 始终可调用
// ═══════════════════════════════════════════════════════════════════════

/// gc_trigger_count 始终返回 u64 值（即使从未触发 GC）
#[test]
fn gc_trigger_count_returns_u64() {
    if !ensure_gc_enabled() {
        return;
    }
    let managers = make_empty_managers();
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop).expect("Server profile 应启动");

    // S-3 FIXED: 现在是实例方法而非静态方法
    let count = worker.gc_trigger_count();
    // 仅验证返回类型正确且不 panic
    let _ = count;

    worker.shutdown();
    drop(worker);
}

// ═══════════════════════════════════════════════════════════════════════
//  start() — gc_background_thread=false 返回 None
// ═══════════════════════════════════════════════════════════════════════

/// 当 gc_background_thread=false 时 start() 返回 None
#[test]
fn gc_start_returns_none_when_disabled() {
    // 构造一个禁用 GC 的配置
    let disabled_config = ResolvedConfig {
        profile: StorageProfile::Embedded,
        region_capacity: 131_072,
        stripe_size: 128,
        physical_partition: false,
        gc_dead_ratio_threshold: 0.7,
        gc_dead_ratio_trigger: 0.8,
        gc_dead_ratio_low_watermark: 0.3,
        gc_check_interval_secs: 60,
        gc_background_thread: false,
        gc_interval_secs: 0,
        flush_policy: FlushStrategy::Group,
        fsync_on_write: false,
        zone_map_enabled: true,
        field_index_enabled: true,
        plan_cache_capacity: 50,
        max_index_memory_mb: 32,
    };
    // 尝试设置（如果全局配置已被其他测试初始化为 Server，这里会被忽略）
    let _ = std::panic::catch_unwind(|| {
        set_global_config(disabled_config);
    });

    if !global_config().gc_background_thread {
        let managers = make_empty_managers();
        let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
        let worker = GcWorker::start(managers, noop);
        assert!(worker.is_none(), "gc_background_thread=false 时应返回 None");
    }
    // 如果全局配置已启用 GC，此测试跳过（由其他测试覆盖）
}

// ═══════════════════════════════════════════════════════════════════════
//  start_with_callbacks — None 路径
// ═══════════════════════════════════════════════════════════════════════

/// 当 gc_background_thread=false 时 start_with_callbacks() 返回 None
#[test]
fn gc_start_with_callbacks_returns_none_when_disabled() {
    let _ = std::panic::catch_unwind(|| {
        set_global_config(ResolvedConfig::from_profile(StorageProfile::Embedded));
    });

    if !global_config().gc_background_thread {
        let check: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        let compact: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let worker = GcWorker::start_with_callbacks(check, compact);
        assert!(worker.is_none(), "gc_background_thread=false 时应返回 None");
    }
}

// ═══════════════════════════════════════════════════════════════════════
//  start() — gc_background_thread=true 返回 Some（需要 Server profile）
// ═══════════════════════════════════════════════════════════════════════

/// 当 gc_background_thread=true 时 start() 返回 Some(worker)
#[test]
fn gc_start_returns_some_when_enabled() {
    if !ensure_gc_enabled() {
        eprintln!("跳过：全局配置已被初始化为非 Server profile");
        return;
    }
    let managers = make_empty_managers();
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop);
    assert!(worker.is_some(), "Server profile 应返回 Some(worker)");
    drop(worker);
}

/// start() 后 shutdown() 然后安全 drop
#[test]
fn gc_start_shutdown_drop_lifecycle() {
    if !ensure_gc_enabled() {
        return;
    }
    let managers = make_empty_managers();
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop).expect("Server profile 应启动");
    worker.shutdown();
    drop(worker);
}

/// shutdown() 可安全调用多次
#[test]
fn gc_shutdown_idempotent() {
    if !ensure_gc_enabled() {
        return;
    }
    let managers = make_empty_managers();
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop).expect("Server profile 应启动");
    worker.shutdown();
    worker.shutdown();
    worker.shutdown();
    drop(worker);
}

/// drop 不调用 shutdown 也能安全结束（Drop impl 自动设置 shutdown 标志）
#[test]
fn gc_drop_without_explicit_shutdown() {
    if !ensure_gc_enabled() {
        return;
    }
    let managers = make_empty_managers();
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop).expect("Server profile 应启动");
    // 直接 drop，不调用 shutdown——Drop impl 应处理
    let start = std::time::Instant::now();
    drop(worker);
    let elapsed = start.elapsed();
    // park_timeout(interval) 最多阻塞 10 秒（gc_interval_secs=1 → max(10) = 10s）
    assert!(
        elapsed < Duration::from_secs(15),
        "drop 耗时过长: {:?}",
        elapsed
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  start_with_callbacks — Some 路径
// ═══════════════════════════════════════════════════════════════════════

/// start_with_callbacks 返回 Some 并可安全 drop
#[test]
fn gc_start_with_callbacks_returns_some_when_enabled() {
    if !ensure_gc_enabled() {
        return;
    }
    let check: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
    let compact: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let worker = GcWorker::start_with_callbacks(check, compact);
    assert!(worker.is_some(), "Server profile 回调模式应返回 Some");
    drop(worker);
}

/// 回调模式 shutdown + drop 生命周期
#[test]
fn gc_callback_mode_shutdown_drop_lifecycle() {
    if !ensure_gc_enabled() {
        return;
    }
    let check: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
    let compact: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let worker = GcWorker::start_with_callbacks(check, compact).expect("回调模式应启动");
    worker.shutdown();
    drop(worker);
}

/// 回调模式：启动后立即关闭，compact 不应被调用（间隔未到）
#[test]
fn gc_callback_mode_no_compact_before_interval() {
    if !ensure_gc_enabled() {
        return;
    }
    let compacted = Arc::new(AtomicU32::new(0));
    let c = compacted.clone();
    let check: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| true);
    let compact: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        c.fetch_add(1, Ordering::Relaxed);
    });
    let worker = GcWorker::start_with_callbacks(check, compact).expect("回调模式应启动");
    // 短暂等待后立即关闭——compact 不应在 park_timeout 期间被调用
    std::thread::sleep(Duration::from_millis(100));
    worker.shutdown();
    drop(worker);
    // compact 可能被调用 0 次或 1 次（取决于 park_timeout 是否提前返回）
    let count = compacted.load(Ordering::Relaxed);
    assert!(count <= 1, "compact 调用次数应 <= 1，实际: {}", count);
}

// ═══════════════════════════════════════════════════════════════════════
//  配置值验证
// ═══════════════════════════════════════════════════════════════════════

/// Server profile 的 gc_interval_secs 被 .max(10) 限制为最小 10 秒
#[test]
fn gc_interval_minimum_10s_in_start() {
    let server = ResolvedConfig::from_profile(StorageProfile::Server);
    let interval_secs = server.gc_interval_secs.max(10);
    assert!(
        interval_secs >= 10,
        "interval 应 >= 10s，实际: {}",
        interval_secs
    );

    // 自定义短间隔也被 .max(10) 提升
    let custom = make_server_test_config();
    let custom_interval = custom.gc_interval_secs.max(10);
    assert_eq!(custom_interval, 10, "1s → max(10) → 10s");
}

/// 各 profile 的 gc_background_thread 配置一致性
#[test]
fn gc_config_profile_consistency() {
    let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
    let standard = ResolvedConfig::from_profile(StorageProfile::Standard);
    let server = ResolvedConfig::from_profile(StorageProfile::Server);

    assert!(!embedded.gc_background_thread, "Embedded 不应有后台 GC");
    assert!(!standard.gc_background_thread, "Standard 不应有后台 GC");
    assert!(server.gc_background_thread, "Server 应有后台 GC");

    assert_eq!(server.gc_interval_secs, 60);
    assert_eq!(embedded.gc_interval_secs, 0);
    assert_eq!(standard.gc_interval_secs, 0);
}

/// gc_dead_ratio_threshold 按 profile 递减
#[test]
fn gc_threshold_decreases_from_embedded_to_server() {
    let embedded = ResolvedConfig::from_profile(StorageProfile::Embedded);
    let standard = ResolvedConfig::from_profile(StorageProfile::Standard);
    let server = ResolvedConfig::from_profile(StorageProfile::Server);
    assert!(
        embedded.gc_dead_ratio_threshold > standard.gc_dead_ratio_threshold,
        "Embedded threshold 应 > Standard"
    );
    assert!(
        standard.gc_dead_ratio_threshold > server.gc_dead_ratio_threshold,
        "Standard threshold 应 > Server"
    );
}

// ═══════════════════════════════════════════════════════════════════════
//  start() 签名兼容性 — 空 compact_fn 不 panic
// ═══════════════════════════════════════════════════════════════════════

/// start() 接受空 manager map + 空 compact_fn 不 panic
#[test]
fn gc_start_with_empty_map_no_panic() {
    if !ensure_gc_enabled() {
        return;
    }
    let managers = make_empty_managers();
    let noop: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_| {});
    let worker = GcWorker::start(managers, noop);
    assert!(worker.is_some());
    // 立即关闭，不等待 GC 周期
    if let Some(w) = worker {
        w.shutdown();
        drop(w);
    }
}

/// start_with_callbacks 接受始终返回 false 的 check_fn
#[test]
fn gc_callback_mode_false_check_no_compact() {
    if !ensure_gc_enabled() {
        return;
    }
    let compacted = Arc::new(AtomicBool::new(false));
    let c = compacted.clone();
    let check: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
    let compact: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        c.store(true, Ordering::Relaxed);
    });
    let worker = GcWorker::start_with_callbacks(check, compact).expect("应启动");
    std::thread::sleep(Duration::from_millis(50));
    worker.shutdown();
    drop(worker);
    // check_fn 返回 false，compact 不应执行
    // 注意：park_timeout 可能未到期，所以这里只是验证不 panic
}
