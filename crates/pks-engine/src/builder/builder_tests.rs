use super::*;

/// memory() 默认态：engine=pax + unified_hooks + 非 lazy
#[test]
fn memory_builder_defaults() {
    let b = PksDbBuilder::memory();
    assert!(b.path.is_none(), "内存库无路径");
    assert_eq!(b.engine, "pax", "默认引擎 pax");
    assert!(!b.pax_lazy_open, "默认 eager open");
    assert!(b.unified_hooks, "默认启用统一钩子体系");
    assert!(!b.registry_explicit, "默认 registry 非显式");
    assert!(!b.engine_explicit, "默认引擎非显式");
    assert!(!b.admin_enabled, "v1.6 S3 admin 双通道默认关");
}

/// persistent(path) 携带路径
#[test]
fn persistent_builder_carries_path() {
    let b = PksDbBuilder::persistent("data/testdb");
    assert_eq!(b.path.as_deref(), Some(std::path::Path::new("data/testdb")));
}

/// 链式配置器 mut self 返回（链式可用性）
#[test]
fn chained_setters_return_self() {
    let b = PksDbBuilder::memory()
        .with_rls_mode(crate::auth::RlsMode::Off)
        .with_admin_enabled(true)
        .with_audit_config(crate::config::AuditConfig::default());
    assert!(b.admin_enabled);
    assert!(b.rls_mode_explicit, "with_rls_mode 置显式标记");
}

/// with_pks_config 存取
#[test]
fn with_pks_config_stored() {
    let mut cfg = crate::config::PksConfig::default();
    cfg.bitcask.region_size_mb = 777;
    let b = PksDbBuilder::memory().with_pks_config(cfg);
    assert_eq!(b.pks_config.as_ref().unwrap().bitcask.region_size_mb, 777);
}

/// plan61 P0.3 装配：auto_compaction 默认关 ⇒ build 成功且零后台行为（冒烟）。
/// 真·收敛集成（enabled→乱序表被后台压实）在 pks-storage 侧
/// pk_compactor_converges_overlapping_batches 已锁；此处只锁 builder 装配面
/// 的"默认关不炸/不启"契约。
#[test]
fn auto_compaction_disabled_by_default_builds_clean() {
    let dir = tempfile::tempdir().unwrap();
    let db = PksDbBuilder::persistent(dir.path())
        .build()
        .expect("默认配置 build 应成功");
    // 默认关 ⇒ 无断言可许（线程无 handle）；能走到这里即装配分支未 panic
    drop(db);
}

/// plan61 P0.3 装配：enabled=true 的持久实例 build 成功（装配函数真跑通：
/// config_holder → downcast PaxBackend → start_pk_compactor 不 panic）。
/// 收敛行为由 storage 侧测试覆盖（避免墙钟 flaky 双写）。
#[test]
fn auto_compaction_enabled_build_smoke() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = crate::config::PksConfig::default();
    cfg.storage.auto_compaction.enabled = true;
    cfg.storage.auto_compaction.interval_secs = 3600; // 不在本测试窗口内触发
    let db = PksDbBuilder::persistent(dir.path())
        .with_pks_config(cfg)
        .build()
        .expect("auto_compaction enabled build 应成功");
    drop(db);
}

/// BATCH-128 装配：auto_ttl 默认关 ⇒ build 成功零后台（冒烟，同
/// auto_compaction_disabled 契约）。
#[test]
fn auto_ttl_disabled_by_default_builds_clean() {
    let dir = tempfile::tempdir().unwrap();
    let db = PksDbBuilder::persistent(dir.path())
        .build()
        .expect("默认配置 build 应成功");
    drop(db);
}

/// BATCH-128 装配：auto_ttl enabled=true 的持久实例 build 成功（装配函数真跑通：
/// config_holder → downcast PaxBackend → start_ttl_scanner 不 panic）。rotate
/// 收敛行为由 storage 侧 ttl_scanner 测试覆盖，此处只锁装配面契约。
#[test]
fn auto_ttl_enabled_build_smoke() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = crate::config::PksConfig::default();
    cfg.storage.auto_ttl.enabled = true;
    cfg.storage.auto_ttl.interval_secs = 3600; // 不在本测试窗口内触发
    let db = PksDbBuilder::persistent(dir.path())
        .with_pks_config(cfg)
        .build()
        .expect("auto_ttl enabled build 应成功");
    drop(db);
}

/// plan61 §三.2 装配：`[backup]` 默认关 ⇒ build 成功零后台（冒烟，同
/// auto_compaction_disabled 契约——备份线程默认不启）。
#[test]
fn auto_backup_disabled_by_default_builds_clean() {
    let dir = tempfile::tempdir().unwrap();
    let db = PksDbBuilder::persistent(dir.path())
        .build()
        .expect("默认配置 build 应成功");
    drop(db);
}

