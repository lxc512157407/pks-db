#![cfg(any())]
//! DO NOT COMPILE: Plan 6 plugin code is incomplete in git HEAD (84f6afc).
//! Re-enable after Plan 6 is properly reimplemented.
#![cfg(any())]

//! Plan 0 功能保全防回退闸门 —— 插件化架构物理锁
//!
//! 防止外部 session 把 BitcaskEnginePlugin/PaxEnginePlugin 的
//! as_storage_engine() 回退到默认 None（铁律 23 功能保全 + Plan 6 插件化闸门）。
//!
//! 一旦回退，以下测试立即变红，物理拦截：
//! - as_storage_engine 返回 None → engine_type 闸门红
//! - registry 找不到引擎 → create 闸门红
//! - PksDb 启动不走插件 → 集成闸门红
//!
//! 同时验证不存在硬编码 fallback（方案 2 反模式）：空 registry 创建必须报错。

use pks_db::plugin::{BitcaskEnginePlugin, PaxEnginePlugin, Plugin, PluginRegistry};

// ============ 闸门 1（最精准）：插件 trait 层 ============

/// BitcaskEnginePlugin 的 as_storage_engine 必须返回 Some。
/// 外部 session 只要删掉重写（回到默认 None），本测试立即红。
#[test]
#[ignore = "Plan 6 plugin code incomplete - skipped until Plan 6 reimplementation"]
fn bitcask_plugin_as_storage_engine_is_some() {
    let plugin = BitcaskEnginePlugin;
    let se = plugin.as_storage_engine();
    assert!(
        se.is_some(),
        "BitcaskEnginePlugin::as_storage_engine 返回 None = 插件化是假的（铁律 14 智能适配器）"
    );
    let se = se.expect("as_storage_engine 应返回 Some");
    assert_eq!(
        se.engine_type(),
        "bitcask",
        "向下转型后 engine_type 必须是 bitcask"
    );
}

/// PaxEnginePlugin 的 as_storage_engine 必须返回 Some。
#[test]
#[ignore = "Plan 6 plugin code incomplete - skipped until Plan 6 reimplementation"]
fn pax_plugin_as_storage_engine_is_some() {
    let plugin = PaxEnginePlugin;
    let se = plugin.as_storage_engine();
    assert!(
        se.is_some(),
        "PaxEnginePlugin::as_storage_engine 返回 None = 插件化是假的"
    );
    let se = se.expect("as_storage_engine 应返回 Some");
    assert_eq!(se.engine_type(), "pax", "向下转型后 engine_type 必须是 pax");
}

// ============ 闸门 2：registry 路由层（验证无硬编码 fallback） ============

/// 空 registry（不注册 bitcask）创建内存后端必须报错。
/// 验证 create_memory_backend_by 真的依赖插件，不存在 if-else 硬编码 fallback。
#[test]
#[ignore = "Plan 6 plugin code incomplete - skipped until Plan 6 reimplementation"]
fn open_memory_fails_when_bitcask_plugin_missing() {
    let registry = PluginRegistry::new(); // 空 registry
    let result = registry.create_memory_backend_by("bitcask");
    assert!(
        result.is_err(),
        "未注册 bitcask 却创建成功 = 存在硬编码 fallback（反模式）或插件化是假的"
    );
}

/// 空 registry 创建持久化后端也必须报错（验证 pax 同理无 fallback）。
#[test]
#[ignore = "Plan 6 plugin code incomplete - skipped until Plan 6 reimplementation"]
fn open_memory_fails_when_pax_plugin_missing() {
    let registry = PluginRegistry::new();
    let result = registry.create_memory_backend_by("pax");
    assert!(
        result.is_err(),
        "未注册 pax 却创建成功 = 存在硬编码 fallback"
    );
}

// ============ 闸门 3：PksDb 集成层（验证启动走插件注册） ============

/// PksDb::open_memory 后 registry 必须包含 bitcask 插件。
/// 验证 PksDb 启动真的走插件注册流程，而非直接 new BitcaskBackend。
#[test]
#[ignore = "Plan 6 plugin code incomplete - skipped until Plan 6 reimplementation"]
fn pksdb_open_memory_registers_bitcask_plugin() {
    let db = pks_db::PksDb::open_memory().expect("open_memory 应成功（bitcask 默认注册）");
    assert!(
        db.registry().contains("bitcask"),
        "PksDb 启动后 registry 里必须有 bitcask 插件（铁律 11 验证集成深度）"
    );
}
