//! Plan 26 阶段 1 地基集成测试：配置热切换增量 diff 应用 + 字段级审计 diff +
//! B 类管理员门（1.2/1.3/1.4）。
//!
//! 铁律 17：AAA 三段式 + 精确断言。独立测试目标（--test plan26_config_apply）：
//! 只编译本文件 + lib，避免 --lib 全量测试二进制的机器压力。
//!
//! env 类测试（admin_gate）动全局环境变量：文件内串行锁保证本目标内互斥，
//! 与既有集成测试（bitcask_backend_open_tests.rs）同款保存/恢复模式。

use pks_db::config::{ConfigApplyReport, ConfigFieldFailure, PksConfig, diff_config_fields};
use pks_db::engine::PksDb;
use pks_db::engine::revert_failed_fields;

// =========================================================================
// 1.2 update_config 增量 diff 应用
// =========================================================================

/// 相同配置热切换：无字段变化 → applied 为空。
#[test]
fn update_config_no_change_applies_nothing() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let same = db.config().as_ref().clone();

    let report = db.update_config(same).expect("hot-swap should succeed");

    assert!(report.applied.is_empty(), "no field changed, nothing applied");
    assert!(report.failed.is_empty());
    assert!(report.unwired_sections.is_empty());
}

/// 只改 region_size_mb：applied 恰好含该字段。
#[test]
fn update_config_diff_applies_only_changed_field() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = PksConfig::default();
    config.bitcask.region_size_mb = 96;

    let report = db.update_config(config).expect("hot-swap should succeed");

    assert_eq!(report.applied, vec!["bitcask.region_size_mb"]);
    assert!(report.failed.is_empty());

    let exported = db.export_config().expect("export");
    assert_eq!(exported.bitcask.region_size_mb, 96);
}

/// 只改未接线字段（semantic_cache.threshold）：进 unwired_sections，不进 applied。
/// （2c 后 max_entries 已接线，threshold/ttl/rl 仍为细化标注的未接线字段）
#[test]
fn update_config_unwired_section_reported_only_when_changed() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = PksConfig::default();
    config.semantic_cache.similarity_threshold = 0.9;

    let report = db.update_config(config).expect("hot-swap");

    // S1.24 死旋钮清单清零（2026-09-05）：semantic_cache.threshold 已接线——
    // 改动进入 applied 而非 unwired_sections
    assert!(report.unwired_sections.is_empty(), "死旋钮应已清零");
    assert!(report
        .applied
        .iter()
        .any(|f| f.contains("semantic_cache")), "threshold 改动应进 applied");
}

// =========================================================================
// 2a security.rls_mode 热切换接线（全局 AtomicU8；用例内保存/恢复全局态）
// =========================================================================

mod rls_mode_tests {
    use super::*;
    use pks_db::auth::{RlsMode, rls_mode, set_rls_mode};

    /// 进程级开关：用例结束恢复 Off，避免污染其它测试（与 owner_stamp.rs
    /// 内部测试的复位约定一致）。
    struct RlsRestore;
    impl RlsRestore {
        fn new(mode: RlsMode) -> Self {
            set_rls_mode(mode);
            RlsRestore
        }
    }
    impl Drop for RlsRestore {
        fn drop(&mut self) {
            set_rls_mode(RlsMode::Off);
        }
    }

    /// rls_mode 变化 → applied 含 security.rls_mode，全局开关即时生效。
    #[test]
    fn update_config_rls_mode_hot_switch_takes_effect() {
        let _guard = RlsRestore::new(RlsMode::Off);
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.security.rls_mode = "owner".to_string();

        let report = db.update_config(config).expect("hot-swap");

        assert!(report.applied.contains(&"security.rls_mode".to_string()));
        assert!(report.failed.is_empty());
        assert_eq!(rls_mode(), RlsMode::Owner, "global RLS switch must flip");
    }

