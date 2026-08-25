/// plugin/storage.rs 覆盖率驱动测试
///
/// 测试目标：
/// - BitcaskEnginePlugin: Plugin trait（name/version/category/as_storage_engine/engine_type）
/// - PaxEnginePlugin: Plugin trait（name/version/category/as_storage_engine/engine_type）
///
/// create_memory_backend / create_persistent_backend 由 engine/ API 间接覆盖。
use pks_db::plugin::registry::{Plugin, PluginCategory};
use pks_db::plugin::storage::{BitcaskEnginePlugin, PaxEnginePlugin, StorageEnginePlugin};
use pks_db::plugin::PluginExt;

// ---------------------------------------------------------------------------
// BitcaskEnginePlugin — Plugin trait
// ---------------------------------------------------------------------------

#[test]
fn bitcask_plugin_name_is_storage_colon_pks_dot_bitcask() {
    let plugin = BitcaskEnginePlugin;

    assert_eq!(
        plugin.name(),
        "storage:pks.bitcask",
        "Bitcask 插件名称必须为 storage:pks.bitcask"
    );
}

#[test]
fn bitcask_plugin_version_is_0_6_0() {
    let plugin = BitcaskEnginePlugin;

    assert_eq!(plugin.version(), (0, 6, 0), "Bitcask 插件版本应为 0.6.0");
}

#[test]
fn bitcask_plugin_category_is_storage() {
    let plugin = BitcaskEnginePlugin;

    assert_eq!(
        plugin.category(),
        PluginCategory::Storage,
        "Bitcask 插件类别应为 Storage"
    );
}

#[test]
fn bitcask_plugin_as_storage_engine_returns_self() {
    let plugin = BitcaskEnginePlugin;

    let engine = plugin.as_storage_engine();
    assert!(
        engine.is_some(),
        "Bitcask 必须返回 as_storage_engine() = Some"
    );
    assert_eq!(
        engine.unwrap().engine_type(),
        "bitcask",
        "as_storage_engine 返回的引擎类型应为 bitcask"
    );
}

// ---------------------------------------------------------------------------
// BitcaskEnginePlugin — StorageEnginePlugin trait
// ---------------------------------------------------------------------------

#[test]
fn bitcask_engine_type_is_bitcask() {
    let plugin = BitcaskEnginePlugin;

    assert_eq!(plugin.engine_type(), "bitcask", "engine_type 应为 bitcask");
}

#[test]
fn bitcask_storage_engine_plugin_is_zst() {
    assert_eq!(
        std::mem::size_of::<BitcaskEnginePlugin>(),
        0,
        "BitcaskEnginePlugin 应为零大小类型"
    );
}

// ---------------------------------------------------------------------------
// BitcaskEnginePlugin — trait coherence
// ---------------------------------------------------------------------------

#[test]
fn bitcask_is_both_plugin_and_storage_engine() {
    let plugin = BitcaskEnginePlugin;
    let _p: &dyn Plugin = &plugin;
    let _se: &dyn StorageEnginePlugin = &plugin;

    assert_eq!(plugin.name(), "storage:pks.bitcask");
    assert_eq!(plugin.engine_type(), "bitcask");
}

// ---------------------------------------------------------------------------
// PaxEnginePlugin — Plugin trait
// ---------------------------------------------------------------------------

#[test]
fn pax_plugin_name_is_storage_colon_pks_dot_pax() {
    let plugin = PaxEnginePlugin;

    assert_eq!(
        plugin.name(),
        "storage:pks.pax",
        "PAX 插件名称必须为 storage:pks.pax"
    );
}

#[test]
fn pax_plugin_version_is_0_6_0() {
    let plugin = PaxEnginePlugin;

    assert_eq!(plugin.version(), (0, 6, 0), "PAX 插件版本应为 0.6.0");
}

#[test]
fn pax_plugin_category_is_storage() {
    let plugin = PaxEnginePlugin;

    assert_eq!(
        plugin.category(),
        PluginCategory::Storage,
        "PAX 插件类别应为 Storage"
    );
}

#[test]
fn pax_plugin_as_storage_engine_returns_self() {
    let plugin = PaxEnginePlugin;

    let engine = plugin.as_storage_engine();
    assert!(engine.is_some(), "PAX 必须返回 as_storage_engine() = Some");
    assert_eq!(
        engine.unwrap().engine_type(),
        "pax",
        "as_storage_engine 返回的引擎类型应为 pax"
    );
}

// ---------------------------------------------------------------------------
// PaxEnginePlugin — StorageEnginePlugin trait
// ---------------------------------------------------------------------------

#[test]
fn pax_engine_type_is_pax() {
    let plugin = PaxEnginePlugin;

    assert_eq!(plugin.engine_type(), "pax", "engine_type 应为 pax");
}

#[test]
fn pax_engine_plugin_is_zst() {
    assert_eq!(
        std::mem::size_of::<PaxEnginePlugin>(),
        0,
        "PaxEnginePlugin 应为零大小类型"
    );
}

// ---------------------------------------------------------------------------
// PaxEnginePlugin — trait coherence
// ---------------------------------------------------------------------------

#[test]
fn pax_is_both_plugin_and_storage_engine() {
    let plugin = PaxEnginePlugin;
    let _p: &dyn Plugin = &plugin;
    let _se: &dyn StorageEnginePlugin = &plugin;

    assert_eq!(plugin.name(), "storage:pks.pax");
    assert_eq!(plugin.engine_type(), "pax");
}
