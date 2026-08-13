#![allow(clippy::field_reassign_with_default)]
//! config 分层配置集成测试（merge / hierarchy / override）
//! 目标：merge.rs (0%) / hierarchy.rs (0%) / override.rs (0%)
//! merge::fill_defaults 为私有，仅由 PksConfig::load 内部调用，
//! 因此通过 load 路径覆盖（空 TOML→version=0 分支；显式 version=1→no-op 分支）。

use pks_db::config::{
    BitcaskConfigOverride, ConfigHierarchy, ConfigOverride, PKS_CONFIG_VERSION, PksConfig,
};
use std::fs;
use std::path::PathBuf;

fn unique_tmp(name: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    // 用进程 id + 名字避免并发与残留冲突
    p.push(format!(
        "pks_cov_r1_{}_{}{}",
        std::process::id(),
        name,
        ".toml"
    ));
    p
}

#[test]
fn merge_fill_defaults_sets_version_when_zero() {
    // 空 TOML → version 默认 0 → fill_defaults 补全为 PKS_CONFIG_VERSION
    let path = unique_tmp("empty");
    fs::write(&path, "").unwrap();
    let cfg = PksConfig::load(&path).unwrap();
    assert_eq!(cfg.version, PKS_CONFIG_VERSION);
    let _ = fs::remove_file(&path);
}

#[test]
fn merge_fill_defaults_noop_when_version_nonzero() {
    // 显式 version=1 → fill_defaults 的 if 条件为 false（no-op 分支）
    let path = unique_tmp("v1");
    fs::write(&path, "version = 1\n").unwrap();
    let cfg = PksConfig::load(&path).unwrap();
    assert_eq!(cfg.version, 1);
    let _ = fs::remove_file(&path);
}

#[test]
fn merge_fill_defaults_keeps_explicit_other_version() {
    // 显式 version=2 → 保留 2（fill_defaults 不改非零值）
    let path = unique_tmp("v2");
    fs::write(&path, "version = 2\n").unwrap();
    let cfg = PksConfig::load(&path).unwrap();
    assert_eq!(cfg.version, 2);
    let _ = fs::remove_file(&path);
}

#[test]
fn hierarchy_new_only_global() {
    let global = PksConfig::default();
    let h = ConfigHierarchy::new(global.clone());
    // 无 instance/table 覆盖 → get 返回 global
    let got = h.get(None, None);
    assert_eq!(got, global);
}

#[test]
fn hierarchy_instance_override_wins_over_global() {
    let global = PksConfig::default();
    let mut h = ConfigHierarchy::new(global.clone());

    let mut ov = ConfigOverride::default();
    ov.bitcask = Some(BitcaskConfigOverride {
        region_size_mb: Some(128),
        gc_threshold_regions: None,
        flush_interval_ms: None,
        batch_buffer_kb: None,
        ..Default::default()
    });
    h.set_instance("inst_a", ov);

    let got = h.get(Some("inst_a"), None);
    assert_eq!(got.bitcask.region_size_mb, 128);
    // 未覆盖字段沿用 global
    assert_eq!(
        got.bitcask.gc_threshold_regions,
        global.bitcask.gc_threshold_regions
    );
}

#[test]
fn hierarchy_table_wins_over_instance_and_global() {
    let global = PksConfig::default();
    let mut h = ConfigHierarchy::new(global.clone());

    let inst_ov = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(100),
            gc_threshold_regions: None,
            flush_interval_ms: None,
            batch_buffer_kb: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    h.set_instance("inst_a", inst_ov);

    let tbl_ov = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(200),
            gc_threshold_regions: None,
            flush_interval_ms: None,
            batch_buffer_kb: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    h.set_table("tbl_x", tbl_ov);

    // table > instance > global
    let got = h.get(Some("inst_a"), Some("tbl_x"));
    assert_eq!(got.bitcask.region_size_mb, 200);
    // table 覆盖只设了 region_size_mb，其余沿用 instance 解析后的值
    let inst_resolved = h.get(Some("inst_a"), None);
    assert_eq!(
        got.bitcask.gc_threshold_regions,
        inst_resolved.bitcask.gc_threshold_regions
    );
}

#[test]
fn hierarchy_get_missing_instance_falls_back() {
    let global = PksConfig::default();
    let h = ConfigHierarchy::new(global.clone());
    // 不存在的 instance/table → 回退 global
    let got = h.get(Some("ghost"), Some("nope"));
    assert_eq!(got, global);
}

#[test]
fn hierarchy_save_load_binary_roundtrip() {
    let global = PksConfig::default();
    let mut h = ConfigHierarchy::new(global.clone());
    let ov = ConfigOverride {
        bitcask: Some(BitcaskConfigOverride {
            region_size_mb: Some(256),
            gc_threshold_regions: Some(8),
            flush_interval_ms: None,
            batch_buffer_kb: None,
            ..Default::default()
        }),
        ..Default::default()
    };
    h.set_table("tbl_rt", ov);

    let path = unique_tmp("hierarchy_bin");
    let path = path.with_extension("bin");
    h.save_binary(&path).unwrap();
    let loaded = ConfigHierarchy::load_binary(&path).unwrap();
    let _ = fs::remove_file(&path);

    assert_eq!(loaded.get(None, None), global);
    assert_eq!(loaded.get(None, Some("tbl_rt")).bitcask.region_size_mb, 256);
    assert_eq!(
        loaded
            .get(None, Some("tbl_rt"))
            .bitcask
            .gc_threshold_regions,
        8
    );
}

#[test]
fn override_default_apply_returns_base_clone() {
    let base = PksConfig::default();
    let ov = ConfigOverride::default(); // 全部 None
    let applied = ov.apply(&base);
    assert_eq!(applied, base);
}

#[test]
fn override_subconfig_apply_some_and_none_fields() {
    let base = PksConfig::default();
    // 直接测试子配置 Override 的 apply（Some 采用覆盖，None 沿用 base）
    let bov = BitcaskConfigOverride {
        region_size_mb: Some(512),
        gc_threshold_regions: None,
        flush_interval_ms: Some(20),
        batch_buffer_kb: None,
        ..Default::default()
    };
    let applied = bov.apply(&base.bitcask);
    assert_eq!(applied.region_size_mb, 512);
    assert_eq!(applied.flush_interval_ms, 20);
    assert_eq!(
        applied.gc_threshold_regions,
        base.bitcask.gc_threshold_regions
    );
    assert_eq!(applied.batch_buffer_kb, base.bitcask.batch_buffer_kb);
}
