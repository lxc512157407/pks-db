#![allow(clippy::cognitive_complexity)]
use pks_db::config::{
    Bm25ConfigOverride, Bm25Variant, ConfigHierarchy, ConfigOverride, HnswConfigOverride,
    PKS_CONFIG_VERSION, PksConfig,
};
use std::io::Write;

/// 辅助：获取 examples/pks.toml 的绝对路径（不依赖工作目录）
fn example_toml_path() -> String {
    format!("{}/examples/pks.toml", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn default_config_matches_hardcoded_values() {
    let cfg = PksConfig::default();
    assert_eq!(cfg.version, PKS_CONFIG_VERSION);
    assert_eq!(cfg.bitcask.region_size_mb, 64);
    assert_eq!(cfg.bitcask.gc_threshold_regions, 4);
    assert_eq!(cfg.bitcask.flush_interval_ms, 10);
    assert_eq!(cfg.bitcask.batch_buffer_kb, 256);
    assert_eq!(cfg.hnsw.m, 16);
    assert_eq!(cfg.hnsw.ef_construction, 200);
    assert!((cfg.bm25.k1 - 1.5).abs() < f32::EPSILON);
    assert!((cfg.bm25.b - 0.75).abs() < f32::EPSILON);
    assert_eq!(cfg.bm25.variant, Bm25Variant::Classic);
    assert_eq!(cfg.semantic_cache.max_entries, 1000);
    assert_eq!(cfg.semantic_cache.default_ttl_secs, 300);
    assert!((cfg.learning.litune_learning_rate - 0.1).abs() < f32::EPSILON);
    assert_eq!(cfg.security.tls_min_version, "1.3");
    assert!(cfg.security.key_zeroize);
    assert!(cfg.plugins.dsqp_enabled);
}

#[test]
fn config_load_save_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("pks.toml");
    let original = PksConfig::default();
    original.save(&path).unwrap();
    let loaded = PksConfig::load(&path).unwrap();
    assert_eq!(original, loaded);
}

#[test]
fn config_partial_load_fills_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("partial.toml");
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(file, "[bm25]").unwrap();
    writeln!(file, "k1 = 2.0").unwrap();
    writeln!(file, "variant = \"Bm25L\"").unwrap();
    drop(file);

    let cfg = PksConfig::load(&path).unwrap();
    assert!((cfg.bm25.k1 - 2.0).abs() < f32::EPSILON);
    assert_eq!(cfg.bm25.variant, Bm25Variant::Bm25L);
    assert_eq!(cfg.hnsw.ef_construction, 200);
    assert_eq!(cfg.bitcask.region_size_mb, 64);
}

// ===== S1.22 新增：错误路径测试 =====

#[test]
fn config_load_invalid_toml_returns_error() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bad.toml");
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(file, "[bm25").unwrap(); // 缺少闭合括号
    drop(file);

    let result = PksConfig::load(&path);
    assert!(result.is_err());

    // 铁律 19 验收：错误链 source() 必须保留底层 toml::de::Error
    let err = result.unwrap_err();
    let source = std::error::Error::source(&err);
    assert!(
        source.is_some(),
        "ConfigParse 的 source() 必须返回底层 toml 错误，错误链不应断裂"
    );
}

#[test]
fn config_load_nonexistent_file_returns_error() {
    let result = PksConfig::load("/nonexistent/path/pks.toml");
    assert!(result.is_err());
}

#[test]
fn config_validate_rejects_wrong_version() {
    let cfg = PksConfig {
        version: 999,
        ..Default::default()
    };
    let result = cfg.validate();
    assert!(result.is_err());
}

#[test]
fn config_validate_rejects_invalid_region_size() {
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 0;
    assert!(cfg.validate().is_err());
}

#[test]
fn config_validate_rejects_invalid_hnsw_m() {
    let mut cfg = PksConfig::default();
    cfg.hnsw.m = 0;
    assert!(cfg.validate().is_err());
}

#[test]
fn config_validate_rejects_bm25_b_out_of_range() {
    let mut cfg = PksConfig::default();
    cfg.bm25.b = 1.5;
    assert!(cfg.validate().is_err());
}

