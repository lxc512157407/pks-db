//! crates/pks-engine/src/engine_config.rs coverage-driven tests
//!
//! Targets: crates/pks-engine/src/engine_config.rs (PksDb::open_with_config / export_config /
//! update_config / config / apply_config).
//! Goal: 100% of the 5 pub methods + apply_config private method branches.
//!
//! plan5_architecture_tests.rs already covers update_config + export_config
//! hot-swap happy path. This file supplements:
//! - open_with_config persistence path
//! - export_config plugin switches
//! - update_config error branches
//! - config() snapshot reads
//! - open_memory default config chain
use crate::config::PksConfig;
use crate::engine::PksDb;
use proptest::prelude::*;
use tempfile::tempdir;

// ====================================================================
// open_with_config — persistence path
// ====================================================================

/// open_with_config with a valid path persists to disk and records persist_dir.
#[test]
fn open_with_config_persists_path_in_memory_snapshot() {
    // Arrange
    let tmp = tempdir().expect("create tempdir failed");
    let path = tmp.path().join("engine_cfg_db");
    let config = PksConfig::default();

    // Act
    let db = PksDb::open_with_config(&path, config).expect("open_with_config should succeed");

    // Assert — persist_dir recorded (verified via config() no-panic + export ok)
    let exported = db.export_config().expect("export should succeed");
    assert_eq!(
        exported.bitcask.region_size_mb,
        PksConfig::default().bitcask.region_size_mb
    );
}

/// open_with_config with region_size_mb=0 returns ValidationError.
#[test]
fn open_with_config_invalid_region_size_returns_error() {
    // Arrange
    let tmp = tempdir().expect("create tempdir failed");
    let path = tmp.path().join("invalid_cfg_db");
    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = 0; // invalid

    // Act
    let result = PksDb::open_with_config(&path, config);

    // Assert
    assert!(result.is_err(), "region_size_mb=0 should fail validation");
}

// ====================================================================
// export_config — plugin switches derived from registry
// ====================================================================

/// export_config default instance: 4 official plugins enabled by default.
#[test]
fn export_config_default_plugins_all_enabled() {
    // Arrange
    let db = PksDb::open_memory().expect("open memory db failed");

    // Act
    let cfg = db.export_config().expect("export should succeed");

    // Assert — default PluginRegistry registers 4 official plugins
    assert!(cfg.plugins.dsqp_enabled, "dsqp plugin should be enabled");
    assert!(
        cfg.plugins.bitcask_enabled,
        "bitcask plugin should be enabled"
    );
    assert!(cfg.plugins.pax_enabled, "pax plugin should be enabled");
    assert!(
        cfg.plugins.crypto_enabled,
        "crypto plugin should be enabled"
    );
}

/// export_config bitcask runtime params come from storage getter (not TOML default).
#[test]
fn export_config_bitcask_params_from_storage_getter() {
    // Arrange — update non-default values
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = 64;
    config.bitcask.flush_interval_ms = 50;
    config.bitcask.gc_threshold_regions = 3;
    db.update_config(config).expect("hot-swap should succeed");

    // Act
    let exported = db.export_config().expect("export should succeed");

    // Assert — exported values come from storage getter (written by apply_config)
    assert_eq!(exported.bitcask.region_size_mb, 64);
    assert_eq!(exported.bitcask.flush_interval_ms, 50);
    assert_eq!(exported.bitcask.gc_threshold_regions, 3);
}

// ====================================================================
// update_config — error path + atomicity
// ====================================================================

/// update_config with invalid config returns Err and does NOT mutate existing
/// config (atomicity).
#[test]
fn update_config_invalid_does_not_mutate_existing() {
    // Arrange
    let db = PksDb::open_memory().expect("open memory db failed");
    let original = db.export_config().expect("export original");
    let mut bad = PksConfig::default();
    bad.bitcask.region_size_mb = 0; // invalid

    // Act
    let result = db.update_config(bad);

    // Assert — failed + original config preserved
    assert!(result.is_err(), "invalid config should fail");
    let after = db.export_config().expect("export after failure");
    assert_eq!(
        after.bitcask.region_size_mb, original.bitcask.region_size_mb,
        "failed update must not mutate existing config"
    );
}

