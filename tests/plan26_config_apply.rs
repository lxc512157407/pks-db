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

/// 只改未接线段（bm25）：进 unwired_sections，不进 applied。
#[test]
fn update_config_unwired_section_reported_only_when_changed() {
    let db = PksDb::open_memory().expect("open memory db failed");
    let mut config = PksConfig::default();
    config.bm25.k1 = 1.8;

    let report = db.update_config(config).expect("hot-swap");

    assert!(report.applied.is_empty());
    assert_eq!(report.unwired_sections, vec!["bm25"]);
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