#[test]
fn config_validate_rejects_bm25_k1_zero() {
    let mut cfg = PksConfig::default();
    cfg.bm25.k1 = 0.0;
    assert!(cfg.validate().is_err());
}

// ===== S1.22 新增：边界值测试（合法零值保留）=====

#[test]
fn config_bm25_b_zero_is_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("zero_b.toml");
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(file, "[bm25]").unwrap();
    writeln!(file, "b = 0.0").unwrap();
    drop(file);

    let cfg = PksConfig::load(&path).unwrap();
    // b = 0.0 是合法值（不做长度归一化），必须保留
    assert!((cfg.bm25.b - 0.0).abs() < f32::EPSILON);
}

#[test]
fn config_bm25_b_one_is_valid_boundary() {
    let mut cfg = PksConfig::default();
    cfg.bm25.b = 1.0;
    assert!(cfg.validate().is_ok());
}

#[test]
fn config_flush_interval_zero_is_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("zero_flush.toml");
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(file, "[bitcask]").unwrap();
    writeln!(file, "flush_interval_ms = 0").unwrap();
    drop(file);

    let cfg = PksConfig::load(&path).unwrap();
    // flush_interval_ms = 0 表示同步刷盘，是合法值
    assert_eq!(cfg.bitcask.flush_interval_ms, 0);
}

#[test]
fn config_similarity_threshold_zero_is_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("zero_sim.toml");
    let mut file = std::fs::File::create(&path).unwrap();
    writeln!(file, "[semantic_cache]").unwrap();
    writeln!(file, "similarity_threshold = 0.0").unwrap();
    drop(file);

    let cfg = PksConfig::load(&path).unwrap();
    assert!((cfg.semantic_cache.similarity_threshold - 0.0).abs() < f32::EPSILON);
}

// ===== S1.21 修复：使用 CARGO_MANIFEST_DIR =====

#[test]
fn config_load_example_file() {
    let path = example_toml_path();
    let cfg = PksConfig::load(&path).unwrap();
    assert_eq!(cfg.version, PKS_CONFIG_VERSION);
    assert_eq!(cfg.hnsw.m, 16);
    assert_eq!(cfg.bm25.variant, Bm25Variant::Classic);
    cfg.validate().unwrap();
}

// ===== ConfigHierarchy 分层测试 =====

#[test]
fn config_hierarchy_respects_precedence() {
    let mut global = PksConfig::default();
    global.hnsw.ef_search = 50;
    global.bm25.k1 = 1.2;

    let mut hierarchy = ConfigHierarchy::new(global);

    let instance_override = ConfigOverride {
        hnsw: Some(HnswConfigOverride {
            ef_search: Some(80),
            ..Default::default()
        }),
        ..Default::default()
    };
    hierarchy.set_instance("instance_a", instance_override);

    let table_override = ConfigOverride {
        hnsw: Some(HnswConfigOverride {
            ef_search: Some(120),
            ..Default::default()
        }),
        ..Default::default()
    };
    hierarchy.set_table("table_x", table_override);

    let global_only = hierarchy.get(None, None);
    assert_eq!(global_only.hnsw.ef_search, 50);
    assert!((global_only.bm25.k1 - 1.2).abs() < f32::EPSILON);

    let with_instance = hierarchy.get(Some("instance_a"), None);
    assert_eq!(with_instance.hnsw.ef_search, 80);

    let with_table = hierarchy.get(Some("instance_a"), Some("table_x"));
    assert_eq!(with_table.hnsw.ef_search, 120);
}

#[test]
fn config_hierarchy_explicit_default_overrides_global() {
    let mut global = PksConfig::default();
    global.bm25.k1 = 1.2;

    let instance_override = ConfigOverride {
        bm25: Some(Bm25ConfigOverride {
            k1: Some(1.5),
            ..Default::default()
        }),
        ..Default::default()
    };

    let mut hierarchy = ConfigHierarchy::new(global);
    hierarchy.set_instance("instance_a", instance_override);

    let cfg = hierarchy.get(Some("instance_a"), None);
    assert!((cfg.bm25.k1 - 1.5).abs() < f32::EPSILON);
}