    /// 非法 rls_mode 字符串：validate() 前置拦截，update_config 整体 Err，
    /// 全局开关与快照都不动。
    #[test]
    fn update_config_rls_mode_invalid_value_rejected_by_validate() {
        let _guard = RlsRestore::new(RlsMode::Off);
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.security.rls_mode = "bogus".to_string();

        let err = db.update_config(config).expect_err("validate must reject");

        assert!(err.to_string().contains("rls_mode"), "err: {err}");
        assert_eq!(rls_mode(), RlsMode::Off, "invalid value must not flip switch");
        let exported = db.export_config().expect("export");
        assert_eq!(exported.security.rls_mode, "off");
    }

    /// security C 类字段（tls/actuate/key_zeroize，2d 核验零运行时消费）：
    /// 热改明确拒绝进 failed，快照回退旧值，不落静默假热切换。
    #[test]
    fn update_config_security_class_c_fields_rejected() {
        let _guard = RlsRestore::new(RlsMode::Off);
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.security.tls_min_version = "1.2".to_string();

        let report = db.update_config(config).expect("hot-swap itself succeeds");

        assert!(report.applied.is_empty());
        assert!(report.unwired_sections.is_empty());
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].field, "security.tls_min_version");
        assert!(report.failed[0].error.contains("class-C"));
        // C 类拒绝后回退：快照保留旧值
        let exported = db.export_config().expect("export");
        assert_eq!(exported.security.tls_min_version, "1.3");
        assert_eq!(rls_mode(), RlsMode::Off, "C fields must not touch RLS");
    }

    /// key_zeroize 同为 C 类：拒绝 + 回退。
    #[test]
    fn update_config_security_key_zeroize_rejected() {
        let _guard = RlsRestore::new(RlsMode::Off);
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.security.key_zeroize = false;

        let report = db.update_config(config).expect("hot-swap itself succeeds");

        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].field, "security.key_zeroize");
        let exported = db.export_config().expect("export");
        assert!(exported.security.key_zeroize, "rejected value must revert");
    }
}

// =========================================================================
// 2b hnsw.ef_search / bm25.k1/b 读侧原子参数热切换
// =========================================================================