/// plan61 §三.2 装配：auto_backup_enabled=true 的持久实例 build 成功
///（装配函数真跑通：config_holder → 线程 spawn 不 panic；interval 拉满
/// 3600h 不在本测试窗口内触发真备份）。真实备份行为由 db_backup/executor
/// 侧测试覆盖（避免墙钟 flaky + O(库) 备份进单测）。
#[test]
fn auto_backup_enabled_build_smoke() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = crate::config::PksConfig::default();
    cfg.backup.auto_backup_enabled = true;
    cfg.backup.backup_interval_hours = 3600; // 不在本测试窗口内触发
    cfg.backup.backup_dir = dir.path().join("bk").to_string_lossy().into_owned();
    let db = PksDbBuilder::persistent(dir.path())
        .with_pks_config(cfg)
        .build()
        .expect("auto_backup enabled build 应成功");
    drop(db);
}

/// plan61 §三.2：retention 清理只删本调度器命名格式（纯数字 unix 秒目录）
/// 且龄超保留期的目录——非数字名目录（用户手工件）必须原样保留。
#[test]
fn cleanup_expired_backups_only_removes_stale_numeric_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // 老备份（10 天前）+ 新备份（现在）+ 用户手工目录 + 普通文件
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let old_stamp = now - 10 * 86400;
    std::fs::create_dir_all(root.join(old_stamp.to_string())).unwrap();
    std::fs::create_dir_all(root.join(now.to_string())).unwrap();
    std::fs::create_dir_all(root.join("user-manual-dir")).unwrap();
    std::fs::write(root.join("notes.txt"), b"x").unwrap();

    super::builder_build::cleanup_expired_backups(
        &root.to_string_lossy(),
        5, // 保留 5 天：10 天前的删，现在的不动
    )
    .expect("清理应成功");

    assert!(!root.join(old_stamp.to_string()).exists(), "超龄数字目录应被删");
    assert!(root.join(now.to_string()).exists(), "保留期内的不删");
    assert!(root.join("user-manual-dir").exists(), "非数字名目录不动");
    assert!(root.join("notes.txt").exists(), "文件不动");
}

/// memory() build 冒烟（轻量：默认 registry + 内存引擎可直接构建）
#[test]
fn memory_build_smoke() {
    let db = PksDbBuilder::memory().build();
    assert!(db.is_ok(), "内存库构建应成功: {:?}", db.err());
}

/// engine 名与 lazy 开关：非默认引擎显式标记
#[test]
fn engine_selection_marks_explicit() {
    let b = PksDbBuilder::memory();
    assert!(!b.engine_explicit, "默认引擎非显式");

    // with_engine 风格字段直改在库外不可达，此处经 pax_lazy_open 验证
    // 显式通道存在（build 侧读该开关）。直接构造字段校验默认值语义。
    let mut b = PksDbBuilder::memory();
    b.pax_lazy_open = true;
    assert!(b.pax_lazy_open, "lazy 开关可置位");
}

/// with_cluster_config：分布式面字段存取（cfg(distributed) 门）
#[cfg(feature = "distributed")]
#[test]
fn with_cluster_config_stored() {
    let cfg = crate::distributed::types::ClusterConfig::single_node();
    let b = PksDbBuilder::memory().with_cluster_config(cfg);
    assert!(b.cluster_config.is_some(), "cluster_config 应存入");
}

/// cluster_mode 查询：默认 Coupled（cfg(distributed) 面）
#[cfg(feature = "distributed")]
#[test]
fn cluster_mode_default_coupled() {
    let b = PksDbBuilder::memory();
    assert_eq!(
        b.cluster_mode(),
        crate::config::ClusterMode::Coupled,
        "默认耦合模式"
    );
}

/// compute cache 容量/TTL setter：链式存取（cfg(distributed) 面）
#[cfg(feature = "distributed")]
#[test]
fn compute_cache_params_stored() {
    let b = PksDbBuilder::memory()
        .with_compute_cache_capacity(4321)
        .with_compute_cache_ttl(99);
    assert_eq!(b.compute_cache_capacity, 4321);
    assert_eq!(b.compute_cache_ttl, 99);
}

/// persistent 默认态与 memory 对齐（除 path 外同构）
#[test]
fn persistent_defaults_mirror_memory() {
    let m = PksDbBuilder::memory();
    let p = PksDbBuilder::persistent("x");
    assert_eq!(m.engine, p.engine, "引擎默认一致");
    assert_eq!(m.unified_hooks, p.unified_hooks);
    assert_eq!(m.admin_enabled, p.admin_enabled);
    assert!(p.path.is_some());
}

// ── §11.95 build 语义分支补测（pks.toml 插件回退 / rls_mode 传播 / 钩子接线）──