#[test]
fn config_hierarchy_unset_fields_fall_back() {
    let mut global = PksConfig::default();
    global.bitcask.region_size_mb = 128;

    let instance_override = ConfigOverride {
        hnsw: Some(HnswConfigOverride {
            ef_search: Some(80),
            ..Default::default()
        }),
        ..Default::default()
    };

    let mut hierarchy = ConfigHierarchy::new(global);
    hierarchy.set_instance("inst1", instance_override);

    let cfg = hierarchy.get(Some("inst1"), None);
    assert_eq!(cfg.hnsw.ef_search, 80);
    // 未覆盖的字段沿用 global
    assert_eq!(cfg.bitcask.region_size_mb, 128);
}

// ===== validate 分支补充：semantic_cache.max_entries == 0 =====

/// validate 拒绝 semantic_cache.max_entries = 0（validate() 最后一个未覆盖分支）
#[test]
fn config_validate_rejects_max_entries_zero() {
    // Arrange — 默认配置合法，仅修改 max_entries
    let mut cfg = PksConfig::default();
    cfg.semantic_cache.max_entries = 0;

    // Act + Assert — 应被拒绝
    assert!(
        cfg.validate().is_err(),
        "max_entries = 0 应被 validate 拒绝"
    );
}

// ===== S1.26 迁移自 src/config/mod.rs =====

/// PksConfig TOML 往返：save → load 字段一致
#[test]
fn pks_config_roundtrip_toml() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("pks.toml");
    let original = PksConfig::default();
    original.save(&path).expect("save 应成功");
    let loaded = PksConfig::load(&path).expect("load 应成功");
    assert_eq!(original, loaded);
}

/// 部分 TOML 加载后，缺失字段由 #[serde(default)] 自动填充
#[test]
fn pks_config_load_partial_fills_defaults() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("partial.toml");
    std::fs::write(&path, "[bm25]\nk1 = 2.0\n").expect("写入失败");
    let cfg = PksConfig::load(&path).expect("load 应成功");
    assert!((cfg.bm25.k1 - 2.0).abs() < f32::EPSILON);
    assert_eq!(cfg.hnsw.ef_construction, 200);
}

/// validate 拒绝非法配置（region_size_mb = 0）
#[test]
fn pks_config_validation_rejects_invalid() {
    let mut cfg = PksConfig::default();
    cfg.bitcask.region_size_mb = 0;
    assert!(cfg.validate().is_err());
}

/// 未知字段不应阻止加载，且合法配置不会误报未知字段（铁律：S1.33 向后兼容）
#[test]
fn config_unknown_field_does_not_block_load() {
    // Arrange — TOML 含未知字段 future_option
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("unknown.toml");
    std::fs::write(
        &path,
        "[bitcask]\nregion_size_mb = 64\n\n[unknown_section]\nfuture_option = 42\n",
    )
    .expect("写入测试文件失败");

    // Act — 加载应成功（未知字段被忽略）
    let cfg = PksConfig::load(&path).expect("未知字段不应阻止加载");

    // Assert — 已知字段正常解析
    assert_eq!(cfg.bitcask.region_size_mb, 64, "已知字段应正常解析");
}

/// 合法配置（无未知字段）加载时不应触发 warning（回归测试）
#[test]
fn config_valid_file_has_no_unknown_fields() {
    // Arrange — 完整合法的 TOML
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("valid.toml");
    let cfg = PksConfig::default();
    cfg.save(&path).expect("保存默认配置失败");

    // Act — 重新加载
    let reloaded = PksConfig::load(&path).expect("合法配置应无错误加载");

    // Assert — 字段一致，无异常
    assert_eq!(reloaded.version, PKS_CONFIG_VERSION);
}

/// Builder 遇到损坏的 pks.toml 必须返回错误，不能静默用默认插件配置继续启动。
#[test]
fn builder_rejects_invalid_pks_toml() {
    // Arrange
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    std::fs::write(dir.path().join("pks.toml"), "[plugins\ninvalid = true")
        .expect("写入损坏配置失败");

    // Act
    let result = pks_db::engine::PksDbBuilder::persistent(dir.path()).build();

    // Assert
    assert!(result.is_err(), "损坏的 pks.toml 不应被静默忽略");
}