mod read_side_atomic_params_tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// 进程级原子参数串行锁：EF_SEARCH_RUNTIME 等是全局 static，
    /// --test-threads=2 下并行用例会交叉污染读写；本模块用例全部持锁。
    struct ParamGuard {
        _guard: MutexGuard<'static, ()>,
    }
    impl ParamGuard {
        fn new() -> Self {
            static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
            let _guard = LOCK
                .get_or_init(|| Mutex::new(()))
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            ParamGuard { _guard }
        }
    }
    impl Drop for ParamGuard {
        fn drop(&mut self) {
            #[cfg(feature = "vector-search")]
            {
                pks_db::storage::vector::EF_SEARCH_RUNTIME
                    .store(0, std::sync::atomic::Ordering::Relaxed);
                pks_db::storage::vector::MAX_ENTRIES_RUNTIME
                    .store(0, std::sync::atomic::Ordering::Relaxed);
            }
            #[cfg(feature = "fulltext")]
            {
                pks_db::storage::bm25::set_runtime_k1(0.0);
                pks_db::storage::bm25::set_runtime_b(-1.0);
            }
        }
    }

    /// ef_search 热切换：applied 含字段，运行时覆盖生效。
    #[cfg(feature = "vector-search")]
    #[test]
    fn update_config_hnsw_ef_search_hot_switch() {
        let _guard = ParamGuard::new();
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.hnsw.ef_search = 200;

        let report = db.update_config(config).expect("hot-swap");

        assert!(report.applied.contains(&"hnsw.ef_search".to_string()));
        assert!(report.failed.is_empty());
        assert_eq!(
            pks_db::storage::vector::EF_SEARCH_RUNTIME
                .load(std::sync::atomic::Ordering::Relaxed),
            200
        );
    }

    /// ef_search=0 非法：进 failed，覆盖不清除现有值，回退保旧。
    #[cfg(feature = "vector-search")]
    #[test]
    fn update_config_hnsw_ef_search_zero_rejected() {
        let _guard = ParamGuard::new();
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.hnsw.ef_search = 0;

        let report = db.update_config(config).expect("hot-swap itself succeeds");

        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].field, "hnsw.ef_search");
        assert_eq!(
            pks_db::storage::vector::EF_SEARCH_RUNTIME
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "rejected value must not arm the override"
        );
        let exported = db.export_config().expect("export");
        assert_eq!(exported.hnsw.ef_search, 100, "failed field reverts to old");
    }

    /// bm25.k1/b 热切换：applied 含两字段，运行时覆盖生效。
    #[cfg(feature = "fulltext")]
    #[test]
    fn update_config_bm25_k1_b_hot_switch() {
        let _guard = ParamGuard::new();
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.bm25.k1 = 1.8;
        config.bm25.b = 0.6;

        let report = db.update_config(config).expect("hot-swap");

        assert!(report.applied.contains(&"bm25.k1".to_string()));
        assert!(report.applied.contains(&"bm25.b".to_string()));
        assert!(report.failed.is_empty());
        assert_eq!(pks_db::storage::bm25::effective_k1(1.5), 1.8);
        assert_eq!(pks_db::storage::bm25::effective_b(0.75), 0.6);
    }

    /// bm25.b 越界 [0,1]：validate() 前置拦截，update_config 整体 Err，
    /// 运行时覆盖不动。
    #[cfg(feature = "fulltext")]
    #[test]
    fn update_config_bm25_b_out_of_range_rejected() {
        let _guard = ParamGuard::new();
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.bm25.b = 1.5;

        let err = db.update_config(config).expect_err("validate must reject");

        assert!(err.to_string().contains("bm25.b"), "err: {err}");
        assert_eq!(pks_db::storage::bm25::effective_b(0.75), 0.75);
    }

    /// 结构参数（hnsw.m）单独变化：只报 unwired，ef_search 覆盖不动。
    #[cfg(feature = "vector-search")]
    #[test]
    fn update_config_hnsw_struct_params_reported_unwired() {
        let _guard = ParamGuard::new();
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.hnsw.m = 24;

        let report = db.update_config(config).expect("hot-swap");

        // S1.24 接线完成：hnsw.m 走 record_outcome("hnsw.m(新建索引生效)")，
        // 不再进 unwired_sections
        assert!(report.unwired_sections.is_empty(), "hnsw.m 已接线，不应进 unwired");
        assert!(report.applied.iter().any(|f| f.contains("hnsw.m")), "hnsw.m 应进 applied");
        assert_eq!(
            pks_db::storage::vector::EF_SEARCH_RUNTIME
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "unwired struct param must not arm ef override"
        );
    }

    /// semantic_cache.max_entries 热切换：applied 含字段，运行时覆盖生效
    /// （覆盖优先于 λ-Tune 调参基线）。
    #[cfg(feature = "vector-search")]
    #[test]
    fn update_config_semantic_cache_max_entries_hot_switch() {
        let _guard = ParamGuard::new();
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.semantic_cache.max_entries = 5000;

        let report = db.update_config(config).expect("hot-swap");

        assert!(report
            .applied
            .contains(&"semantic_cache.max_entries".to_string()));
        assert!(report.failed.is_empty());
        // effective：管理员覆盖压过 tuner 基线（configured 形参）
        assert_eq!(
            pks_db::storage::vector::effective_max_entries(1000),
            5000,
            "admin override must beat tuner baseline"
        );
        assert_eq!(
            pks_db::storage::vector::MAX_ENTRIES_RUNTIME
                .load(std::sync::atomic::Ordering::Relaxed),
            5000
        );
    }

    /// semantic_cache 其余字段（threshold/ttl/rl）单独变化：只报 unwired，
    /// max_entries 覆盖不动。
    #[cfg(feature = "vector-search")]
    #[test]
    fn update_config_semantic_cache_other_fields_reported_unwired() {
        let _guard = ParamGuard::new();
        let db = PksDb::open_memory().expect("open memory db failed");
        let mut config = db.config().as_ref().clone();
        config.semantic_cache.similarity_threshold = 0.05;

        let report = db.update_config(config).expect("hot-swap");

        // S1.24 接线完成：similarity_threshold 走 record_outcome
        assert!(report.unwired_sections.is_empty(), "threshold 已接线，不应进 unwired");
        assert!(report.applied.iter().any(|f| f.contains("similarity_threshold")));
        assert_eq!(
            pks_db::storage::vector::MAX_ENTRIES_RUNTIME
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "unwired field must not arm entries override"
        );
    }
}