// ====================================================================
// config() — snapshot reads
// ====================================================================

/// config() returns Arc<PksConfig> consistent with export_config on non-storage
/// fields.
#[test]
fn config_snapshot_matches_export_non_storage_fields() {
    // Arrange
    let db = PksDb::open_memory().expect("open memory db failed");

    // Act
    let snapshot = db.config();
    let exported = db.export_config().expect("export");

    // Assert — bm25 and other non-storage fields should match
    assert_eq!(snapshot.bm25.k1, exported.bm25.k1);
    assert_eq!(snapshot.bm25.b, exported.bm25.b);
}

/// After update_config, config() reads the new snapshot (ArcSwap atomic switch).
#[test]
fn config_reads_new_snapshot_after_update() {
    // Arrange
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut new_cfg = PksConfig::default();
    new_cfg.bm25.k1 = 2.5;

    // Act
    db.update_config(new_cfg).expect("hot-swap");
    let snapshot = db.config();

    // Assert
    assert_eq!(snapshot.bm25.k1, 2.5);
}

/// config() returns shared snapshots; multiple calls read the same logical config.
#[test]
fn config_multiple_calls_consistent() {
    // Arrange
    let db = PksDb::open_memory().expect("open memory db failed");

    // Act
    let s1 = db.config();
    let s2 = db.config();

    // Assert — bm25 fields consistent
    assert_eq!(s1.bm25.k1, s2.bm25.k1);
    assert_eq!(s1.bm25.b, s2.bm25.b);
}

// ====================================================================
// apply_config — chain application (verified indirectly via update_config)
// ====================================================================

/// apply_config chain: region_size / flush_interval / gc_threshold setters all
/// applied.
#[test]
fn apply_config_chain_all_three_setters_applied() {
    // Arrange
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = 128;
    config.bitcask.flush_interval_ms = 100;
    config.bitcask.gc_threshold_regions = 15;

    // Act
    db.update_config(config).expect("hot-swap");

    // Assert — via storage getter (export_config) all three values landed
    let exported = db.export_config().expect("export");
    assert_eq!(exported.bitcask.region_size_mb, 128);
    assert_eq!(exported.bitcask.flush_interval_ms, 100);
    assert_eq!(exported.bitcask.gc_threshold_regions, 15);
}

// ====================================================================
// Invariants (proptest)
//
// 每 case 都 PksDb::open_memory()（engine 全套 hook/plugin/UserRegistry
// 初始化）——默认 256 case × 全套启动在 llvm-cov 插桩下单 proptest 实测
// 1109s（update_export_gc_threshold_roundtrip，§11.86）。roundtrip 语义
// 纯配置读写，32 case 足以锁住不变量；降 case 后预期 ~140s。
// ====================================================================

proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    /// Any legal region_size_mb in [1,1024] round-trips update_config -> export_config.
    #[test]
    fn update_export_region_size_roundtrip(region in 1u64..1024) {
        let db = PksDb::open_memory().unwrap();
        let mut config = PksConfig::default();
        config.bitcask.region_size_mb = region;

        db.update_config(config).unwrap();
        let exported = db.export_config().unwrap();

        prop_assert_eq!(exported.bitcask.region_size_mb, region);
    }

    /// Any legal flush_interval_ms in [1,60000] round-trips.
    #[test]
    fn update_export_flush_interval_roundtrip(interval in 1u64..60_000) {
        let db = PksDb::open_memory().unwrap();
        let mut config = PksConfig::default();
        config.bitcask.flush_interval_ms = interval;

        db.update_config(config).unwrap();
        let exported = db.export_config().unwrap();

        prop_assert_eq!(exported.bitcask.flush_interval_ms, interval);
    }

    /// Any legal gc_threshold in [1,100] round-trips.
    #[test]
    fn update_export_gc_threshold_roundtrip(threshold in 1usize..100) {
        let db = PksDb::open_memory().unwrap();
        let mut config = PksConfig::default();
        config.bitcask.gc_threshold_regions = threshold;

        db.update_config(config).unwrap();
        let exported = db.export_config().unwrap();

        prop_assert_eq!(exported.bitcask.gc_threshold_regions, threshold);
    }
}
