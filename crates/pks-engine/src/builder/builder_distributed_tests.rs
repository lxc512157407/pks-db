use super::*;

/// pks.toml [plugins] pax_enabled=false → registry 重建 → 引擎回退 bitcask
/// （build() 顶部的 PluginConfig 禁用回退分支，warn 告警路径）。
#[test]
fn pks_toml_pax_disabled_falls_back_to_bitcask() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("pks.toml"),
        "[plugins]\npax_enabled = false\n",
    )
    .expect("write pks.toml");

    let db = PksDbBuilder::persistent(dir.path())
        .build()
        .expect("build 应成功（回退 bitcask）");

    let is_bitcask = db
        .storage
        .as_any()
        .downcast_ref::<pks_bitcask::bitcask_backend::BitcaskBackend>()
        .is_some();
    assert!(is_bitcask, "pax 禁用后存储应回退 BitcaskBackend");
    drop(db);
}

/// pks.toml [security] rls_mode="owner" → build 设置全局模式
/// （rls_mode 未显式时 pks.toml 生效的传播链）。测试结束恢复 off。
/// 锁共享 adapters::tests（distributed 门内），本测随门同启。
#[cfg(feature = "distributed")]
#[test]
fn pks_toml_rls_mode_owner_propagates() {
    use crate::hooks::adapters::tests::RLS_TEST_LOCK;
    let _lock = RLS_TEST_LOCK.lock();
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("pks.toml"),
        "[security]\nrls_mode = \"owner\"\n",
    )
    .expect("write pks.toml");

    let db = PksDbBuilder::persistent(dir.path())
        .build()
        .expect("build 应成功");
    assert_eq!(
        crate::auth::rls_mode(),
        crate::auth::RlsMode::Owner,
        "pks.toml [security] 应传播到全局模式"
    );
    drop(db);
    crate::auth::set_rls_mode(crate::auth::RlsMode::Off);
}

/// memory().build() 默认 unified_hooks=true：hook_registry 接线
/// （pub 字段 Some + 前置链三钩子在位：authz/ownership/freshness）。
/// 默认面 build_hook_registry 返回 None（适配器不编译），随 distributed 门。
#[cfg(feature = "distributed")]
#[test]
fn memory_build_wires_unified_hooks_registry() {
    let db = PksDbBuilder::memory().build().expect("build");
    let registry = db
        .hook_registry
        .as_ref()
        .expect("memory 默认 unified_hooks=true，registry 应接线");
    let names = registry.names();
    assert!(names.contains(&"authz"), "权限闸门应在位: {names:?}");
    assert!(names.contains(&"ownership"), "归属闸门应在位: {names:?}");
    assert!(names.contains(&"freshness"), "新鲜度闸门应在位: {names:?}");
}

/// audit.enabled=false → 建表不启 writer（纯日志降级），
/// 查询路径仍活着（空结果 Ok 语义）。
#[test]
fn audit_disabled_build_query_path_alive() {
    let cfg = crate::config::AuditConfig {
        enabled: false,
        ..Default::default()
    };
    let db = PksDbBuilder::memory()
        .with_audit_config(cfg)
        .build()
        .expect("build");
    assert_eq!(
        db.audit_log_count(),
        0,
        "禁用审计后无写入（writer 未启动）"
    );
    assert!(
        db.query_audit_log(10, None).is_empty(),
        "查询路径应返回空集而非错误"
    );
}

/// persistent + with_pax_lazy_open → 走 open_path_lazy 分支
/// （create_storage 的 lazy 直连臂，plan36 S2）。
#[test]
fn persistent_lazy_open_build_smoke() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = PksDbBuilder::persistent(dir.path())
        .with_pax_lazy_open()
        .build()
        .expect("lazy build 应成功");
    let is_pax = db
        .storage
        .as_any()
        .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        .is_some();
    assert!(is_pax, "lazy 路径产物仍应为 PaxBackend");
    drop(db);
}

/// 显式 with_engine("bitcask") 的 memory 构建：直选引擎不走回退
/// （engine_explicit 标记分支，与回退测试互补）。
#[test]
fn with_engine_bitcask_memory_explicit() {
    let db = PksDbBuilder::memory()
        .with_engine("bitcask")
        .build()
        .expect("build");
    let is_bitcask = db
        .storage
        .as_any()
        .downcast_ref::<pks_bitcask::bitcask_backend::BitcaskBackend>()
        .is_some();
    assert!(is_bitcask, "显式 bitcask 应直建 BitcaskBackend");
    drop(db);
}