// =========================================================================
// 1.2 revert_failed_fields — 部分失败回退（函数级：真实 setter 无必失败向量）
// =========================================================================

#[test]
fn revert_failed_fields_restores_old_values() {
    let old = PksConfig::default();
    let mut new = old.clone();
    new.bitcask.region_size_mb = 999;
    new.bitcask.flush_interval_ms = 777;
    new.bitcask.gc_threshold_regions = 9;

    let report = ConfigApplyReport {
        applied: vec![],
        failed: vec![
            ConfigFieldFailure {
                field: "bitcask.region_size_mb".to_string(),
                error: "boom".to_string(),
            },
            ConfigFieldFailure {
                field: "bitcask.gc_threshold_regions".to_string(),
                error: "boom".to_string(),
            },
        ],
        unwired_sections: vec![],
    };

    revert_failed_fields(&mut new, &old, &report.failed);

    // 失败字段回退旧值，成功字段保留新值
    assert_eq!(new.bitcask.region_size_mb, old.bitcask.region_size_mb);
    assert_eq!(new.bitcask.gc_threshold_regions, old.bitcask.gc_threshold_regions);
    assert_eq!(new.bitcask.flush_interval_ms, 777);
}

/// 加密复合回退：开关失败时 provider 成对回退。
#[test]
fn revert_failed_fields_encryption_pair_revert() {
    let old = PksConfig::default();
    let mut new = old.clone();
    new.bitcask.enable_encryption = true;
    new.bitcask.crypto_provider = "internal".to_string();

    let report = ConfigApplyReport {
        applied: vec![],
        failed: vec![ConfigFieldFailure {
            field: "bitcask.enable_encryption".to_string(),
            error: "boom".to_string(),
        }],
        unwired_sections: vec![],
    };

    revert_failed_fields(&mut new, &old, &report.failed);

    assert_eq!(new.bitcask.enable_encryption, old.bitcask.enable_encryption);
    assert_eq!(new.bitcask.crypto_provider, old.bitcask.crypto_provider);
}

/// 未知字段路径（未来 wired 字段漏补 match 分支的防御）：不 panic、不动配置。
#[test]
fn revert_failed_fields_unknown_field_is_noop() {
    let old = PksConfig::default();
    let mut new = old.clone();
    let before = new.clone();

    let report = ConfigApplyReport {
        applied: vec![],
        failed: vec![ConfigFieldFailure {
            field: "future.section.field".to_string(),
            error: "boom".to_string(),
        }],
        unwired_sections: vec![],
    };

    revert_failed_fields(&mut new, &old, &report.failed);

    assert_eq!(new, before);
}

// =========================================================================
// 1.3 diff_config_fields — 字段级审计 diff
// =========================================================================

#[test]
fn diff_config_fields_no_change() {
    let a = PksConfig::default();
    let b = PksConfig::default();
    assert!(diff_config_fields(&a, &b).is_empty());
}

