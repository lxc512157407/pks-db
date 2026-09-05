//! crates/pks-engine/src/config_holder.rs 覆盖率驱动测试
//!
//! 测试目标：ConfigHolder 无锁配置快照容器
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言
//! 注意：PksConfig 没有 Clone/PartialEq，通过字段访问比较

use crate::config::PksConfig;
use crate::engine::ConfigHolder;
use std::sync::Arc;
use std::thread;

/// 辅助：构造一个仅改 region_size_mb 的 PksConfig
fn config_with_region(region_size_mb: u64) -> PksConfig {
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = region_size_mb;
    cfg
}

// ========================================================================
// ConfigHolder 构造 + load 测试
// ========================================================================

/// new() 创建后 load 返回初始配置（字段级别验证）
#[test]
fn config_holder_new_load_returns_initial_config() {
    // Arrange
    let config = config_with_region(128);

    // Act
    let holder = ConfigHolder::new(config);

    // Assert
    let loaded = holder.load();
    assert_eq!(
        loaded.bitcask.region_size_mb, 128u64,
        "load 应返回初始配置的 region_size_mb=128"
    );
}

/// new() 后 load 返回独立引用，两次 load 的 Arc 引用计数一致
#[test]
fn config_holder_load_returns_arc_clone() {
    // Arrange
    let holder = ConfigHolder::new(PksConfig::default());

    // Act
    let arc1 = holder.load();
    let arc2 = holder.load();

    // Assert — 同一快照 load 可能返回相同 Arc
    assert_eq!(
        Arc::strong_count(&arc1),
        Arc::strong_count(&arc2),
        "同一快照引用计数应一致"
    );
}

// ========================================================================
// store + 原子替换 测试
// ========================================================================

/// store 后 load 返回新配置
#[test]
fn config_holder_store_replaces_config() {
    // Arrange
    let holder = ConfigHolder::new(PksConfig::default());

    // Act
    holder.store(config_with_region(256));

    // Assert
    let loaded = holder.load();
    assert_eq!(
        loaded.bitcask.region_size_mb, 256u64,
        "store 后 load 应返回新配置 256"
    );
}

/// store 多次后 load 返回最新配置
#[test]
fn config_holder_multiple_stores_keep_latest() {
    // Arrange
    let holder = ConfigHolder::new(PksConfig::default());

    for region_size in [32u64, 64, 128, 256] {
        // Act
        holder.store(config_with_region(region_size));
        let loaded = holder.load();

        // Assert
        assert_eq!(
            loaded.bitcask.region_size_mb, region_size,
            "store({}) 后 load 应返回 {}",
            region_size, region_size
        );
    }
}

/// store 后旧 Arc 仍保留旧值（ArcSwap 关键语义：不使旧快照失效）
#[test]
fn config_holder_old_arc_unchanged_after_store() {
    // Arrange
    let holder = ConfigHolder::new(config_with_region(111u64));

    // Act — 先获取旧快照
    let old_arc = holder.load();

    // 然后 store 新配置
    holder.store(config_with_region(999u64));

    // Assert
    assert_eq!(
        old_arc.bitcask.region_size_mb, 111u64,
        "旧 Arc 快照应保持原值 111"
    );
    assert_eq!(
        holder.load().bitcask.region_size_mb,
        999u64,
        "新 load 应返回 999"
    );
}

/// store: ArcSwap 原子替换不 panic
#[test]
fn config_holder_store_never_panics() {
    // Arrange
    let holder = ConfigHolder::default();

    // Act & Assert — 多次 store 不 panic
    for i in 0..20u64 {
        holder.store(config_with_region(i));
    }
}

// ========================================================================
// Default 测试
// ========================================================================

/// Default 构造后 load 返回 PksConfig::default() 的各字段
#[test]
fn config_holder_default_produces_default_config() {
    // Arrange & Act
    let holder = ConfigHolder::default();

    // Assert — 使用 load 的 Arc 进行字段比较
    let loaded = holder.load();
    let default = PksConfig::default();
    assert_eq!(
        loaded.bitcask.region_size_mb, default.bitcask.region_size_mb,
        "ConfigHolder::default() 的 region_size_mb 应等于 PksConfig::default()"
    );
    assert_eq!(loaded.version, default.version, "version 字段应一致");
}

/// Default 构造等价于 new(PksConfig::default())
#[test]
fn config_holder_default_equals_new_default() {
    // Arrange
    let h1 = ConfigHolder::default();
    let h2 = ConfigHolder::new(PksConfig::default());

    // Assert — 通过 load 比较关键字段
    assert_eq!(
        h1.load().bitcask.region_size_mb,
        h2.load().bitcask.region_size_mb,
        "default() 和 new(PksConfig::default()) 的 region_size_mb 应一致"
    );
}

// ========================================================================
// 并发安全性 测试
// ========================================================================

/// 多线程并发 load 不 panic
#[test]
fn config_holder_concurrent_loads_no_panic() {
    // Arrange
    let holder = Arc::new(ConfigHolder::default());
    let mut handles = vec![];

    // Act — 启动 4 个线程并发 load
    for _ in 0..4 {
        let h = Arc::clone(&holder);
        handles.push(thread::spawn(move || {
            for _ in 0..50 {
                let _config = h.load();
            }
        }));
    }

    // Assert — 所有线程正常结束
    for handle in handles {
        handle.join().expect("线程 panic");
    }
}

/// 多线程并发 store+load 不 panic
#[test]
fn config_holder_concurrent_store_load_no_panic() {
    // Arrange
    let holder = Arc::new(ConfigHolder::default());
    let mut handles = vec![];

    // Act — 4 writer 线程并发 store
    for t in 0..4u64 {
        let h = Arc::clone(&holder);
        handles.push(thread::spawn(move || {
            for i in 0..50u64 {
                let mut config = PksConfig::default();
                config.bitcask.region_size_mb = (t * 100 + i) % 500;
                h.store(config);
            }
        }));
    }

    // 4 reader 线程并发 load
    for _ in 0..4 {
        let h = Arc::clone(&holder);
        handles.push(thread::spawn(move || {
            for _ in 0..50 {
                let _config = h.load();
            }
        }));
    }

    // Assert
    for handle in handles {
        handle.join().expect("线程 panic");
    }
    // store 后最终 load 可读到值
    let final_config = holder.load();
    assert!(
        final_config.bitcask.region_size_mb < 500u64,
        "并发 store 后 load 应返回有效值"
    );
}