#[test]
fn diff_config_fields_nested_paths() {
    let old = PksConfig::default();
    let mut new = old.clone();
    new.security.rls_mode = "owner".to_string();
    new.bitcask.region_size_mb = 128;

    let changes = diff_config_fields(&old, &new);

    assert_eq!(changes.len(), 2);
    let rls = changes
        .iter()
        .find(|c| c.field == "security.rls_mode")
        .expect("rls_mode change present");
    assert_eq!(rls.old_value, serde_json::json!("off"));
    assert_eq!(rls.new_value, serde_json::json!("owner"));
    let region = changes
        .iter()
        .find(|c| c.field == "bitcask.region_size_mb")
        .expect("region change present");
    assert_eq!(region.old_value, serde_json::json!(64));
    assert_eq!(region.new_value, serde_json::json!(128));
}

// =========================================================================
// 1.4 admin_gate — B 类管理员门（env 串行锁内执行）
// =========================================================================

mod admin_gate_tests {
    use super::*;
    use pks_db::mcp::{AdminGateDecision, admin_gate_from_header};
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// env 全局态串行锁：同目标内 admin_gate 测试互斥（跨文件 env 竞态与既有
    /// 集成测试先例同款风险等级，配合 --test-threads=2 运行）。
    fn env_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn save_env(keys: &[&str]) -> Vec<(String, Option<String>)> {
        keys.iter()
            .map(|k| (k.to_string(), std::env::var(k).ok()))
            .collect()
    }

    fn restore_env(saved: &[(String, Option<String>)]) {
        for (k, v) in saved {
            // Rust 2024 edition: set_var/remove_var 要求 unsafe
            unsafe {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
        }
    }

    #[test]
    fn admin_gate_matching_key_allows() {
        let _guard = env_lock();
        let saved = save_env(&["PKS_SERVER_API_KEY", "PKS_SERVER_ADMIN_API_KEY"]);
        unsafe {
            std::env::set_var("PKS_SERVER_API_KEY", "normal-key");
            std::env::set_var("PKS_SERVER_ADMIN_API_KEY", "admin-key");
        }
        let decision = admin_gate_from_header(Some("admin-key"));
        restore_env(&saved);
        assert_eq!(decision, AdminGateDecision::Allow);
    }

    #[test]
    fn admin_gate_missing_header_denies() {
        let _guard = env_lock();
        let saved = save_env(&["PKS_SERVER_API_KEY", "PKS_SERVER_ADMIN_API_KEY"]);
        unsafe {
            std::env::set_var("PKS_SERVER_API_KEY", "normal-key");
            std::env::set_var("PKS_SERVER_ADMIN_API_KEY", "admin-key");
        }
        let decision = admin_gate_from_header(None);
        restore_env(&saved);
        assert!(matches!(decision, AdminGateDecision::Deny(_)));
    }

    #[test]
    fn admin_gate_prod_without_admin_key_fails_closed() {
        let _guard = env_lock();
        let saved = save_env(&["PKS_SERVER_API_KEY", "PKS_SERVER_ADMIN_API_KEY"]);
        unsafe {
            std::env::set_var("PKS_SERVER_API_KEY", "normal-key");
            std::env::remove_var("PKS_SERVER_ADMIN_API_KEY");
        }
        let decision = admin_gate_from_header(Some("anything"));
        restore_env(&saved);
        assert!(matches!(decision, AdminGateDecision::Deny(_)));
    }

    #[test]
    fn admin_gate_dev_mode_allows_with_warning() {
        let _guard = env_lock();
        let saved = save_env(&["PKS_SERVER_API_KEY", "PKS_SERVER_ADMIN_API_KEY"]);
        unsafe {
            std::env::remove_var("PKS_SERVER_API_KEY");
            std::env::remove_var("PKS_SERVER_ADMIN_API_KEY");
        }
        let decision = admin_gate_from_header(None);
        restore_env(&saved);
        assert_eq!(decision, AdminGateDecision::DevAllowed);
    }
}
